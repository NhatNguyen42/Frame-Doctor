//! Reading and writing single values in the Windows registry.

use windows_sys::Win32::System::Registry::*;

use crate::util::{from_wide, wide, win_error};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Root {
    Machine,
    User,
}

impl Root {
    fn key(self) -> HKEY {
        match self {
            Root::Machine => HKEY_LOCAL_MACHINE,
            Root::User => HKEY_CURRENT_USER,
        }
    }
}

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: closes the key opened below.
        unsafe { RegCloseKey(self.0) };
    }
}

fn open(root: Root, path: &str) -> Option<Key> {
    let mut k: HKEY = std::ptr::null_mut();
    // SAFETY: writes one handle, owned by `Key` afterwards.
    let e = unsafe { RegOpenKeyExW(root.key(), wide(path).as_ptr(), 0, KEY_READ, &mut k) };
    (e == 0).then_some(Key(k))
}

/// Type and bytes of a value.
pub fn raw(root: Root, path: &str, name: &str) -> Option<(u32, Vec<u8>)> {
    let k = open(root, path)?;
    let name = wide(name);
    let (mut kind, mut len) = (0u32, 0u32);
    // SAFETY: first asks for the size, then reads into a buffer of that size.
    unsafe {
        if RegQueryValueExW(k.0, name.as_ptr(), std::ptr::null(), &mut kind, std::ptr::null_mut(), &mut len) != 0 {
            return None;
        }
        let mut buf = vec![0u8; len as usize + 2];
        len = buf.len() as u32;
        if RegQueryValueExW(k.0, name.as_ptr(), std::ptr::null(), &mut kind, buf.as_mut_ptr(), &mut len) != 0 {
            return None;
        }
        buf.truncate(len as usize);
        Some((kind, buf))
    }
}

fn to_text(b: &[u8]) -> Vec<u16> {
    b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
}

pub fn text(root: Root, path: &str, name: &str) -> Option<String> {
    match raw(root, path, name)? {
        (REG_SZ | REG_EXPAND_SZ, b) => Some(from_wide(&to_text(&b))),
        _ => None,
    }
}

/// The lines of a multi-line text value.
pub fn lines(root: Root, path: &str, name: &str) -> Option<Vec<String>> {
    match raw(root, path, name)? {
        (REG_MULTI_SZ, b) => Some(to_text(&b).split(|c| *c == 0).filter(|l| !l.is_empty()).map(String::from_utf16_lossy).collect()),
        _ => None,
    }
}

pub fn number(root: Root, path: &str, name: &str) -> Option<u64> {
    match raw(root, path, name)? {
        (REG_DWORD, b) if b.len() >= 4 => Some(u32::from_le_bytes(b[..4].try_into().unwrap()) as u64),
        (REG_QWORD, b) if b.len() >= 8 => Some(u64::from_le_bytes(b[..8].try_into().unwrap())),
        _ => None,
    }
}

/// Names of the keys below `path`.
pub fn keys(root: Root, path: &str) -> Vec<String> {
    let Some(k) = open(root, path) else { return Vec::new() };
    let mut out = Vec::new();
    for i in 0.. {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        // SAFETY: the buffer length is passed in characters.
        let e = unsafe {
            RegEnumKeyExW(k.0, i, buf.as_mut_ptr(), &mut len, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut())
        };
        if e != 0 {
            break;
        }
        out.push(from_wide(&buf));
    }
    out
}

/// Names of the values in `path`.
pub fn values(root: Root, path: &str) -> Vec<String> {
    let Some(k) = open(root, path) else { return Vec::new() };
    let mut out = Vec::new();
    for i in 0.. {
        let mut buf = vec![0u16; 16_384];
        let mut len = buf.len() as u32;
        // SAFETY: as above; the data itself is not asked for.
        let e = unsafe {
            RegEnumValueW(k.0, i, buf.as_mut_ptr(), &mut len, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut())
        };
        if e != 0 {
            break;
        }
        out.push(from_wide(&buf));
    }
    out
}

fn open_to_write(root: Root, path: &str) -> Result<Key, String> {
    let mut k: HKEY = std::ptr::null_mut();
    // SAFETY: writes one handle, owned by `Key` afterwards.
    let e = unsafe {
        RegCreateKeyExW(root.key(), wide(path).as_ptr(), 0, std::ptr::null(), 0, KEY_SET_VALUE, std::ptr::null(), &mut k, std::ptr::null_mut())
    };
    if e == 0 { Ok(Key(k)) } else { Err(win_error(e)) }
}

/// Writes a number, or removes the value when `v` is None.
pub fn set_number(root: Root, path: &str, name: &str, v: Option<u32>) -> Result<(), String> {
    let k = open_to_write(root, path)?;
    let name = wide(name);
    // SAFETY: passes four bytes for a four-byte value.
    let e = unsafe {
        match v {
            Some(v) => RegSetValueExW(k.0, name.as_ptr(), 0, REG_DWORD, v.to_le_bytes().as_ptr(), 4),
            None => match RegDeleteValueW(k.0, name.as_ptr()) {
                2 => 0,
                e => e,
            },
        }
    };
    if e == 0 { Ok(()) } else { Err(win_error(e)) }
}

/// Writes raw bytes, or removes the value.
pub fn set_bytes(root: Root, path: &str, name: &str, v: Option<&[u8]>) -> Result<(), String> {
    let Some(v) = v else { return set_number(root, path, name, None) };
    let k = open_to_write(root, path)?;
    // SAFETY: the length matches the slice.
    let e = unsafe { RegSetValueExW(k.0, wide(name).as_ptr(), 0, REG_BINARY, v.as_ptr(), v.len() as u32) };
    if e == 0 { Ok(()) } else { Err(win_error(e)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_every_windows_has() {
        let cv = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        assert!(text(Root::Machine, cv, "CurrentBuildNumber").is_some_and(|b| b.parse::<u32>().is_ok()));
        assert!(number(Root::Machine, cv, "UBR").is_some());
        assert!(text(Root::Machine, cv, "no such value").is_none());
        assert!(keys(Root::Machine, r"HARDWARE\DESCRIPTION\System\CentralProcessor").contains(&"0".to_string()));
        assert!(values(Root::Machine, cv).iter().any(|v| v == "ProductName"));
    }
}
