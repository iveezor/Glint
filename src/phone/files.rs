//! Only user-selected handles leave the PC. Incoming names are a single
//! filename, never a path. A completed file becomes visible atomically.
use super::random;
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use windows::{
    core::HSTRING,
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS},
        Storage::FileSystem::*,
    },
};

pub const MAX_FILES: usize = 32;
const TOO_LARGE: &str = "Not enough space in Downloads.";
const WRITE_FAILED: &str = "Can't save this file in Downloads.";
const BAD_NAME: &str = "Choose a different file name.";
const MAX_SIZE: u64 = (1 << 53) - 1; // exact byte offsets in the browser

// Names arriving from other operating systems need not be valid on Windows.
fn clean_name(name: &str) -> Result<String, &'static str> {
    let name = name.trim().trim_end_matches(['.', ' ']);
    if name.is_empty() || name.contains(['\\', '/', ':']) ||
        name.chars().any(|c| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}')) {
        return Err(BAD_NAME);
    }
    let mut safe = name.replace(['?', '*', '"', '<', '>', '|'], "_");
    let base = safe
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    if device
        || matches!(
            safe.to_ascii_lowercase().as_str(),
            "desktop.ini" | "autorun.inf" | "thumbs.db"
        )
    {
        safe.insert(0, '_');
    }
    if safe.encode_utf16().count() > 255 {
        return Err(BAD_NAME);
    }
    Ok(safe)
}

fn numbered(name: &str, n: u32) -> String {
    if n == 1 {
        return name.to_owned();
    }
    let (mut stem, ext) = name
        .rfind('.')
        .filter(|&i| i > 0 && name.len() - i < 40)
        .map_or((name, ""), |i| name.split_at(i));
    let suffix = format!(" ({n}){ext}");
    let max = 255 - suffix.encode_utf16().count();
    while stem.encode_utf16().count() > max {
        if let Some((i, _)) = stem.char_indices().next_back() {
            stem = &stem[..i];
        }
    }
    format!("{stem}{suffix}")
}

pub struct Incoming {
    pub id: u32,
    pub name: String,
    pub size: u64,
    pub written: u64,
    path: PathBuf,
    file: Option<File>,
}
impl Incoming {
    pub fn start(dir: &Path, id: u32, name: &str, size: u64) -> Result<Self, &'static str> {
        let name = clean_name(name)?;
        if !dir.is_absolute() || !dir.is_dir() {
            return Err(WRITE_FAILED);
        }
        let mut available = 0;
        unsafe {
            GetDiskFreeSpaceExW(&HSTRING::from(dir), Some(&mut available), None, None)
                .map_err(|_| WRITE_FAILED)?;
        }
        if size > MAX_SIZE || size > available.saturating_sub(1024 * 1024) {
            return Err(TOO_LARGE);
        }
        let token = u128::from_le_bytes(random().map_err(|_| WRITE_FAILED)?);
        let path = dir.join(format!(".glint-{token:032x}.part"));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0)
            .open(&path)
            .map_err(|_| WRITE_FAILED)?;
        Ok(Self {
            id,
            name,
            size,
            written: 0,
            path,
            file: Some(file),
        })
    }
    pub fn push(&mut self, data: &[u8]) -> Result<(), &'static str> {
        if data.is_empty() || data.len() as u64 > self.size - self.written {
            return Err("Invalid file length.");
        }
        self.file
            .as_mut()
            .ok_or(WRITE_FAILED)?
            .write_all(data)
            .map_err(|_| WRITE_FAILED)?;
        self.written += data.len() as u64;
        Ok(())
    }
    pub fn commit(mut self) -> Result<String, &'static str> {
        if self.written != self.size {
            return Err("Incomplete transfer.");
        }
        self.file
            .take()
            .ok_or(WRITE_FAILED)?
            .sync_data()
            .map_err(|_| WRITE_FAILED)?;
        // Retain Windows' normal downloaded-file protections, including for archives.
        let mut stream = OsString::from(self.path.as_os_str());
        stream.push(":Zone.Identifier");
        fs::write(stream, b"[ZoneTransfer]\r\nZoneId=3\r\n").map_err(|_| WRITE_FAILED)?;
        let source = HSTRING::from(self.path.as_path());
        for i in 1..=10_000 {
            let name = numbered(&self.name, i);
            let dest = self.path.with_file_name(&name);
            // MoveFileW has no replace flag. A file created between attempts wins.
            match unsafe { MoveFileW(&source, &HSTRING::from(dest.as_path())) } {
                Ok(()) => {
                    self.path.clear();
                    return Ok(name);
                }
                Err(e)
                    if e.code() == ERROR_ALREADY_EXISTS.to_hresult()
                        || e.code() == ERROR_FILE_EXISTS.to_hresult()
                        || dest.is_dir() =>
                {
                    continue
                }
                Err(_) => return Err(WRITE_FAILED),
            }
        }
        Err(BAD_NAME)
    }
}
impl Drop for Incoming {
    fn drop(&mut self) {
        self.file.take();
        if !self.path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub struct Offer {
    pub id: u32,
    pub name: String,
    pub size: u64,
    pub file: File,
}
impl Offer {
    pub fn open(id: u32, path: &Path) -> io::Result<Self> {
        let name = path
            .file_name()
            .ok_or(io::ErrorKind::InvalidInput)?
            .to_string_lossy()
            .into_owned();
        // Keep a read-only handle throughout the offer. Renaming or swapping
        // the selected path cannot change the object being shared.
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0)
            .open(path)?;
        let info = file.metadata()?;
        if !info.is_file() || info.len() > MAX_SIZE {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self {
            id,
            name,
            size: info.len(),
            file,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remote_names_cannot_select_paths_or_devices() {
        for name in [
            "",
            ".",
            "..",
            "a/../b",
            "\\\\host\\c",
            r"..\file",
            "C:x",
            "abc:payload",
            "x\0y",
            "pic\u{202e}txt.exe",
        ] {
            assert!(clean_name(name).is_err(), "{name}");
        }
        for name in [
            "Lpt9.log",
            "AUX .jpg",
            "con",
            "com¹.mp3",
            "desktop.ini",
            "AUTORUN.inf",
        ] {
            assert!(clean_name(name).unwrap().starts_with('_'));
        }
        assert_eq!(clean_name("שלום 你好 📷.jpg").unwrap(), "שלום 你好 📷.jpg");
        assert_eq!(clean_name("a?b*.txt.. ").unwrap(), "a_b_.txt");
        assert_eq!(numbered(".env", 2), ".env (2)");
        assert!(numbered(&"a".repeat(255), 10000).encode_utf16().count() <= 255);
    }
    #[test]
    fn files_are_complete_unique_marked_and_cleaned() {
        let d = std::env::temp_dir().join(format!(
            "glint-test-{:x}",
            u64::from_le_bytes(random().unwrap())
        ));
        fs::create_dir(&d).unwrap();
        let mut a = Incoming::start(&d, 7, "demo.mp4", 4).unwrap();
        assert!(a.push(b"12345").is_err());
        a.push(b"one!").unwrap();
        let b = Incoming::start(&d, 8, "demo.mp4", 0).unwrap();
        assert_eq!(b.commit().unwrap(), "demo.mp4");
        assert_eq!(a.commit().unwrap(), "demo (2).mp4");
        let mut c = Incoming::start(&d, 9, "a.zip", 5).unwrap();
        c.push(b"123").unwrap();
        assert!(c.commit().is_err());
        drop(Incoming::start(&d, 10, "b.zip", 23).unwrap());
        assert!(Incoming::start(&d, 11, "c", u64::MAX).is_err());
        assert_eq!(fs::read_dir(&d).unwrap().count(), 2);
        assert_eq!(fs::read(d.join("demo (2).mp4")).unwrap(), b"one!");
        assert!(fs::read_to_string(d.join("demo (2).mp4:Zone.Identifier"))
            .unwrap()
            .contains("ZoneId=3"));
        assert_eq!(fs::metadata(d.join("demo.mp4")).unwrap().len(), 0);
        fs::remove_file(d.join("demo.mp4")).unwrap();
        fs::remove_file(d.join("demo (2).mp4")).unwrap();
        fs::remove_dir(&d).unwrap();
    }
}
