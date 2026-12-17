//! Setup is a client of the existing dock settings, not another source of truth.
use crate::{notifications, shell};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use windows::{
    core::{Interface, HSTRING},
    Win32::{
        Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH},
        System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ},
        UI::Shell::{FOLDERID_Startup, IShellLinkW, ShellLink},
    },
};

const MARKER: &str = "setup-v3.json";
#[derive(Deserialize, Serialize)]
struct Profile {
    name: String,
}
fn clean(name: &str) -> String {
    let mut units = 0;
    name.trim()
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{061c}'
                        | '\u{200b}'
                        | '\u{200e}'
                        | '\u{200f}'
                        | '\u{2028}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}'
                        | '\u{feff}'
                )
        })
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| {
            units += c.len_utf16();
            units <= 32
        })
        .collect::<String>()
        .trim_end()
        .to_owned()
}
fn profile(dir: &Path) -> Option<String> {
    let path = dir.join(MARKER);
    if fs::metadata(&path).ok()?.len() > 1024 {
        return None;
    }
    let profile: Profile = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    Some(clean(&profile.name))
}
pub fn needed() -> bool {
    profile(&shell::data_file("")).is_none()
}
pub fn display_name() -> String {
    profile(&shell::data_file("")).unwrap_or_default()
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub(super) struct Choices {
    pub name: String,
    pub start: bool,
    pub win: bool,
    pub auto: bool,
    pub notify: bool,
}
#[derive(Serialize)]
pub(super) struct Initial {
    #[serde(flatten)]
    pub choices: Choices,
    pub granted: bool,
    pub denied: bool,
}
pub(super) struct Store {
    pub dir: PathBuf,
    shortcut: PathBuf,
    exe: PathBuf,
}
fn wide(path: &Path) -> HSTRING {
    HSTRING::from(path.as_os_str())
}
fn failure(e: windows::core::Error) -> io::Error {
    io::Error::other(e.to_string())
}
fn link() -> io::Result<IShellLinkW> {
    unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.map_err(failure)
}
fn strip_verbatim(path: &str) -> std::borrow::Cow<'_, str> {
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        std::borrow::Cow::Owned(format!(r"\\{unc}"))
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        std::borrow::Cow::Borrowed(rest)
    } else {
        std::borrow::Cow::Borrowed(path)
    }
}
impl Store {
    pub fn current() -> io::Result<Self> {
        let startup = PathBuf::from(shell::folder(&FOLDERID_Startup));
        let dir = shell::data_file("");
        if !startup.is_absolute() || !dir.is_absolute() {
            return Err(io::Error::other("User profile folders are unavailable"));
        }
        Ok(Self {
            dir,
            shortcut: startup.join("Glint.lnk"),
            exe: std::env::current_exe()?,
        })
    }
    fn owned(&self) -> io::Result<bool> {
        if !self.shortcut.try_exists()? {
            return Ok(false);
        }
        unsafe {
            let shell = link()?;
            let file: IPersistFile = shell.cast().map_err(failure)?;
            file.Load(&wide(&self.shortcut), STGM_READ)
                .map_err(failure)?;
            let mut target = vec![0u16; 32768];
            shell
                .GetPath(&mut target, std::ptr::null_mut(), 0)
                .map_err(failure)?;
            let n = target.iter().position(|v| *v == 0).unwrap_or(target.len());
            let path = String::from_utf16_lossy(&target[..n]);
            let exe = self.exe.to_string_lossy();
            Ok(strip_verbatim(&path).eq_ignore_ascii_case(&strip_verbatim(&exe)))
        }
    }
    fn startup(&self, enabled: bool) -> io::Result<()> {
        if self.owned()? {
            return if enabled {
                Ok(())
            } else {
                fs::remove_file(&self.shortcut)
            };
        }
        if !enabled {
            return Ok(());
        }
        if self.shortcut.try_exists()? {
            return Err(io::Error::other(
                "A different Glint shortcut already exists",
            ));
        }
        unsafe {
            let shell = link()?;
            shell.SetPath(&wide(&self.exe)).map_err(failure)?;
            if let Some(dir) = self.exe.parent() {
                shell.SetWorkingDirectory(&wide(dir)).map_err(failure)?;
            }
            let file: IPersistFile = shell.cast().map_err(failure)?;
            file.Save(&wide(&self.shortcut), true).map_err(failure)?;
        }
        Ok(())
    }
    pub fn initial(&self, access: notifications::Access) -> Initial {
        let pref = |name: &str, expect: &str| {
            fs::read_to_string(self.dir.join(name)).is_ok_and(|v| v.trim() == expect)
        };
        let existing = ["taskbar.txt", "dock.txt", "position.txt", MARKER]
            .iter()
            .any(|p| self.dir.join(p).is_file());
        let granted = access == notifications::Access::Ready;
        let denied = access == notifications::Access::Blocked;
        Initial {
            choices: Choices {
                name: profile(&self.dir).unwrap_or_default(),
                start: self.owned().unwrap_or(false),
                win: !pref("native-start.txt", "native"),
                // Earlier releases used auto-hide when no preference was written.
                auto: pref("autohide.txt", "auto") || (existing && !pref("autohide.txt", "pinned")),
                notify: pref("notifications.txt", "on")
                    || (granted && !pref("notifications.txt", "off")),
            },
            granted,
            denied,
        }
    }
    pub fn save(&self, mut prefs: Choices) -> Result<Choices, &'static str> {
        prefs.name = clean(&prefs.name);
        let error = "Couldn’t save your preferences. Check your user folder and try again.";
        let login_error = "Couldn’t change Start at sign-in. Turn it back and try again.";
        fs::create_dir_all(&self.dir).map_err(|_| error)?;
        let profile = serde_json::to_vec(&Profile {
            name: prefs.name.clone(),
        })
        .map_err(|_| error)?;
        let values: [(&str, &[u8]); 4] = [
            ("autohide.txt", if prefs.auto { b"auto" } else { b"pinned" }),
            (
                "native-start.txt",
                if prefs.win { b"glint" } else { b"native" },
            ),
            (
                "notifications.txt",
                if prefs.notify { b"on" } else { b"off" },
            ),
            (MARKER, &profile),
        ];
        let before = self.owned().unwrap_or(false);
        let mut rollback = Vec::<(PathBuf, Option<Vec<u8>>)>::new();
        let mut apply = || -> Result<(), &'static str> {
            for (name, bytes) in values {
                let path = self.dir.join(name);
                let old = match fs::read(&path) {
                    Ok(data) => Some(data),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                    _ => return Err(error),
                };
                // The completion marker is committed last.
                if name == MARKER && before != prefs.start {
                    self.startup(prefs.start).map_err(|_| login_error)?;
                }
                if old.as_deref() != Some(bytes) {
                    replace(&path, bytes).map_err(|_| error)?;
                    rollback.push((path, old));
                }
            }
            Ok(())
        };
        if let Err(e) = apply() {
            for (path, old) in rollback.into_iter().rev() {
                if let Some(bytes) = old {
                    let _ = replace(&path, &bytes);
                } else {
                    let _ = fs::remove_file(path);
                }
            }
            if before != prefs.start {
                let _ = self.startup(before);
            }
            return Err(e);
        }
        Ok(prefs)
    }
}

fn replace(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::{ffi::OsString, io::Write};
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|_| io::Error::other("Randomness unavailable"))?;
    let mut tmp = OsString::from(path.as_os_str());
    tmp.push(format!(".{:016x}.tmp", u64::from_le_bytes(nonce)));
    let tmp = PathBuf::from(tmp);
    let mut file = fs::File::create_new(&tmp)?;
    let written = file.write_all(data).and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|_| unsafe {
        MoveFileExW(
            &wide(&tmp),
            &wide(path),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .map_err(failure)
    });
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
impl Store {
    pub fn sandbox(dir: PathBuf) -> Self {
        Self {
            shortcut: dir.join("Glint.lnk"),
            dir,
            exe: std::env::current_exe().unwrap(),
        }
    }
}
#[cfg(test)]
mod test {
    use super::*;
    use crate::notifications::Access;
    #[test]
    fn names_are_single_line_bounded_utf16_and_never_split_surrogates() {
        assert_eq!(clean("  Sky\n\u{202d}🌌 \t"), "Sky🌌");
        assert_eq!(clean(&"🌌".repeat(18)), "🌌".repeat(16));
        assert_eq!(clean(&("z".repeat(31) + "🙂")), "z".repeat(31));
        assert_eq!(clean(&format!("   {}   ", "a".repeat(32))), "a".repeat(32));
        assert_eq!(clean("\u{200b}\u{feff}\u{200e}\u{200f}\u{061c}  "), "");
    }
    #[test]
    fn preferences_round_trip_preserve_other_files_and_rollback_on_failure() {
        let dir = std::env::temp_dir().join(format!("glint-setup-{}-profile", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let store = Store::sandbox(dir.clone());
        assert!(profile(&dir).is_none());
        let original = store.initial(Access::Ask).choices;
        assert!(original.win && !original.notify && !original.start && !original.auto);
        fs::write(dir.join("position.txt"), "normal").unwrap();
        assert!(store.initial(Access::Ask).choices.auto);
        fs::write(dir.join("autohide.txt"), "pinned").unwrap();
        fs::write(dir.join("today.txt"), "unchanged").unwrap();
        fs::create_dir(dir.join("notifications.txt")).unwrap();
        let chosen = Choices {
            name: " Δοκιμή ".into(),
            win: false,
            auto: true,
            notify: true,
            start: false,
        };
        assert!(store.save(chosen.clone()).is_err());
        assert_eq!(store.initial(Access::Ask).choices, original);
        assert!(profile(&dir).is_none());
        fs::remove_dir(dir.join("notifications.txt")).unwrap();
        let saved = store.save(chosen).unwrap();
        assert_eq!(saved.name, "Δοκιμή");
        assert_eq!(store.initial(Access::Ask).choices, saved);
        assert_eq!(profile(&dir).as_deref(), Some("Δοκιμή"));
        assert_eq!(
            fs::read_to_string(dir.join("today.txt")).unwrap(),
            "unchanged"
        );
        assert_eq!(
            fs::read_to_string(dir.join("position.txt")).unwrap(),
            "normal"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
