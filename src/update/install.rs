use super::{
    manifest::{Manifest, MAX_METADATA},
    HELPER, LOADER, META, MSI, VERSION,
};
use crate::shell;
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::Read,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use windows::{
    core::{w, PWSTR},
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
        Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        },
        System::{Registry::*, SystemInformation::GetSystemDirectoryW, Threading::*},
    },
};

fn installed_version() -> Option<String> {
    let mut raw = [0u16; 48];
    let mut len = size_of_val(&raw) as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\DCode\\Glint"),
            w!("Version"),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            None,
            Some(raw.as_mut_ptr().cast()),
            Some(&mut len),
        )
        .ok()
        .ok()?;
    }
    String::from_utf16(&raw[..raw.iter().position(|c| *c == 0)?]).ok()
}
fn executable() -> Option<PathBuf> {
    let dir = PathBuf::from(env::var_os("LOCALAPPDATA")?);
    dir.is_absolute()
        .then(|| dir.join("Programs").join("Glint").join("Glint.exe"))
}
fn normalize(path: &Path) -> String {
    let text = path.to_string_lossy();
    let stripped = if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        text.into_owned()
    };
    stripped.trim_end_matches(['\\', '/']).to_owned()
}
fn same(a: &Path, b: &Path) -> bool {
    normalize(a).eq_ignore_ascii_case(&normalize(b))
}
// A direct deployment can leave a signed copy of its exact installer here
// after ERROR_INSTALL_ALREADY_RUNNING. A portable executable, an unsigned
// marker, and an old receipt alongside a different MSI never qualify.
fn pending_dir() -> PathBuf {
    updates().join("PendingInstall")
}
fn real_directory(dir: &Path) -> bool {
    fs::symlink_metadata(dir)
        .is_ok_and(|m| m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0)
}
fn pending_manifest() -> Option<Manifest> {
    let dir = pending_dir();
    if !dir.is_absolute() || !real_directory(&updates()) || !real_directory(&dir) {
        return None;
    }
    let (_, bytes) = read_locked(&dir.join(META), MAX_METADATA)?;
    Manifest::read(&bytes)
}
#[derive(Debug, PartialEq)]
enum Deployment {
    Registered,
    Pending,
}
fn identify(
    path: &Path,
    target: &Path,
    registered: Option<&str>,
    pending: impl FnOnce() -> Option<String>,
) -> Option<Deployment> {
    if !same(path, target) {
        return None;
    }
    match registered {
        Some(VERSION) => Some(Deployment::Registered),
        Some(_) => None,
        None if pending().as_deref() == Some(VERSION) => Some(Deployment::Pending),
        _ => None,
    }
}
fn deployment() -> Option<Deployment> {
    identify(
        &env::current_exe().ok()?,
        &executable()?,
        installed_version().as_deref(),
        || pending_manifest().map(|m| m.version),
    )
}
pub fn eligible() -> bool {
    deployment().is_some()
}
pub fn verified_install() -> bool {
    match deployment() {
        Some(Deployment::Registered) => true,
        Some(Deployment::Pending) => {
            verified(&pending_dir()).is_some_and(|(m, _)| m.version == VERSION)
        }
        None => false,
    }
}

fn updates() -> PathBuf {
    shell::data_file("Updates")
}
fn direct(dir: &Path) -> bool {
    let root = updates();
    let name = dir.file_name().and_then(|v| v.to_str()).unwrap_or_default();
    name.len() == 32
        && name.bytes().all(|c| c.is_ascii_hexdigit())
        && dir.parent().is_some_and(|p| same(p, &root))
        && real_directory(&root)
        && real_directory(dir)
}
pub fn new_stage() -> Option<PathBuf> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).ok()?;
    let root = updates();
    if !root.is_absolute() {
        return None;
    }
    fs::create_dir_all(&root).ok()?;
    if !real_directory(&root) {
        return None;
    }
    let dir = root.join(data_encoding::HEXLOWER.encode(&nonce));
    fs::create_dir(&dir).ok()?;
    real_directory(&dir).then_some(dir)
}
pub fn remove_stage(dir: &Path) {
    if !direct(dir) {
        return;
    }
    // Never recursively remove the contents of a user-controlled path.
    for name in [MSI, META, HELPER, LOADER, "ready", "commit"] {
        let _ = fs::remove_file(dir.join(name));
    }
    let _ = fs::remove_dir(dir);
}
fn older(path: &Path, secs: u64) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age >= Duration::from_secs(secs))
}
pub fn clean() {
    let Ok(dirs) = fs::read_dir(updates()) else {
        return;
    };
    for entry in dirs.flatten() {
        let dir = entry.path();
        if direct(&dir) && older(&dir, 3600) {
            remove_stage(&dir);
        }
    }
}
fn last_attempt() -> PathBuf {
    updates().join("attempt.txt")
}
pub fn cooling_down(m: &Manifest) -> bool {
    let file = last_attempt();
    fs::read_to_string(&file).is_ok_and(|p| p == m.sha256) && !older(&file, 3 * 3600)
}
fn read_locked(path: &Path, max: usize) -> Option<(File, Vec<u8>)> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
        || meta.len() > max as u64
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    (&file).take(max as u64 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > max {
        return None;
    }
    Some((file, bytes))
}
pub fn verified(dir: &Path) -> Option<(Manifest, File)> {
    let (_, bytes) = read_locked(&dir.join(META), MAX_METADATA)?;
    let m = Manifest::read(&bytes)?;
    let (lock, file) = read_locked(&dir.join(MSI), m.size)?;
    m.matches(&file).then_some((m, lock))
}

struct Parent(HANDLE);
impl Drop for Parent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
impl Parent {
    fn open(pid: u32, exe: &Path) -> Option<Self> {
        unsafe {
            let p = Self(
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    false,
                    pid,
                )
                .ok()?,
            );
            let mut raw = [0u16; 32768];
            let mut len = raw.len() as u32;
            QueryFullProcessImageNameW(p.0, PROCESS_NAME_WIN32, PWSTR(raw.as_mut_ptr()), &mut len)
                .ok()?;
            let found = String::from_utf16(&raw[..len as usize]).ok()?;
            same(Path::new(&found), exe).then_some(p)
        }
    }
    fn exited(&self, timeout_ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.0, timeout_ms) == WAIT_OBJECT_0 }
    }
}
fn installer() -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    let sys = PathBuf::from(String::from_utf16(&buf[..len]).ok()?);
    Some(sys.join("msiexec.exe"))
}
fn install_package(msiexec: &Path, dir: &Path) -> Option<i32> {
    Command::new(msiexec)
        .arg("/i")
        .arg(dir.join(MSI))
        .args(["/qn", "/norestart", "MSIRESTARTMANAGERCONTROL=Disable"])
        .creation_flags(CREATE_NO_WINDOW.0)
        .status()
        .ok()
        .and_then(|s| s.code())
}
fn relaunch(app: &Path) {
    if app.is_file() {
        if let Some(dir) = app.parent() {
            let _ = Command::new(app)
                .current_dir(dir)
                .arg("--after-update")
                .spawn();
        }
    }
}

// The exact same executable is already in place. MSI can register it without
// closing the dock. A busy service just defers this to the next normal poll.
// True upgrades still require the idle handoff below, even after registration.
pub fn registered_for_updates() -> bool {
    match deployment() {
        Some(Deployment::Registered) => return true,
        Some(Deployment::Pending) => (),
        None => return false,
    }
    let dir = pending_dir();
    let Some((m, lock)) = verified(&dir) else {
        return false;
    };
    if m.version != VERSION
        || installed_version().is_some()
        || cooling_down(&m)
        || super::preference() != Some(true)
    {
        return false;
    }
    let Some(msiexec) = installer() else {
        return false;
    };
    let status = install_package(&msiexec, &dir);
    drop(lock);
    if matches!(status, Some(0 | 3010)) && installed_version().as_deref() == Some(VERSION) {
        if pending_manifest().is_some_and(|old| old.sha256 == m.sha256) {
            let _ = fs::remove_file(dir.join(META));
            let _ = fs::remove_file(dir.join(MSI));
            let _ = fs::remove_dir(dir);
        }
        return true;
    }
    if status != Some(1618) {
        let _ = fs::write(last_attempt(), &m.sha256);
    }
    false
}

// Run from a disposable copy so Windows Installer can replace the app.
// Never accept a package path, URL, command line or relaunch path from the feed.
pub fn apply(pid: u32) {
    let Some(app) = executable() else { return };
    let Ok(me) = env::current_exe() else { return };
    let Some(dir) = me.parent() else { return };
    if !direct(dir)
        || !same(&me, &dir.join(HELPER))
        || installed_version().as_deref() != Some(VERSION)
    {
        return;
    }
    let Some(parent) = Parent::open(pid, &app) else {
        return;
    };
    let Some(msiexec) = installer() else { return };
    let Some((m, lock)) = verified(dir) else {
        return;
    };
    if !m.newer() || File::create_new(dir.join("ready")).is_err() {
        return;
    }
    let mut exited = parent.exited(90_000);
    if !dir.join("commit").is_file() {
        return;
    }
    if !exited {
        exited = parent.exited(30_000);
    }
    let current = installed_version();
    if !exited || current.as_deref() != Some(VERSION) {
        drop(lock);
        if current.is_some() {
            relaunch(&app);
        }
        return;
    }
    // The primary dock has exited. The taskbar restorer also holds the
    // executable while it finishes handing control back to Explorer.
    let mut writable = false;
    for _ in 0..50 {
        if OpenOptions::new().write(true).open(&app).is_ok() {
            writable = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    if !writable {
        drop(lock);
        if installed_version().is_some() {
            relaunch(&app);
        }
        return;
    }
    let _ = fs::write(last_attempt(), &m.sha256);
    let status = install_package(&msiexec, dir);
    drop(lock);
    let current = installed_version();
    if status == Some(1618)
        || (matches!(status, Some(0 | 3010)) && current.as_deref() == Some(&m.version))
    {
        let _ = fs::remove_file(last_attempt());
    }
    let _ = fs::remove_file(dir.join(MSI));
    // On installer contention or rollback, bring back the previous dock.
    // Never override a user who removed Glint during the handoff.
    if current.is_some() {
        relaunch(&app);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_registration_requires_an_exact_target_and_signed_current_version() {
        use Deployment::*;
        let app = Path::new(r"C:\Local\Programs\Glint\Glint.exe");
        let verbatim = Path::new(r"\\?\C:\Local\Programs\Glint\Glint.exe");
        let portable = Path::new(r"C:\Downloads\Glint.exe");
        let good = || Some(VERSION.to_owned());
        assert_eq!(
            identify(app, app, Some(VERSION), || panic!()),
            Some(Registered)
        );
        assert_eq!(
            identify(verbatim, app, Some(VERSION), || panic!()),
            Some(Registered)
        );
        assert!(same(
            Path::new(r"\\?\C:\Updates\"),
            Path::new(r"c:\updates")
        ));
        assert_eq!(identify(app, app, None, good), Some(Pending));
        assert_eq!(identify(app, app, Some("0.1.0"), good), None);
        assert_eq!(identify(app, app, None, || None), None);
        assert_eq!(identify(app, app, None, || Some("0.1.0".into())), None);
        assert_eq!(identify(portable, app, None, good), None);
        assert_eq!(identify(portable, app, Some(VERSION), good), None);
    }
    #[test]
    fn path_and_length_limits() {
        let path = std::env::temp_dir().join(format!("glint-lock-test-{}.tmp", std::process::id()));
        fs::write(&path, b"check").unwrap();
        assert!(read_locked(&path, 4).is_none());
        let (lock, bytes) = read_locked(&path, 5).unwrap();
        assert_eq!(bytes, b"check");
        assert!(fs::write(&path, b"change").is_err());
        assert!(fs::remove_file(&path).is_err());
        drop(lock);
        fs::remove_file(&path).unwrap();
        assert!(!direct(&updates()));
        assert!(!direct(&updates().join("not-an-update")));
        assert!(!direct(&std::env::temp_dir()));
    }
}
