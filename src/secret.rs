//! API keys: kept in Windows Credential Manager, or (where that isn't available) in a file in
//! the data folder encrypted with DPAPI, so only this Windows account can read it.

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData};

const SERVICE: &str = "companion-rs";

fn file(name: &str) -> std::path::PathBuf {
    crate::config::data_dir().join(format!("{name}.key"))
}

pub fn load(name: &str) -> Option<String> {
    if let Some(k) = keyring::Entry::new(SERVICE, name).ok().and_then(|e| e.get_password().ok()) {
        if !k.trim().is_empty() {
            return Some(k);
        }
    }
    let data = std::fs::read(file(name)).ok()?;
    let plain = dpapi(&data, false)?;
    String::from_utf8(plain).ok().filter(|k| !k.trim().is_empty())
}

pub fn save(name: &str, key: &str) -> Result<(), String> {
    let key = key.trim();
    let entry = keyring::Entry::new(SERVICE, name);
    if key.is_empty() {
        if let Ok(e) = entry {
            let _ = e.delete_credential();
        }
        let _ = std::fs::remove_file(file(name));
        return Ok(());
    }
    if entry.and_then(|e| e.set_password(key)).is_ok() {
        let _ = std::fs::remove_file(file(name));
        return Ok(());
    }
    let enc = dpapi(key.as_bytes(), true).ok_or("Windows couldn't encrypt the key")?;
    crate::config::write_atomic(&file(name), &enc).map_err(|e| e.to_string())
}

fn dpapi(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = if protect {
            CryptProtectData(&input, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut out)
        } else {
            CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut out)
        };
        if ok == 0 || out.pbData.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Some(v)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn roundtrip() {
        let e = super::dpapi(b"hello", true).unwrap();
        assert_eq!(super::dpapi(&e, false).unwrap(), b"hello");
    }
}
