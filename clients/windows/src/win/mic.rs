//! The microphone for push to talk: waveIn on the default input device,
//! asked for the brain's own format (PCM16, 24 kHz, mono), so Windows'
//! wave mapper converts and nothing is resampled here.
//!
//! The microphone is open only while push to talk is held: [`Mic::start`]
//! when the shortcut goes down, dropping the [`Mic`] when it comes up. Each
//! 100 ms block goes to `on_chunk` as it fills.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    CALLBACK_EVENT, HWAVEIN, WAVE_FORMAT_PCM, WAVE_MAPPER, WAVEFORMATEX, WAVEHDR, WHDR_DONE, waveInAddBuffer,
    waveInClose, waveInOpen, waveInPrepareHeader, waveInReset, waveInStart, waveInUnprepareHeader,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

/// The brain's push-to-talk format (protocol x-media kind 2).
pub const RATE: u32 = 24_000;
/// 100 ms of PCM16 mono at 24 kHz.
const BLOCK_BYTES: usize = (RATE as usize / 10) * 2;
const BLOCKS: usize = 4;

/// An open microphone. Dropping it stops recording and closes the device;
/// the last partial block is delivered first.
pub struct Mic {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Mic {
    /// Open the default microphone and deliver PCM16 24 kHz mono blocks to
    /// `on_chunk` on a thread of its own. The error says why it could not
    /// open (no microphone, or Windows' microphone privacy setting).
    pub fn start(on_chunk: Box<dyn FnMut(Vec<u8>) + Send>) -> Result<Mic, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let flag = stop.clone();
        let worker = std::thread::spawn(move || record(flag, on_chunk, ready_tx));
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Mic {
                stop,
                worker: Some(worker),
            }),
            Ok(Err(e)) => {
                let _ = worker.join();
                Err(e)
            }
            Err(_) => Err("the microphone thread ended before it opened".into()),
        }
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn format() -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

/// Plain words for a waveIn error code.
fn mm_error(what: &str, code: u32) -> String {
    let why = match code {
        2 => "no microphone (bad device id)",
        4 => "the microphone is in use by another program",
        6 | 11 => "no microphone is connected or enabled",
        32 => "the microphone does not offer 24 kHz mono and Windows could not convert it",
        _ => "Windows refused it",
    };
    format!(
        "microphone: {what} failed ({why}, code {code}). Check Settings > Privacy & security > Microphone: \
         \"Let desktop apps access your microphone\" must be on."
    )
}

struct Device {
    hwi: HWAVEIN,
    event: HANDLE,
    headers: Vec<Box<WAVEHDR>>,
    buffers: Vec<Vec<u8>>,
}

impl Device {
    fn open() -> Result<Device, String> {
        // SAFETY: plain Win32 calls; every handle is closed in Drop.
        unsafe {
            let event = CreateEventW(None, false, false, None).map_err(|e| format!("microphone event: {e}"))?;
            let mut dev = Device {
                hwi: HWAVEIN::default(),
                event,
                headers: Vec::new(),
                buffers: Vec::new(),
            };
            let fmt = format();
            let rc = waveInOpen(
                Some(&mut dev.hwi),
                WAVE_MAPPER,
                &fmt,
                Some(event.0 as usize),
                None,
                CALLBACK_EVENT,
            );
            if rc != 0 {
                dev.hwi = HWAVEIN::default();
                return Err(mm_error("opening the microphone", rc));
            }
            for _ in 0..BLOCKS {
                let mut buf = vec![0u8; BLOCK_BYTES];
                let mut h = Box::new(WAVEHDR {
                    lpData: windows::core::PSTR(buf.as_mut_ptr()),
                    dwBufferLength: BLOCK_BYTES as u32,
                    ..Default::default()
                });
                let size = size_of::<WAVEHDR>() as u32;
                let rc = waveInPrepareHeader(dev.hwi, &mut *h, size);
                if rc != 0 {
                    return Err(mm_error("preparing a buffer", rc));
                }
                let rc = waveInAddBuffer(dev.hwi, &mut *h, size);
                if rc != 0 {
                    return Err(mm_error("queuing a buffer", rc));
                }
                dev.buffers.push(buf);
                dev.headers.push(h);
            }
            let rc = waveInStart(dev.hwi);
            if rc != 0 {
                return Err(mm_error("starting the recording", rc));
            }
            Ok(dev)
        }
    }

    /// Hand every filled block to `on_chunk`; requeue it unless stopping.
    fn drain(&mut self, on_chunk: &mut dyn FnMut(Vec<u8>), requeue: bool) {
        let size = size_of::<WAVEHDR>() as u32;
        for (h, buf) in self.headers.iter_mut().zip(&self.buffers) {
            if h.dwFlags & WHDR_DONE == 0 {
                continue;
            }
            let n = (h.dwBytesRecorded as usize).min(buf.len());
            if n > 0 {
                on_chunk(buf[..n].to_vec());
            }
            h.dwBytesRecorded = 0;
            h.dwFlags &= !WHDR_DONE;
            if requeue {
                // SAFETY: the header was prepared on this device and is done.
                unsafe {
                    let _ = waveInAddBuffer(self.hwi, &mut **h, size);
                }
            }
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let size = size_of::<WAVEHDR>() as u32;
        // SAFETY: reset returns every queued buffer before unprepare/close.
        unsafe {
            if !self.hwi.is_invalid() {
                let _ = waveInReset(self.hwi);
                for h in &mut self.headers {
                    let _ = waveInUnprepareHeader(self.hwi, &mut **h, size);
                }
                let _ = waveInClose(self.hwi);
            }
            let _ = CloseHandle(self.event);
        }
    }
}

fn record(
    stop: Arc<AtomicBool>,
    mut on_chunk: Box<dyn FnMut(Vec<u8>) + Send>,
    ready: std::sync::mpsc::Sender<Result<(), String>>,
) {
    let mut dev = match Device::open() {
        Ok(d) => {
            let _ = ready.send(Ok(()));
            d
        }
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    while !stop.load(Ordering::SeqCst) {
        // SAFETY: the event belongs to this device.
        let woke = unsafe { WaitForSingleObject(dev.event, 50) };
        if woke == WAIT_OBJECT_0 {
            dev.drain(&mut *on_chunk, true);
        }
    }
    // Reset marks the partly filled block done: deliver it, then close.
    // SAFETY: as in Drop.
    unsafe {
        let _ = waveInReset(dev.hwi);
    }
    dev.drain(&mut *on_chunk, false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Opens the real microphone for half a second; nothing leaves this
    /// computer. Run by hand: `cargo test -p freefall-windows mic -- --ignored`.
    #[test]
    #[ignore = "opens the real microphone"]
    fn records_pcm16_24khz_mono_blocks() {
        let got = Arc::new(Mutex::new(Vec::<usize>::new()));
        let sink = got.clone();
        let mic = Mic::start(Box::new(move |chunk| sink.lock().unwrap().push(chunk.len()))).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(550));
        drop(mic);
        let sizes = got.lock().unwrap().clone();
        let total: usize = sizes.iter().sum();
        assert!(sizes.iter().all(|n| n % 2 == 0), "whole 16-bit samples: {sizes:?}");
        // ~0.55 s at 48 000 bytes/s, with the last partial block delivered.
        assert!((20_000..=40_000).contains(&total), "{total} bytes in {sizes:?}");
    }
}
