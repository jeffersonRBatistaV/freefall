//! Model keys in Windows Credential Manager (generic credentials, this user
//! only), as the Mac app keeps them in the login Keychain. A key is read
//! only to hand it to the brain process this app starts; it is never
//! written to a file, a log or the window.

/// The credential name for a key variable, e.g. `Freefall:OPENAI_API_KEY`.
pub fn target(env_name: &str) -> String {
    format!("Freefall:{env_name}")
}

#[cfg(windows)]
mod imp {
    use windows::Win32::Security::Credentials::{
        CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
        CredWriteW,
    };
    use windows::core::{HSTRING, PWSTR};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn save(env_name: &str, value: &str) -> Result<(), String> {
        let mut name = wide(&super::target(env_name));
        let mut user = wide("Freefall");
        let mut blob = value.as_bytes().to_vec();
        let cred = CREDENTIALW {
            Flags: CRED_FLAGS(0),
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(name.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        // SAFETY: every pointer in `cred` outlives the call.
        unsafe { CredWriteW(&cred, 0) }.map_err(|e| format!("cannot save the key in Credential Manager: {e}"))
    }

    pub fn load(env_name: &str) -> Option<String> {
        let name = HSTRING::from(super::target(env_name));
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: CredReadW allocates `found`, freed with CredFree below.
        unsafe {
            CredReadW(&name, CRED_TYPE_GENERIC, None, &mut found).ok()?;
            let c = &*found;
            let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec();
            CredFree(found as *const _);
            String::from_utf8(bytes).ok().filter(|s| !s.is_empty())
        }
    }

    pub fn delete(env_name: &str) {
        let name = HSTRING::from(super::target(env_name));
        // SAFETY: plain call; a missing credential is not an error here.
        let _ = unsafe { CredDeleteW(&name, CRED_TYPE_GENERIC, None) };
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn save(_: &str, _: &str) -> Result<(), String> {
        Err("Credential Manager is Windows only".into())
    }
    pub fn load(_: &str) -> Option<String> {
        None
    }
    pub fn delete(_: &str) {}
}

pub use imp::{delete, load, save};
