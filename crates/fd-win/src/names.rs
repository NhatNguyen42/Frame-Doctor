//! Names that program files carry inside, the ones Task Manager shows.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};

use fd_core::programs::{learn, program};
use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};

use crate::nt;
use crate::util::wide;

/// What a program file calls itself.
fn read(path: &str) -> Option<String> {
    let p = wide(path);
    // SAFETY: all answers point into `buf`, which outlives them, and are copied within their length.
    unsafe {
        let n = GetFileVersionInfoSizeW(p.as_ptr(), std::ptr::null_mut());
        if n == 0 {
            return None;
        }
        let mut buf = vec![0u8; n as usize];
        if GetFileVersionInfoW(p.as_ptr(), 0, n, buf.as_mut_ptr() as *mut _) == 0 {
            return None;
        }
        let ask = |what: &str| {
            let (mut at, mut len) = (std::ptr::null_mut(), 0u32);
            let ok = VerQueryValueW(buf.as_ptr() as *const _, wide(what).as_ptr(), &mut at, &mut len) != 0;
            (ok && !at.is_null() && len > 0).then_some((at as *const u16, len as usize))
        };
        // Which language the texts are in; the length of this answer is in bytes, others in letters.
        let (t, n) = ask(r"\VarFileInfo\Translation")?;
        if n < 4 {
            return None;
        }
        let (language, page) = (t.read_unaligned(), t.add(1).read_unaligned());
        let (s, n) = ask(&format!(r"\StringFileInfo\{language:04x}{page:04x}\FileDescription"))?;
        let text: Vec<u16> = (0..n).map(|i| s.add(i).read_unaligned()).take_while(|c| *c != 0).collect();
        Some(String::from_utf16_lossy(&text))
    }
}

/// The name inside a program file. Each file is only looked at once.
pub fn of_file(path: &str) -> Option<String> {
    static SEEN: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    if let Some(n) = seen.lock().unwrap().get(path) {
        return n.clone();
    }
    let n = read(path).filter(|n| !n.trim().is_empty());
    seen.lock().unwrap().insert(path.to_string(), n.clone());
    n
}

/// Looks up the less known ones among these programs, as far as they are running.
pub fn look_up<'a>(exes: impl IntoIterator<Item = &'a str>) -> BTreeMap<String, String> {
    let all = nt::processes(false);
    let mut out = BTreeMap::new();
    for exe in exes.into_iter().filter(|e| program(e).is_none()) {
        let Some(p) = all.iter().find(|p| p.name.eq_ignore_ascii_case(exe)) else { continue };
        if let Some(n) = nt::image_path(p.pid).and_then(|p| of_file(&p))
            && learn(exe, &n)
        {
            out.insert(exe.to_string(), n);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_files_have_names() {
        let n = of_file(&format!(r"{}\System32\notepad.exe", crate::prep::windows_dir())).unwrap();
        assert!(!n.is_empty() && !n.contains('\0'), "{n:?}");
        assert_eq!(of_file(r"C:\no such file.exe"), None);
    }
}
