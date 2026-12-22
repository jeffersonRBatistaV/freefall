//! Hands-free talking: hear when somebody starts and stops speaking, so
//! nothing has to be held. Blocks of 100 ms come in; what comes out is sent
//! to the brain exactly like push to talk. Sound that is not speech-like
//! (short knocks, the room's steady noise) is dropped here and never sent.

/// Loud blocks in a row that count as speech.
const START: usize = 3;
/// Quiet blocks that end an utterance.
const END: usize = 10;
/// Blocks kept from before the speech was noticed: START plus 0.4 s.
const PRE: usize = START + 4;
/// Longest utterance (the brain drops what is past its own cap).
const MAX: usize = 300;
/// Quiet blocks after which listening turns itself off: 3 minutes.
pub const IDLE_OFF: usize = 1800;
/// Never louder than this is speech, whatever the room.
const MIN_LEVEL: f64 = 300.0;

#[derive(Debug, PartialEq)]
pub enum Heard {
    /// Speech began: these blocks, then every `Go`.
    Start(Vec<Vec<u8>>),
    Go(Vec<u8>),
    End,
    /// Nobody spoke for a long time.
    Idle,
}

#[derive(Default)]
pub struct Listener {
    recent: Vec<Vec<u8>>,
    floor: Option<f64>,
    loud: usize,
    quiet: usize,
    /// Blocks in the utterance under way.
    length: usize,
    speaking: bool,
}

/// Loudness (RMS) of PCM16 little-endian.
pub fn level(pcm: &[u8]) -> f64 {
    let n = pcm.len() / 2;
    if n == 0 {
        return 0.0;
    }
    let sum: f64 = pcm.chunks_exact(2).map(|b| (i16::from_le_bytes([b[0], b[1]]) as f64).powi(2)).sum();
    (sum / n as f64).sqrt()
}

impl Listener {
    pub fn hear(&mut self, pcm: Vec<u8>) -> Option<Heard> {
        let now = level(&pcm);
        let floor = *self.floor.get_or_insert(now.min(MIN_LEVEL));
        // Ending takes less sound than starting: a soft last word is kept.
        let need = (floor * if self.speaking { 2.0 } else { 3.0 }).max(MIN_LEVEL);
        let loud = now >= need;
        if self.speaking {
            self.length += 1;
            self.quiet = if loud { 0 } else { self.quiet + 1 };
            if self.quiet >= END || self.length >= MAX {
                *self = Listener { floor: self.floor, ..Default::default() };
                return Some(Heard::End);
            }
            return Some(Heard::Go(pcm));
        }
        // The room's noise: falls at once, rises slowly.
        self.floor = Some(if now < floor { now } else { floor + (now - floor) * 0.02 });
        self.recent.push(pcm);
        if self.recent.len() > PRE {
            self.recent.remove(0);
        }
        self.loud = if loud { self.loud + 1 } else { 0 };
        self.quiet = if loud { 0 } else { self.quiet + 1 };
        if self.loud >= START {
            self.speaking = true;
            self.length = 0;
            return Some(Heard::Start(std::mem::take(&mut self.recent)));
        }
        if self.quiet >= IDLE_OFF {
            self.quiet = 0;
            return Some(Heard::Idle);
        }
        None
    }

    /// Forget what was heard: Freefall itself is speaking.
    /// True when an utterance was cut.
    pub fn deaf(&mut self) -> bool {
        let cut = self.speaking;
        *self = Listener { floor: self.floor, ..Default::default() };
        cut
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(amp: i16) -> Vec<u8> {
        (0..2400).flat_map(|i| (if i % 2 == 0 { amp } else { -amp }).to_le_bytes()).collect()
    }

    fn run(l: &mut Listener, amps: &[i16]) -> Vec<Heard> {
        amps.iter().filter_map(|a| l.hear(block(*a))).collect()
    }

    #[test]
    fn speech_is_sent_whole_and_ends_by_itself() {
        let mut l = Listener::default();
        assert!(run(&mut l, &[40; 20]).is_empty(), "silence is never sent");
        let heard = run(&mut l, &[[3000; 8].as_slice(), &[40; 10]].concat());
        assert!(matches!(&heard[0], Heard::Start(b) if b.len() == PRE), "the first syllable is in it");
        assert_eq!(heard.last(), Some(&Heard::End));
        assert_eq!(heard.iter().filter(|h| **h == Heard::End).count(), 1);
    }

    #[test]
    fn a_pause_inside_a_sentence_does_not_end_it() {
        let mut l = Listener::default();
        run(&mut l, &[40; 10]);
        let heard = run(&mut l, &[[3000; 5].as_slice(), &[40; 6], &[3000; 5]].concat());
        assert!(!heard.contains(&Heard::End));
    }

    #[test]
    fn a_knock_and_a_noisy_room_are_not_speech() {
        let mut l = Listener::default();
        run(&mut l, &[40; 10]);
        assert!(run(&mut l, &[9000, 9000, 40, 40, 40]).is_empty());
        let mut l = Listener::default();
        assert!(run(&mut l, &[250; 200]).is_empty());
    }

    #[test]
    fn it_stops_listening_when_nobody_speaks() {
        let mut l = Listener::default();
        assert_eq!(run(&mut l, &vec![40; IDLE_OFF]), [Heard::Idle]);
    }

    #[test]
    fn its_own_voice_cuts_what_it_was_hearing() {
        let mut l = Listener::default();
        run(&mut l, &[40; 10]);
        run(&mut l, &[3000; 5]);
        assert!(l.deaf());
        assert!(!l.deaf());
    }

    /// Two recorded sentences with a long pause between them.
    /// `FREEFALL_SPEECH_WAV`: 24 kHz mono PCM16.
    #[test]
    #[ignore = "needs a recording"]
    fn a_recording_splits_into_its_sentences() {
        let wav = std::fs::read(std::env::var("FREEFALL_SPEECH_WAV").unwrap()).unwrap();
        let mut l = Listener::default();
        let mut seen = Vec::new();
        for (i, b) in wav[44..].chunks(4800).enumerate() {
            match l.hear(b.to_vec()) {
                Some(Heard::Start(_)) => seen.push(format!("start {i}")),
                Some(Heard::End) => seen.push(format!("end {i}")),
                _ => {}
            }
        }
        println!("{seen:?}");
        assert_eq!(seen.len(), 4, "{seen:?}");
    }
}
