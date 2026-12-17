//! Updates for the per-user MSI. The UI thread only handles a finished job
//! and a handshake. All network, hashing and installation work runs elsewhere.
mod feed;
mod install;
mod manifest;

use crate::shell;
use feed::Feed;
use manifest::Manifest;
use std::{
    env, fs,
    path::PathBuf,
    process::{self, Child, Command},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const PERIOD: Duration = Duration::from_secs(15 * 60);
const HANDOFF_LIMIT: Duration = Duration::from_secs(70);
const META: &str = "windows-x64.json";
const MSI: &str = "Glint-Windows11-x64.msi";
const HELPER: &str = "GlintUpdate.exe";
const LOADER: &str = "WebView2Loader.dll";

pub fn preference() -> Option<bool> {
    install::eligible().then(|| !shell::load("updates.txt").iter().any(|line| line == "off"))
}
pub fn command() -> bool {
    let mut args = env::args_os().skip(1);
    match args.next().as_deref().and_then(|s| s.to_str()) {
        Some("--apply-update") => {
            let pid = args.next().and_then(|s| s.to_str()?.parse::<u32>().ok());
            if let Some(pid) = pid {
                install::apply(pid);
            }
            true
        }
        // Verification only. No settings, running instances or MSI state change.
        Some("--verify-install") => process::exit(i32::from(!install::verified_install())),
        Some("--verify-update") => {
            let result = Feed::connect().and_then(|f| {
                let (m, _) = f.latest()?;
                f.package(&m)?;
                Some(m)
            });
            report(result)
        }
        Some("--verify-package") => {
            let m = args
                .next()
                .map(PathBuf::from)
                .and_then(|dir| install::verified(&dir).map(|p| p.0));
            report(m)
        }
        _ => false,
    }
}
fn report(result: Option<Manifest>) -> ! {
    if let Some(m) = result {
        println!("Verified Glint {} {} {}", m.version, m.commit, m.sha256);
        process::exit(0);
    }
    eprintln!("Glint could not verify this update.");
    process::exit(1);
}

struct Prepared {
    folder: PathBuf,
    child: Option<Child>,
    spawned: Option<Instant>,
    committed: bool,
}
impl Drop for Prepared {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        install::remove_stage(&self.folder);
    }
}
impl Prepared {
    fn advance(&mut self) -> Option<bool> {
        if let Some(helper) = self.child.as_mut() {
            if helper.try_wait().ok()?.is_some() {
                return None;
            }
            if self.spawned.is_some_and(|at| at.elapsed() > HANDOFF_LIMIT) {
                return None;
            }
            if self.folder.join("ready").is_file() {
                fs::File::create_new(self.folder.join("commit")).ok()?;
                self.committed = true;
                return Some(true);
            }
        } else {
            self.child = Some(
                Command::new(self.folder.join(HELPER))
                    .current_dir(&self.folder)
                    .arg("--apply-update")
                    .arg(process::id().to_string())
                    .spawn()
                    .ok()?,
            );
            self.spawned = Some(Instant::now());
        }
        Some(false)
    }
}
fn prepare(cancel: &AtomicBool) -> Option<Prepared> {
    install::clean();
    if cancel.load(Ordering::Acquire) || !install::registered_for_updates() {
        return None;
    }
    let feed = Feed::connect()?;
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    let (m, bytes) = feed.latest()?;
    if cancel.load(Ordering::Acquire) || !m.newer() || install::cooling_down(&m) {
        return None;
    }
    let msi = feed.package(&m)?;
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    let dir = install::new_stage()?;
    let prepared = Prepared {
        folder: dir,
        child: None,
        spawned: None,
        committed: false,
    };
    let exe = env::current_exe().ok()?;
    fs::write(prepared.folder.join(META), bytes).ok()?;
    fs::write(prepared.folder.join(MSI), msi).ok()?;
    fs::copy(&exe, prepared.folder.join(HELPER)).ok()?;
    #[cfg(target_env = "gnu")]
    fs::copy(exe.parent()?.join(LOADER), prepared.folder.join(LOADER)).ok()?;
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    Some(prepared)
}

struct RunGuard(Arc<AtomicBool>);
impl Drop for RunGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub struct Manager {
    next: Instant,
    job: Option<(JoinHandle<Option<Prepared>>, Arc<AtomicBool>)>,
    running: Arc<AtomicBool>,
    pending: Option<Prepared>,
}
impl Default for Manager {
    fn default() -> Self {
        Self {
            next: Instant::now() + Duration::from_secs(12),
            job: None,
            running: Arc::new(AtomicBool::new(false)),
            pending: None,
        }
    }
}
impl Manager {
    pub fn reset(&mut self) {
        self.pending = None;
        if let Some((_, cancel)) = self.job.take() {
            cancel.store(true, Ordering::Release);
        }
        self.next = Instant::now();
    }
    // The helper never installs unless it has received a commit from a quiet
    // dock and observed the original process exit. Cancelling leaves no commit.
    pub fn poll(&mut self, safe: bool) -> bool {
        let now = Instant::now();
        if self.job.as_ref().is_some_and(|(job, _)| job.is_finished()) {
            let pending = self.job.take().and_then(|(j, cancel)| {
                let result = j.join().ok().flatten();
                if cancel.load(Ordering::Acquire) {
                    None
                } else {
                    result
                }
            });
            self.pending = pending;
            self.next = now + PERIOD;
        }
        if let Some(pending) = &mut self.pending {
            if safe {
                match pending.advance() {
                    Some(true) => {
                        self.pending = None;
                        return true;
                    }
                    None => {
                        self.pending = None;
                        self.next = now + Duration::from_secs(60);
                    }
                    _ => (),
                }
            }
        } else if self.job.is_none() && !self.running.load(Ordering::Acquire) && now >= self.next {
            self.next = now + PERIOD;
            let cancel = Arc::new(AtomicBool::new(false));
            self.running.store(true, Ordering::Release);
            let running = self.running.clone();
            let cancel_worker = cancel.clone();
            match thread::Builder::new()
                .name("glint-updates".into())
                .spawn(move || {
                    let _guard = RunGuard(running);
                    prepare(&cancel_worker)
                }) {
                Ok(handle) => self.job = Some((handle, cancel)),
                Err(_) => self.running.store(false, Ordering::Release),
            }
        }
        false
    }
}
