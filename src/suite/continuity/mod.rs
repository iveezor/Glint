//! Glint 1.0 Files, Pocket, Quick Look, Phone Bridge 2.0, Copy Monitor, Startup Audit & App Cleaner Domain.
//!
//! Owns 6 full native Rust + Win32/WinRT features:
//! - `#8`  `F08GlintPocket`          (`pocket.rs`)          — Magnetic File Shelf, Drag-Shake, OLE `CF_HDROP`, Store ZIP writer
//! - `#10` `F10QuickLook`            (`quick_look.rs`)      — Instant Spacebar File Previewer (Explorer UIA/Shell, Images/WIC, PDF/WinRT, Code/MD, ZIP/TAR, GLB/OBJ)
//! - `#12` `F12PhoneBridge`          (`phone_bridge_v2.rs`) — Zero-Cloud XChaCha20-Poly1305 Continuity, Universal Clipboard, 2FA OTP Parser, Camera & mDNS
//! - `#33` `F33TransferInterceptor`  (`copy_monitor.rs`)    — Explorer `OperationStatusWindow` UIA & Browser Download Velocity/ETA Dynamic Pill Interceptor
//! - `#34` `F34SmartStartAuditor`    (`startup_audit.rs`)   — Multi-Source Registry/Folder/TaskScheduler Startup Auditor, Impact Scoring & `RegNotifyChangeKeyValue` Watchdog
//! - `#43` `F43AppUninstaller`       (`app_cleaner.rs`)     — Uninstall Hive + MSIX Scanner, Safe AppData Leftover Matcher & Undoable `SHFileOperationW` Recycle Bin Cleaner

pub mod app_cleaner;
pub mod copy_monitor;
pub mod phone_bridge_v2;
pub mod pocket;
pub mod quick_look;
pub mod startup_audit;

use crate::{
    shell,
    suite::{
        bus::{DirtyFlags, LiveActivityFrame},
        ActionOutcome, DomainStatus, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction,
    },
    theme_studio::ResponsiveMetrics,
};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use windows::Win32::{
    Foundation::RPC_E_CHANGED_MODE,
    System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED},
};

/// Canonical list of the 6 Glint 1.0 features owned by `ContinuityDomain`.
pub const OWNED_FEATURES: [FeatureId; 6] = [
    FeatureId::F08GlintPocket,
    FeatureId::F10QuickLook,
    FeatureId::F12PhoneBridge,
    FeatureId::F33TransferInterceptor,
    FeatureId::F34SmartStartAuditor,
    FeatureId::F43AppUninstaller,
];

/// Scoped Win32 COM initializer guard ensuring balanced `CoUninitialize` only when this thread
/// initiated the COM apartment.
pub(crate) struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    pub(crate) fn init_sta() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self {
            should_uninit: hr.is_ok() && hr != RPC_E_CHANGED_MODE,
        }
    }

    pub(crate) fn init_mta() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            should_uninit: hr.is_ok() && hr != RPC_E_CHANGED_MODE,
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

pub(crate) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Unified stateful runtime controller for the Files & Continuity domain
/// (`#8`, `#10`, `#12`, `#33`, `#34`, `#43`).
pub struct ContinuityDomain {
    pub pocket: pocket::PocketShelf,
    pub quick_look: quick_look::QuickLookSession,
    pub phone_bridge: phone_bridge_v2::PhoneBridgeV2,
    pub copy_monitor: copy_monitor::CopyMonitor,
    pub startup_audit: startup_audit::StartupAuditor,
    pub app_cleaner: app_cleaner::AppCleaner,
    enabled_flags: BTreeMap<FeatureId, bool>,
    /// When `false`, skips destructive/host-mutating Win32 side-effects (clipboard writes,
    /// `ShellExecuteW`, Registry `StartupApproved` writes, and Recycle Bin calls) for tests.
    pub execute_win32: bool,
    last_metrics: Option<ResponsiveMetrics>,
}

impl Default for ContinuityDomain {
    fn default() -> Self {
        Self::new()
    }
}

impl ContinuityDomain {
    /// Creates a production `ContinuityDomain` with zero startup threads and zero idle CPU.
    pub fn new() -> Self {
        Self::build(true)
    }

    /// Creates a side-effect-free `ContinuityDomain` for deterministic unit tests.
    pub fn new_simulated() -> Self {
        Self::build(false)
    }

    fn build(execute_win32: bool) -> Self {
        let mut enabled_flags = BTreeMap::new();
        for f in OWNED_FEATURES {
            enabled_flags.insert(f, f.meta().enabled_default);
        }
        Self {
            pocket: pocket::PocketShelf::new(),
            quick_look: quick_look::QuickLookSession::new(),
            phone_bridge: phone_bridge_v2::PhoneBridgeV2::new(),
            copy_monitor: copy_monitor::CopyMonitor::default(),
            startup_audit: startup_audit::StartupAuditor::new(),
            app_cleaner: app_cleaner::AppCleaner::new(),
            enabled_flags,
            execute_win32,
            last_metrics: None,
        }
    }

    pub fn owns(feature: FeatureId) -> bool {
        OWNED_FEATURES.contains(&feature)
    }

    pub fn is_feature_enabled(&self, feature: FeatureId) -> bool {
        self.enabled_flags
            .get(&feature)
            .copied()
            .unwrap_or_else(|| feature.meta().enabled_default)
    }

    pub fn set_feature_enabled(&mut self, feature: FeatureId, enabled: bool) {
        if !Self::owns(feature) {
            return;
        }
        self.enabled_flags.insert(feature, enabled);
        match feature {
            FeatureId::F08GlintPocket if !enabled => self.pocket.force_close(),
            FeatureId::F10QuickLook if !enabled => self.quick_look.close(),
            _ => {}
        }
    }

    pub fn set_viewport_metrics(&mut self, metrics: ResponsiveMetrics) {
        self.last_metrics = Some(metrics);
    }

    pub fn viewport_metrics(&self) -> ResponsiveMetrics {
        self.last_metrics
            .unwrap_or_else(|| ResponsiveMetrics::for_viewport(1920, 1080, 96))
    }

    /// Collects all live Dynamic Pill frames currently emitted by Continuity subsystems
    /// (Phone OTP / Universal Clipboard, File Transfer progress, Startup Watchdog alert).
    pub fn active_live_activities(&self) -> Vec<LiveActivityFrame> {
        let mut frames = Vec::new();
        if self.is_feature_enabled(FeatureId::F12PhoneBridge) {
            if let Some(otp) = self.phone_bridge.active_otp_pill() {
                let mut frame = otp.to_live_activity();
                frame.title = "Verification code available".into();
                frame.subtitle = None;
                frames.push(frame);
            }
            if let Some(clip) = self.phone_bridge.active_clipboard_pill() {
                let mut frame = clip.clone();
                frame.subtitle = None;
                frames.push(frame);
            }
        }
        if self.is_feature_enabled(FeatureId::F33TransferInterceptor) {
            if let Some(xfer) = self.copy_monitor.public_activity(now_epoch_ms()) {
                frames.push(xfer);
            }
        }
        if self.is_feature_enabled(FeatureId::F34SmartStartAuditor) {
            if let Some(alert) = self.startup_audit.alerts().iter().rev().find(|a| {
                a.decision == startup_audit::WatchdogDecision::Pending
                    && now_epoch_ms().saturating_sub(a.detected_at_ms) < 20_000
            }) {
                let mut frame = alert.to_live_activity();
                frame.id = "glint-startup-alert".into();
                frame.title = "New startup entry detected".into();
                frame.subtitle = Some("Review in Startup Auditor".into());
                frames.push(frame);
            }
        }
        frames.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.id.cmp(&b.id)));
        frames
    }

    fn handle_custom(
        &mut self,
        feature: FeatureId,
        command: &str,
        payload: Option<&str>,
    ) -> ActionOutcome {
        let cmd = command.trim().to_ascii_lowercase();
        let now_ms = now_epoch_ms();
        match feature {
            FeatureId::F08GlintPocket => match cmd.as_str() {
                "close" => {
                    self.pocket.force_close();
                    ActionOutcome::handled(feature, "closed Glint Pocket", DirtyFlags::POCKET)
                }
                "clear" => match self.pocket.execute_action(
                    pocket::PocketActionKind::Clear,
                    None,
                    None,
                    self.execute_win32,
                ) {
                    Ok(pocket::PocketActionOutcome::Cleared { removed_count }) => {
                        ActionOutcome::handled(
                            feature,
                            format!("cleared {removed_count} staged item(s)"),
                            DirtyFlags::POCKET,
                        )
                    }
                    Ok(_) => ActionOutcome::handled(feature, "cleared Pocket", DirtyFlags::POCKET),
                    Err(e) => ActionOutcome::rejected(feature, e),
                },
                "copy_path" => match self.pocket.execute_action(
                    pocket::PocketActionKind::CopyPath,
                    None,
                    None,
                    self.execute_win32,
                ) {
                    Ok(pocket::PocketActionOutcome::PathsCopied { count, .. }) => {
                        ActionOutcome::handled(
                            feature,
                            format!("copied {count} path(s)"),
                            DirtyFlags::POCKET | DirtyFlags::CLIPBOARD,
                        )
                    }
                    Ok(_) => ActionOutcome::handled(feature, "copied paths", DirtyFlags::POCKET),
                    Err(e) => ActionOutcome::rejected(feature, e),
                },
                "send_to_phone" if self.execute_win32 => ActionOutcome::rejected(
                    feature, "Review the selected files and confirm sharing in Glint Pocket."
                ),
                "send_to_phone" => match self.pocket.execute_action(
                    pocket::PocketActionKind::SendToPhone,
                    None,
                    None,
                    self.execute_win32,
                ) {
                    Ok(pocket::PocketActionOutcome::PhoneHandoffQueued { paths, total_bytes }) => {
                        let count = self.phone_bridge.queue_files_for_phone(paths);
                        ActionOutcome::handled(
                            feature,
                            format!(
                                "queued {count} file(s) ({}) for Phone Bridge",
                                pocket::format_bytes(total_bytes)
                            ),
                            DirtyFlags::POCKET | DirtyFlags::CENTER_PILL,
                        )
                    }
                    Ok(_) => {
                        ActionOutcome::handled(feature, "queued for phone", DirtyFlags::POCKET)
                    }
                    Err(e) => ActionOutcome::rejected(feature, e),
                },
                "zip" => {
                    let dest = payload
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from);
                    match self.pocket.execute_action(
                        pocket::PocketActionKind::Zip,
                        dest.as_deref(),
                        None,
                        self.execute_win32,
                    ) {
                        Ok(pocket::PocketActionOutcome::Zipped {
                            archive_path,
                            file_count,
                            ..
                        }) => ActionOutcome::handled(
                            feature,
                            format!(
                                "archived {file_count} item(s) to {}",
                                archive_path.display()
                            ),
                            DirtyFlags::POCKET | DirtyFlags::CENTER_PILL,
                        ),
                        Ok(_) => {
                            ActionOutcome::handled(feature, "zipped Pocket", DirtyFlags::POCKET)
                        }
                        Err(e) => ActionOutcome::rejected(feature, e),
                    }
                }
                "quick_optimize" => match self.pocket.execute_action(
                    pocket::PocketActionKind::QuickOptimize,
                    None,
                    payload,
                    self.execute_win32,
                ) {
                    Ok(pocket::PocketActionOutcome::OptimizeDispatched { count, .. }) => {
                        ActionOutcome::handled(
                            feature,
                            format!("dispatched Quick Optimize for {count} file(s)"),
                            DirtyFlags::POCKET,
                        )
                    }
                    Ok(_) => {
                        ActionOutcome::handled(feature, "optimize dispatched", DirtyFlags::POCKET)
                    }
                    Err(e) => ActionOutcome::rejected(feature, e),
                },
                _ => ActionOutcome::rejected(feature, format!("unknown Pocket command `{cmd}`")),
            },
            FeatureId::F10QuickLook => match cmd.as_str() {
                "from_explorer" => match self.quick_look.open_from_explorer() {
                    Ok(doc) => ActionOutcome::handled(
                        feature,
                        format!("Quick Look opened {}", doc.file_name),
                        DirtyFlags::DOCK,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e),
                },
                "step_next" => match self
                    .quick_look
                    .perform_action(quick_look::QuickLookAction::StepNext, self.execute_win32)
                {
                    Ok(quick_look::QuickLookActionResult::Stepped { path, index, total }) => {
                        ActionOutcome::handled(
                            feature,
                            format!(
                                "Quick Look [{}/{}]: {}",
                                index + 1,
                                total,
                                path.file_name().and_then(|s| s.to_str()).unwrap_or("")
                            ),
                            DirtyFlags::DOCK,
                        )
                    }
                    Ok(_) => ActionOutcome::handled(feature, "stepped next", DirtyFlags::DOCK),
                    Err(e) => ActionOutcome::rejected(feature, e),
                },
                "step_prev" => match self
                    .quick_look
                    .perform_action(quick_look::QuickLookAction::StepPrev, self.execute_win32)
                {
                    Ok(quick_look::QuickLookActionResult::Stepped { path, index, total }) => {
                        ActionOutcome::handled(
                            feature,
                            format!(
                                "Quick Look [{}/{}]: {}",
                                index + 1,
                                total,
                                path.file_name().and_then(|s| s.to_str()).unwrap_or("")
                            ),
                            DirtyFlags::DOCK,
                        )
                    }
                    Ok(_) => ActionOutcome::handled(feature, "stepped prev", DirtyFlags::DOCK),
                    Err(e) => ActionOutcome::rejected(feature, e),
                },
                "open" => match self
                    .quick_look
                    .perform_action(quick_look::QuickLookAction::Open, self.execute_win32)
                {
                    Ok(quick_look::QuickLookActionResult::Opened { path, .. }) => {
                        ActionOutcome::handled(
                            feature,
                            format!("opened {}", path.display()),
                            DirtyFlags::DOCK,
                        )
                    }
                    Ok(_) => ActionOutcome::handled(feature, "opened file", DirtyFlags::DOCK),
                    Err(e) => ActionOutcome::rejected(feature, e),
                },
                "copy" => match self
                    .quick_look
                    .perform_action(quick_look::QuickLookAction::Copy, self.execute_win32)
                {
                    Ok(quick_look::QuickLookActionResult::Copied { path, .. }) => {
                        ActionOutcome::handled(
                            feature,
                            format!("copied {}", path.display()),
                            DirtyFlags::CLIPBOARD,
                        )
                    }
                    Ok(_) => ActionOutcome::handled(feature, "copied file", DirtyFlags::CLIPBOARD),
                    Err(e) => ActionOutcome::rejected(feature, e),
                },
                "send_to_phone" => match self
                    .quick_look
                    .perform_action(quick_look::QuickLookAction::SendToPhone, self.execute_win32)
                {
                    Ok(quick_look::QuickLookActionResult::QueuedForPhone { path }) => {
                        self.phone_bridge.queue_files_for_phone(vec![path.clone()]);
                        ActionOutcome::handled(
                            feature,
                            format!("queued {} for Phone Bridge", path.display()),
                            DirtyFlags::CENTER_PILL,
                        )
                    }
                    Ok(_) => {
                        ActionOutcome::handled(feature, "queued for phone", DirtyFlags::CENTER_PILL)
                    }
                    Err(e) => ActionOutcome::rejected(feature, e),
                },
                "close" => {
                    self.quick_look.close();
                    ActionOutcome::handled(feature, "closed Quick Look", DirtyFlags::DOCK)
                }
                _ => {
                    ActionOutcome::rejected(feature, format!("unknown Quick Look command `{cmd}`"))
                }
            },
            FeatureId::F12PhoneBridge => match cmd.as_str() {
                "copy_otp" => match self.phone_bridge.copy_active_otp(self.execute_win32) {
                    Ok(_) => ActionOutcome::handled(
                        feature,
                        "Copied verification code",
                        DirtyFlags::CLIPBOARD | DirtyFlags::CENTER_PILL,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e),
                },
                "push_clipboard" if self.execute_win32 => ActionOutcome::rejected(
                    feature, "Approve text sharing in Phone Bridge first."
                ),
                "push_clipboard" => {
                    let Some(text) = payload.filter(|s| !s.is_empty()) else {
                        return ActionOutcome::rejected(feature, "missing clipboard text payload");
                    };
                    match self.phone_bridge.push_local_clipboard(text, now_ms) {
                        Some((_, pill)) => ActionOutcome::handled(
                            feature,
                            pill.title,
                            DirtyFlags::CENTER_PILL | DirtyFlags::CLIPBOARD,
                        ),
                        None => ActionOutcome::handled(
                            feature,
                            "clipboard push deduplicated",
                            DirtyFlags::NONE,
                        ),
                    }
                }
                "mdns_info" => ActionOutcome::handled(
                    feature,
                    format!(
                        "{} -> {}:{}",
                        self.phone_bridge.mdns_descriptor().instance_name,
                        self.phone_bridge.mdns_descriptor().ipv4,
                        self.phone_bridge.mdns_descriptor().port
                    ),
                    DirtyFlags::NONE,
                ),
                _ => ActionOutcome::rejected(
                    feature,
                    format!("unknown Phone Bridge command `{cmd}`"),
                ),
            },
            FeatureId::F33TransferInterceptor => match cmd.as_str() {
                "poll" => {
                    let completed = self.copy_monitor.poll_downloads_dir(now_ms);
                    if self.execute_win32 {
                        self.copy_monitor.poll_explorer_live(now_ms);
                    }
                    ActionOutcome::handled(
                        feature,
                        format!(
                            "{} active, {} newly completed",
                            self.copy_monitor.active_transfers().len(),
                            completed.len()
                        ),
                        DirtyFlags::CENTER_PILL,
                    )
                }
                "open_folder" => {
                    let target = payload
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .or_else(|| {
                            self.copy_monitor
                                .latest_completed()
                                .and_then(|t| t.target_path.as_ref())
                                .and_then(|p| p.parent())
                                .map(|p| p.to_string_lossy().into_owned())
                        });
                    let Some(folder) = target else {
                        return ActionOutcome::rejected(feature, "no transfer folder to open");
                    };
                    if self.execute_win32 {
                        shell::launch(&folder);
                    }
                    ActionOutcome::handled(feature, format!("opened {folder}"), DirtyFlags::NONE)
                }
                "drag_to_pocket" => {
                    let path = payload
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from)
                        .or_else(|| {
                            self.copy_monitor
                                .latest_completed()
                                .and_then(|t| t.target_path.clone())
                        });
                    let Some(file_path) = path else {
                        return ActionOutcome::rejected(feature, "no completed transfer to stage");
                    };
                    let added = self.pocket.stage_paths([file_path.clone()], now_ms);
                    ActionOutcome::handled(
                        feature,
                        format!("staged {added} completed transfer(s) in Glint Pocket"),
                        DirtyFlags::POCKET | DirtyFlags::CENTER_PILL,
                    )
                }
                "quick_look_completed" => {
                    let path = self
                        .copy_monitor
                        .latest_completed()
                        .and_then(|t| t.target_path.clone());
                    let Some(file_path) = path else {
                        return ActionOutcome::rejected(
                            feature,
                            "no completed transfer to preview",
                        );
                    };
                    match self.quick_look.open_file(&file_path) {
                        Ok(doc) => ActionOutcome::handled(
                            feature,
                            format!("Quick Look opened {}", doc.file_name),
                            DirtyFlags::DOCK,
                        ),
                        Err(e) => ActionOutcome::rejected(feature, e.to_string()),
                    }
                }
                _ => ActionOutcome::rejected(
                    feature,
                    format!("unknown Copy Monitor command `{cmd}`"),
                ),
            },
            FeatureId::F34SmartStartAuditor => match cmd.as_str() {
                "scan" => {
                    let alerts = self.startup_audit.scan_live(self.execute_win32, now_ms);
                    ActionOutcome::handled(
                        feature,
                        format!(
                            "scanned {} startup app(s), {} new alert(s)",
                            self.startup_audit.entries().len(),
                            alerts.len()
                        ),
                        DirtyFlags::SUITE_CONFIG | DirtyFlags::CENTER_PILL,
                    )
                }
                "set_state" | "block_alert" if self.execute_win32 => ActionOutcome::rejected(
                    feature, "Review and confirm this change in Startup Auditor."
                ),
                "set_state" => {
                    let Some(raw) = payload else {
                        return ActionOutcome::rejected(
                            feature,
                            "expected `<id>:<enabled|delayed60s|disabled>`",
                        );
                    };
                    let Some((id, state_str)) = raw.rsplit_once(':') else {
                        return ActionOutcome::rejected(
                            feature,
                            "expected `<id>:<enabled|delayed60s|disabled>`",
                        );
                    };
                    let state = match state_str.trim().to_ascii_lowercase().as_str() {
                        "enabled" => startup_audit::StartupState::Enabled,
                        "delayed60s" | "delay" => startup_audit::StartupState::Delayed60s,
                        "disabled" => startup_audit::StartupState::Disabled,
                        _ => return ActionOutcome::rejected(feature, "invalid startup state"),
                    };
                    match self
                        .startup_audit
                        .set_entry_state(id.trim(), state, self.execute_win32)
                    {
                        Ok(entry) => ActionOutcome::handled(
                            feature,
                            format!("set `{}` to {:?}", entry.name, entry.state),
                            DirtyFlags::SUITE_CONFIG,
                        ),
                        Err(e) => ActionOutcome::rejected(feature, e),
                    }
                }
                "allow_alert" | "block_alert" => {
                    let Some(id) = payload.map(str::trim).filter(|s| !s.is_empty()) else {
                        return ActionOutcome::rejected(feature, "missing alert id payload");
                    };
                    let allow = cmd == "allow_alert";
                    match self
                        .startup_audit
                        .resolve_alert(id, allow, self.execute_win32)
                    {
                        Ok(dec) => ActionOutcome::handled(
                            feature,
                            format!("watchdog alert `{id}` resolved: {dec:?}"),
                            DirtyFlags::CENTER_PILL | DirtyFlags::SUITE_CONFIG,
                        ),
                        Err(e) => ActionOutcome::rejected(feature, e),
                    }
                }
                _ => {
                    ActionOutcome::rejected(feature, format!("unknown Smart Start command `{cmd}`"))
                }
            },
            FeatureId::F43AppUninstaller => match cmd.as_str() {
                "scan" => {
                    let count = self.app_cleaner.scan_installed_live(self.execute_win32);
                    ActionOutcome::handled(
                        feature,
                        format!("indexed {count} installed app(s)"),
                        DirtyFlags::SUITE_CONFIG,
                    )
                }
                "recycle_leftovers" if self.execute_win32 => ActionOutcome::rejected(
                    feature, "Review possible data folders in App Uninstaller. Automatic removal is unavailable."
                ),
                "recycle_leftovers" => match self
                    .app_cleaner
                    .recycle_selected_leftovers(self.execute_win32)
                {
                    Ok(report) => ActionOutcome::handled(
                        feature,
                        format!(
                            "recycled {} folder(s) ({} reclaimed, {} blocked)",
                            report.recycled_paths.len(),
                            pocket::format_bytes(report.bytes_reclaimed),
                            report.blocked_paths.len()
                        ),
                        DirtyFlags::SUITE_CONFIG,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e),
                },
                _ => {
                    ActionOutcome::rejected(feature, format!("unknown App Cleaner command `{cmd}`"))
                }
            },
            _ => ActionOutcome::Unhandled,
        }
    }
}

impl FeatureRuntime for ContinuityDomain {
    fn domain_name(&self) -> &'static str {
        "continuity"
    }

    fn owned_features(&self) -> &'static [FeatureId] {
        &OWNED_FEATURES
    }

    fn handle_action(&mut self, action: &SuiteAction) -> ActionOutcome {
        let now_ms = now_epoch_ms();
        match action {
            SuiteAction::OpenFeature { feature } if Self::owns(*feature) => match feature {
                FeatureId::F08GlintPocket => {
                    self.pocket.open(pocket::WakeTrigger::ManualHotkey);
                    ActionOutcome::handled(*feature, "opened Glint Pocket", DirtyFlags::POCKET)
                }
                FeatureId::F10QuickLook => {
                    if self.execute_win32 {
                        match self.quick_look.open_from_explorer() {
                            Ok(doc) => ActionOutcome::handled(
                                *feature,
                                format!("Quick Look opened {}", doc.file_name),
                                DirtyFlags::DOCK,
                            ),
                            Err(e) => ActionOutcome::rejected(*feature, e),
                        }
                    } else {
                        ActionOutcome::handled(
                            *feature,
                            self.quick_look.summary(),
                            DirtyFlags::DOCK,
                        )
                    }
                }
                FeatureId::F12PhoneBridge => ActionOutcome::handled(
                    *feature,
                    self.phone_bridge.summary(),
                    DirtyFlags::DOCK | DirtyFlags::CENTER_PILL,
                ),
                FeatureId::F33TransferInterceptor => ActionOutcome::handled(
                    *feature,
                    self.copy_monitor.summary(),
                    DirtyFlags::CENTER_PILL,
                ),
                FeatureId::F34SmartStartAuditor => {
                    if self.startup_audit.entries().is_empty() && self.execute_win32 {
                        self.startup_audit.scan_live(false, now_ms);
                    }
                    ActionOutcome::handled(
                        *feature,
                        self.startup_audit.summary(),
                        DirtyFlags::SUITE_CONFIG,
                    )
                }
                FeatureId::F43AppUninstaller => {
                    if self.app_cleaner.installed_apps().is_empty() && self.execute_win32 {
                        self.app_cleaner.scan_installed_live(false);
                    }
                    ActionOutcome::handled(
                        *feature,
                        self.app_cleaner.summary(),
                        DirtyFlags::SUITE_CONFIG,
                    )
                }
                _ => ActionOutcome::Unhandled,
            },
            SuiteAction::ToggleFeature { feature } if Self::owns(*feature) => {
                let next = !self.is_feature_enabled(*feature);
                self.set_feature_enabled(*feature, next);
                ActionOutcome::handled(
                    *feature,
                    format!(
                        "{} {}",
                        feature.meta().slug,
                        if next { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::SUITE_CONFIG | DirtyFlags::DOCK,
                )
            }
            SuiteAction::SetFeatureEnabled { feature, enabled } if Self::owns(*feature) => {
                self.set_feature_enabled(*feature, *enabled);
                ActionOutcome::handled(
                    *feature,
                    format!(
                        "{} {}",
                        feature.meta().slug,
                        if *enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::SUITE_CONFIG | DirtyFlags::DOCK,
                )
            }
            SuiteAction::OpenPocket => {
                self.pocket.open(pocket::WakeTrigger::ManualHotkey);
                ActionOutcome::handled(
                    FeatureId::F08GlintPocket,
                    self.pocket.summary(),
                    DirtyFlags::POCKET,
                )
            }
            SuiteAction::StageFilesInPocket { paths } => {
                let added = self
                    .pocket
                    .stage_paths(paths.iter().map(PathBuf::from), now_ms);
                ActionOutcome::handled(
                    FeatureId::F08GlintPocket,
                    format!("staged {added} file(s) ({} total)", self.pocket.len()),
                    DirtyFlags::POCKET,
                )
            }
            SuiteAction::QuickLookFile { path } => {
                match self.quick_look.open_file(&PathBuf::from(path)) {
                    Ok(doc) => ActionOutcome::handled(
                        FeatureId::F10QuickLook,
                        format!("previewing {} ({})", doc.file_name, doc.metadata_badge),
                        DirtyFlags::DOCK,
                    ),
                    Err(e) => ActionOutcome::rejected(FeatureId::F10QuickLook, e.to_string()),
                }
            }
            SuiteAction::PhoneSyncClipboard if self.execute_win32 => ActionOutcome::rejected(
                FeatureId::F12PhoneBridge,
                "Use Phone Bridge to approve a one-time clipboard transfer.",
            ),
            SuiteAction::PhoneSyncClipboard => ActionOutcome::handled(
                FeatureId::F12PhoneBridge,
                format!(
                    "Universal Clipboard sync ready ({})",
                    self.phone_bridge.summary()
                ),
                DirtyFlags::CENTER_PILL | DirtyFlags::CLIPBOARD,
            ),
            SuiteAction::PhoneStartContinuityCamera if self.execute_win32 => {
                ActionOutcome::rejected(
                    FeatureId::F12PhoneBridge,
                    "Choose Take a photo on the approved phone.",
                )
            }
            SuiteAction::PhoneStartContinuityCamera => {
                let (_, pill) = self.phone_bridge.start_continuity_camera(
                    phone_bridge_v2::ContinuityCameraMode::DocumentScan,
                    "quick_settings",
                    now_ms,
                );
                ActionOutcome::handled(
                    FeatureId::F12PhoneBridge,
                    pill.title,
                    DirtyFlags::CENTER_PILL,
                )
            }
            SuiteAction::CleanUninstallApp { app_id } => {
                if self.app_cleaner.installed_apps().is_empty() && self.execute_win32 {
                    self.app_cleaner.scan_installed_live(false);
                }
                match self.app_cleaner.prepare_clean_plan(app_id) {
                    Ok(plan) => ActionOutcome::handled(
                        FeatureId::F43AppUninstaller,
                        format!(
                            "prepared uninstall plan for {} ({} leftover(s), {})",
                            plan.app.display_name,
                            plan.leftovers.len(),
                            pocket::format_bytes(plan.total_reclaimable_bytes)
                        ),
                        DirtyFlags::SUITE_CONFIG,
                    ),
                    Err(e) => ActionOutcome::rejected(FeatureId::F43AppUninstaller, e),
                }
            }
            SuiteAction::Custom {
                feature,
                command,
                payload,
            } if Self::owns(*feature) => self.handle_custom(*feature, command, payload.as_deref()),
            _ => ActionOutcome::Unhandled,
        }
    }

    fn health_report(&self) -> Vec<FeatureHealth> {
        let state_for = |f: FeatureId, active: bool, summary: String| -> FeatureHealth {
            if !self.is_feature_enabled(f) {
                FeatureHealth::disabled(f, "disabled by user")
            } else if active {
                FeatureHealth {
                    feature: f,
                    status: DomainStatus::Active,
                    summary,
                }
            } else {
                FeatureHealth::ready(f, summary)
            }
        };

        vec![
            state_for(
                FeatureId::F08GlintPocket,
                self.pocket.is_visible() || !self.pocket.is_empty(),
                self.pocket.summary(),
            ),
            state_for(
                FeatureId::F10QuickLook,
                self.quick_look.is_open(),
                self.quick_look.summary(),
            ),
            state_for(
                FeatureId::F12PhoneBridge,
                self.phone_bridge.is_paired_connected()
                    || self.phone_bridge.active_otp_pill().is_some(),
                self.phone_bridge.summary(),
            ),
            state_for(
                FeatureId::F33TransferInterceptor,
                !self.copy_monitor.active_transfers().is_empty(),
                self.copy_monitor.summary(),
            ),
            state_for(
                FeatureId::F34SmartStartAuditor,
                !self.startup_audit.pending_alerts().is_empty(),
                self.startup_audit.summary(),
            ),
            state_for(
                FeatureId::F43AppUninstaller,
                self.app_cleaner.active_plan().is_some(),
                self.app_cleaner.summary(),
            ),
        ]
    }
}

// ============================================================================
// Comprehensive Wave 2 Continuity Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::net::Ipv4Addr;
    use std::path::Path;

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "glint-continuity-{tag}-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn all_nine_viewports() -> [(&'static str, u32, u32, u32); 9] {
        [
            ("1280x720@100%", 1280, 720, 96),
            ("1366x768@100%", 1366, 768, 96),
            ("1920x1080@100%", 1920, 1080, 96),
            ("1920x1080@125%", 1920, 1080, 120),
            ("2560x1440@150%", 2560, 1440, 144),
            ("3440x1440 Ultrawide", 3440, 1440, 96),
            ("3840x2160@200%", 3840, 2160, 192),
            ("1080x1920 Portrait", 1080, 1920, 96),
            ("1080x1920 Portrait@150%", 1080, 1920, 144),
        ]
    }

    // ------------------------------------------------------------------------
    // #8 Glint Pocket: Drag-Shake, Wake Zones, CF_HDROP & Pure-Rust ZIP
    // ------------------------------------------------------------------------

    #[test]
    fn pocket_drag_shake_detection_and_wake_zones() {
        let mut detector = pocket::ShakeDetector::default();
        let metrics = ResponsiveMetrics::for_viewport(1920, 1080, 96);

        // Ignoring movement when drag is NOT active.
        assert_eq!(
            detector.record_sample(500.0, 500.0, 10, Some(&metrics)),
            None
        );
        assert_eq!(
            detector.record_sample(620.0, 500.0, 40, Some(&metrics)),
            None
        );

        // Rapid left-right-left-right reversals during active drag triggers DragShake.
        detector.set_drag_active(true);
        let xs = [500.0, 580.0, 490.0, 590.0, 480.0];
        let mut fired = None;
        for (i, &x) in xs.iter().enumerate() {
            if let Some(trig) =
                detector.record_sample(x, 420.0, 1000 + i as u64 * 45, Some(&metrics))
            {
                fired = Some(trig);
                break;
            }
        }
        assert_eq!(fired, Some(pocket::WakeTrigger::DragShake));

        // Cooldown prevents duplicate firing immediately after.
        assert_eq!(
            detector.record_sample(600.0, 420.0, 1300, Some(&metrics)),
            None
        );

        // Right-edge dwell wake zone triggers after WAKE_DWELL_MS.
        let edge_x = metrics.viewport_w - 4.0;
        let edge_y = metrics.viewport_h * 0.45;
        assert_eq!(
            detector.record_sample(edge_x, edge_y, 3000, Some(&metrics)),
            None
        );
        assert_eq!(
            detector.record_sample(edge_x, edge_y, 3000 + pocket::WAKE_DWELL_MS, Some(&metrics)),
            Some(pocket::WakeTrigger::RightEdgeZone)
        );

        // Center pill wake zone triggers after dwell.
        let pill = pocket::center_pill_wake_zone(&metrics);
        let px = pill.x + pill.w * 0.5;
        let py = pill.y + pill.h * 0.5;
        assert_eq!(detector.record_sample(px, py, 5000, Some(&metrics)), None);
        assert_eq!(
            detector.record_sample(px, py, 5000 + pocket::WAKE_DWELL_MS, Some(&metrics)),
            Some(pocket::WakeTrigger::CenterPillZone)
        );
    }

    #[test]
    fn pocket_cf_hdrop_round_trip_and_pure_rust_zip_inspected_by_quick_look() {
        let dir = unique_temp_dir("pocket-zip");
        let file_a = dir.join("notes.md");
        let nested_dir = dir.join("assets");
        fs::create_dir_all(&nested_dir).unwrap();
        let file_b = nested_dir.join("shader.rs");
        fs::write(&file_a, "# Glint Pocket\nZero-copy staging!").unwrap();
        fs::write(&file_b, "pub fn main() { println!(\"ok\"); }\n").unwrap();

        // Verify CF_HDROP UTF-16LE DROPFILES serialization/deserialization round-trip.
        let hdrop_bytes = pocket::build_cf_hdrop_bytes(&[file_a.clone(), file_b.clone()]);
        let decoded_paths = pocket::parse_cf_hdrop_bytes(&hdrop_bytes).unwrap();
        assert_eq!(decoded_paths, vec![file_a.clone(), file_b.clone()]);

        // Verify IEEE CRC-32 standard test vector ("123456789" -> 0xCBF43926).
        assert_eq!(pocket::crc32_ieee(b"123456789"), 0xcbf4_3926);

        // Stage into PocketShelf and execute 1-click Zip + CopyPath + QuickOptimize + Clear.
        let mut shelf = pocket::PocketShelf::new();
        assert_eq!(
            shelf.stage_paths([file_a.clone(), nested_dir.clone()], 100),
            2
        );
        // Deduplication check
        assert_eq!(shelf.stage_paths([file_a.clone()], 101), 0);

        let zip_out = dir.join("bundle.zip");
        let zip_res = shelf
            .execute_action(pocket::PocketActionKind::Zip, Some(&zip_out), None, false)
            .unwrap();
        match zip_res {
            pocket::PocketActionOutcome::Zipped {
                archive_path,
                file_count,
                total_bytes,
            } => {
                assert_eq!(archive_path, zip_out);
                assert_eq!(file_count, 3); // notes.md + assets/ + assets/shader.rs
                assert!(total_bytes > 40);
            }
            other => panic!("expected Zipped outcome, got {other:?}"),
        }

        // Cross-check with Quick Look's pure-Rust ZIP central-directory inspector!
        let preview = quick_look::load_preview(&zip_out).unwrap();
        assert_eq!(preview.kind, quick_look::PreviewKind::ArchiveZip);
        match preview.payload {
            quick_look::PreviewPayload::Archive(info) => {
                assert_eq!(info.format, "ZIP");
                assert_eq!(info.total_entries, 3);
                assert!(info
                    .entries
                    .iter()
                    .any(|e| e.name == "notes.md" && e.method == "Store"));
                assert!(info.entries.iter().any(|e| e.name == "assets/shader.rs"
                    && e.crc32
                        == Some(pocket::crc32_ieee(b"pub fn main() { println!(\"ok\"); }\n"))));
            }
            other => panic!("expected Archive payload, got {other:?}"),
        }

        // Verify CopyPath & QuickOptimize & Clear actions.
        let cp = shelf
            .execute_action(pocket::PocketActionKind::CopyPath, None, None, false)
            .unwrap();
        assert!(matches!(
            cp,
            pocket::PocketActionOutcome::PathsCopied { count: 2, .. }
        ));

        let opt = shelf
            .execute_action(
                pocket::PocketActionKind::QuickOptimize,
                None,
                Some("webp_to_png"),
                false,
            )
            .unwrap();
        assert!(matches!(
            opt,
            pocket::PocketActionOutcome::OptimizeDispatched { count: 2, .. }
        ));

        let cleared = shelf
            .execute_action(pocket::PocketActionKind::Clear, None, None, false)
            .unwrap();
        assert!(matches!(
            cleared,
            pocket::PocketActionOutcome::Cleared { removed_count: 2 }
        ));
        assert!(shelf.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    // ------------------------------------------------------------------------
    // #10 Glint Quick Look: TAR, Code/Markdown, GLB, OBJ, Image, PDF & Stepping
    // ------------------------------------------------------------------------

    fn make_tar_block(name: &str, data: &[u8], is_dir: bool) -> Vec<u8> {
        let mut header = [0u8; 512];
        let name_bytes = name.as_bytes();
        header[..name_bytes.len()].copy_from_slice(name_bytes);
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        let size_oct = format!("{:011o}\0", if is_dir { 0 } else { data.len() });
        header[124..136].copy_from_slice(size_oct.as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[148..156].fill(b' ');
        header[156] = if is_dir { b'5' } else { b'0' };
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        let chk = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(chk.as_bytes());

        let mut out = header.to_vec();
        if !is_dir && !data.is_empty() {
            out.extend_from_slice(data);
            let rem = data.len() % 512;
            if rem != 0 {
                out.resize(out.len() + (512 - rem), 0);
            }
        }
        out
    }

    #[test]
    fn quick_look_inspects_tar_code_markdown_glb_obj_image_pdf_and_steps_neighbors() {
        let dir = unique_temp_dir("quicklook");

        // 1. TAR archive
        let tar_path = dir.join("01_release.tar");
        let mut tar_bytes = Vec::new();
        tar_bytes.extend(make_tar_block("dist/", &[], true));
        tar_bytes.extend(make_tar_block(
            "dist/README.txt",
            b"Hello from Glint TAR!",
            false,
        ));
        tar_bytes.resize(tar_bytes.len() + 1024, 0);
        fs::write(&tar_path, &tar_bytes).unwrap();
        let tar_doc = quick_look::load_preview(&tar_path).unwrap();
        assert_eq!(tar_doc.kind, quick_look::PreviewKind::ArchiveTar);
        match &tar_doc.payload {
            quick_look::PreviewPayload::Archive(info) => {
                assert_eq!(info.total_entries, 2);
                assert_eq!(info.entries[0].name, "dist/");
                assert!(info.entries[0].is_dir);
                assert_eq!(info.entries[1].name, "dist/README.txt");
                assert_eq!(info.entries[1].uncompressed_bytes, 21);
            }
            other => panic!("expected TAR archive payload, got {other:?}"),
        }

        // 2. Rust Code syntax highlighting
        let rs_path = dir.join("02_engine.rs");
        fs::write(
            &rs_path,
            "#[derive(Debug)]\npub fn answer() -> u32 {\n    // comment\n    let msg = \"hi\";\n    42\n}\n",
        )
        .unwrap();
        let rs_doc = quick_look::load_preview(&rs_path).unwrap();
        assert_eq!(rs_doc.kind, quick_look::PreviewKind::Code);
        match &rs_doc.payload {
            quick_look::PreviewPayload::Code {
                language, lines, ..
            } => {
                assert_eq!(*language, quick_look::CodeLanguage::Rust);
                assert!(lines[0]
                    .spans
                    .iter()
                    .any(|s| s.kind == quick_look::SyntaxTokenKind::MacroOrAttr));
                assert!(lines[1]
                    .spans
                    .iter()
                    .any(|s| s.kind == quick_look::SyntaxTokenKind::Keyword && s.text == "fn"));
                assert!(lines[2]
                    .spans
                    .iter()
                    .any(|s| s.kind == quick_look::SyntaxTokenKind::Comment));
                assert!(lines[3]
                    .spans
                    .iter()
                    .any(|s| s.kind == quick_look::SyntaxTokenKind::StringLit));
                assert!(lines[4]
                    .spans
                    .iter()
                    .any(|s| s.kind == quick_look::SyntaxTokenKind::NumberLit && s.text == "42"));
            }
            other => panic!("expected Code payload, got {other:?}"),
        }

        // 3. Markdown headings & inline code
        let md_path = dir.join("03_spec.md");
        fs::write(
            &md_path,
            "# Glint 1.0\n## Quick Look\nRun `cargo test` fast.\n",
        )
        .unwrap();
        let md_doc = quick_look::load_preview(&md_path).unwrap();
        assert_eq!(md_doc.kind, quick_look::PreviewKind::Markdown);
        match &md_doc.payload {
            quick_look::PreviewPayload::Markdown {
                headings, lines, ..
            } => {
                assert_eq!(headings.len(), 2);
                assert_eq!(headings[0].level, 1);
                assert_eq!(headings[1].text, "Quick Look");
                assert!(lines[2]
                    .spans
                    .iter()
                    .any(|s| s.kind == quick_look::SyntaxTokenKind::InlineCode));
            }
            other => panic!("expected Markdown payload, got {other:?}"),
        }

        // 4. 3D GLB (glTF 2.0 binary)
        let glb_path = dir.join("04_prism.glb");
        let mut gltf_json = serde_json::json!({
            "asset": { "version": "2.0", "generator": "Glint3D" },
            "nodes": [{ "mesh": 0 }],
            "materials": [{ "name": "Glass" }],
            "accessors": [
                { "count": 24, "min": [-1.0, -2.0, -3.0], "max": [1.0, 2.0, 3.0] },
                { "count": 36 }
            ],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0 },
                    "indices": 1,
                    "mode": 4
                }]
            }]
        })
        .to_string()
        .into_bytes();
        while !gltf_json.len().is_multiple_of(4) {
            gltf_json.push(b' ');
        }
        let total_glb_len = (12 + 8 + gltf_json.len()) as u32;
        let mut glb = Vec::with_capacity(total_glb_len as usize);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&total_glb_len.to_le_bytes());
        glb.extend_from_slice(&(gltf_json.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4e4f_534au32.to_le_bytes()); // JSON chunk
        glb.extend_from_slice(&gltf_json);
        fs::write(&glb_path, &glb).unwrap();

        let glb_doc = quick_look::load_preview(&glb_path).unwrap();
        assert_eq!(glb_doc.kind, quick_look::PreviewKind::Model3D);
        match &glb_doc.payload {
            quick_look::PreviewPayload::Model3D(m) => {
                assert_eq!(m.format, "GLB");
                assert_eq!(m.generator.as_deref(), Some("Glint3D"));
                assert_eq!(m.vertex_count, 24);
                assert_eq!(m.triangle_count, 12);
                assert_eq!(m.material_count, 1);
                assert_eq!(m.bounds_min, Some([-1.0, -2.0, -3.0]));
                assert_eq!(m.bounds_max, Some([1.0, 2.0, 3.0]));
            }
            other => panic!("expected Model3D payload, got {other:?}"),
        }

        // 5. Wavefront OBJ (quad triangulated to 2 tris)
        let obj_path = dir.join("05_quad.obj");
        fs::write(
            &obj_path,
            "o Panel\nusemtl Nightfall\nv 0 0 0\nv 2 0 0\nv 2 1 0\nv 0 1 0\nf 1 2 3 4\n",
        )
        .unwrap();
        let obj_doc = quick_look::load_preview(&obj_path).unwrap();
        match &obj_doc.payload {
            quick_look::PreviewPayload::Model3D(m) => {
                assert_eq!(m.format, "OBJ");
                assert_eq!(m.vertex_count, 4);
                assert_eq!(m.face_count, 1);
                assert_eq!(m.triangle_count, 2);
                assert_eq!(m.material_count, 1);
                assert_eq!(m.bounds_max, Some([2.0, 1.0, 0.0]));
            }
            other => panic!("expected OBJ Model3D payload, got {other:?}"),
        }

        // 6. PNG header decoder
        let png_path = dir.join("06_banner.png");
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1920u32.to_be_bytes());
        png.extend_from_slice(&1080u32.to_be_bytes());
        png.push(8); // bit depth
        png.push(6); // RGBA
        png.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0]);
        fs::write(&png_path, &png).unwrap();
        let png_doc = quick_look::load_preview(&png_path).unwrap();
        match &png_doc.payload {
            quick_look::PreviewPayload::Image(img) => {
                assert_eq!(img.format, "PNG");
                assert_eq!((img.width, img.height), (1920, 1080));
                assert!(img.has_alpha);
            }
            other => panic!("expected Image payload, got {other:?}"),
        }

        // 7. PDF structural inspector
        let pdf_path = dir.join("07_manual.pdf");
        fs::write(
            &pdf_path,
            b"%PDF-1.7\n1 0 obj << /Type /Pages /Count 5 >> endobj\n2 0 obj << /Title (Glint Field Guide) >> endobj\n",
        )
        .unwrap();
        let pdf_doc = quick_look::load_preview(&pdf_path).unwrap();
        match &pdf_doc.payload {
            quick_look::PreviewPayload::Pdf(pdf) => {
                assert_eq!(pdf.version, "1.7");
                assert_eq!(pdf.page_count, 5);
                assert_eq!(pdf.title.as_deref(), Some("Glint Field Guide"));
            }
            other => panic!("expected PDF payload, got {other:?}"),
        }

        // 8. Neighbor stepping (← / →) inside QuickLookSession
        let mut session = quick_look::QuickLookSession::new();
        session.open_file(&tar_path).unwrap();
        assert_eq!(session.neighbors().len(), 7);
        assert_eq!(session.current_index(), 0);
        let next = session.step_neighbor(1).unwrap();
        assert_eq!(next.file_name, "02_engine.rs");
        let prev = session.step_neighbor(-1).unwrap();
        assert_eq!(prev.file_name, "01_release.tar");
        let wrapped = session.step_neighbor(-1).unwrap();
        assert_eq!(wrapped.file_name, "07_manual.pdf");

        let _ = fs::remove_dir_all(&dir);
    }

    // ------------------------------------------------------------------------
    // #12 Phone Bridge 2.0: OTP Edge Cases, AEAD Crypto, Clipboard Dedup & mDNS
    // ------------------------------------------------------------------------

    #[test]
    fn phone_bridge_otp_extraction_positive_and_negative_edge_cases() {
        // Positive cases — must extract exact digits
        let positives = [
            ("Your verification code is 482910.", "482910", None),
            (
                "G-391042 is your Google verification code.",
                "391042",
                Some("G"),
            ),
            ("OTP: 817263. Never share this with anyone.", "817263", None),
            ("OTP:817263", "817263", None),
            ("Use 738-291 to sign in to GitHub", "738291", None),
            ("Apple ID Code: 604 918. Do not share it.", "604918", None),
            ("Your bank passcode is 9948", "9948", None),
            ("8-digit backup security token: 84729103", "84729103", None),
            (
                "FB-829104 is your Facebook confirmation code",
                "829104",
                Some("FB"),
            ),
            ("2FA code [551920] expires in 5 minutes", "551920", None),
            ("Your temporary PIN is 2025", "2025", None), // explicit adjacent strong cue
        ];
        for (msg, expected, expected_prefix) in positives {
            let m = phone_bridge_v2::extract_otp_code(msg)
                .unwrap_or_else(|| panic!("expected OTP `{expected}` from `{msg}`"));
            assert_eq!(m.code, expected, "msg: {msg}");
            assert_eq!(m.vendor_prefix.as_deref(), expected_prefix, "msg: {msg}");
        }

        // Negative cases — MUST strictly return None (zero false positives!)
        let negatives = [
            "Your order #482910 has shipped!",
            "Total charged: $1999.00 on your Visa ending in 4821",
            "Total price is €4500 or £2025 today",
            "Copyright 2026 Glint Labs. All rights reserved.",
            "Meeting scheduled for 2026-12-18 at 14:30",
            "Call us at +1-800-555-0199 or 555-123-4567 for verification",
            "Shipped to San Francisco, CA 94105",
            "Server listening on 192.168.1.1:8080",
            "Invoice #918273 due in 2026 for $4200",
            "Your verification code is 1234567890",
            "Your verification code is 123",
            "Welcome to Glint 2026! Download size is 4096KB.",
            "Happy birthday! Party starts at 2000 hours in room 4812.",
            "Account verification complete for 2026. Your card ending in 4821 was billed $2500.",
            "Track shipment ref 774210 at example.com",
        ];
        for msg in negatives {
            let got = phone_bridge_v2::extract_otp_code(msg);
            assert!(got.is_none(), "false positive OTP {got:?} for `{msg}`");
        }
    }

    #[test]
    fn phone_bridge_aead_clipboard_dedup_camera_and_mdns() {
        // 1. Authenticated XChaCha20-Poly1305 bidirectional round-trip + tamper/replay rejection
        let key = [42u8; 32];
        let mut aad = [0u8; 32];
        aad[0] = 0x80;
        aad[16] = 0x11;
        let mut pc = phone_bridge_v2::BridgeCryptoSession::new(&key, aad, true);
        let mut phone = phone_bridge_v2::BridgeCryptoSession::new(&key, aad, false);

        let telemetry = phone_bridge_v2::PairedDeviceTelemetry::new(
            "dev-1",
            "iPhone 16 Pro",
            phone_bridge_v2::PhonePlatform::Ios,
            84,
            true,
            -52,
            10_000,
        );
        let env = phone_bridge_v2::BridgeEnvelope::Telemetry(telemetry.clone());
        let wire = phone.encrypt_envelope(&env).unwrap();
        // Tampered ciphertext must fail authentication
        let mut tampered = wire.clone();
        tampered[0] ^= 0xff;
        assert!(pc.decrypt_envelope(tampered).is_err());
        // Valid ciphertext decrypts cleanly
        let decoded = pc.decrypt_envelope(wire.clone()).unwrap();
        assert_eq!(decoded, env);
        // Replay with stale nonce must fail
        assert!(pc.decrypt_envelope(wire).is_err());

        // 2. Universal Clipboard deduplication & 1-second pill feedback
        let mut bridge = phone_bridge_v2::PhoneBridgeV2::new();
        bridge.update_telemetry(telemetry);
        let incoming_clip = phone_bridge_v2::ClipboardSyncMessage::from_text(
            phone_bridge_v2::SyncOrigin::Phone,
            "https://glint.dev/release",
            "iPhone 16 Pro",
            20_000,
        );
        let pill = bridge
            .handle_incoming_envelope(
                phone_bridge_v2::BridgeEnvelope::ClipboardSync(incoming_clip.clone()),
                20_000,
                false,
            )
            .expect("should emit 1s pill");
        assert_eq!(pill.title, "Copied from iPhone 16 Pro");
        assert_eq!(pill.expires_in_secs, Some(1));

        // Echo push back within dedup window must be suppressed!
        assert!(bridge
            .push_local_clipboard("https://glint.dev/release", 20_500)
            .is_none());
        // Different content pushes cleanly!
        let (out_env, out_pill) = bridge
            .push_local_clipboard("cargo test --release", 20_600)
            .expect("distinct clipboard should push");
        assert!(matches!(
            out_env,
            phone_bridge_v2::BridgeEnvelope::ClipboardSync(_)
        ));
        assert_eq!(out_pill.title, "Sent to iPhone 16 Pro");
        assert_eq!(out_pill.expires_in_secs, Some(1));

        // 3. Incoming SMS triggers 1-click CopyCode pill
        let otp_pill = bridge
            .ingest_notification(
                phone_bridge_v2::IncomingPhoneNotification {
                    id: "sms-9".into(),
                    app_name: "Messages".into(),
                    sender: "GitHub".into(),
                    body: "Your GitHub verification code is 482910".into(),
                    received_at_ms: 21_000,
                    supports_reply: false,
                },
                21_000,
            )
            .expect("should create OTP pill");
        assert!(otp_pill.title.contains("482910"));
        assert_eq!(bridge.copy_active_otp(false).unwrap(), "482910");

        // 4. Continuity Camera request & result lifecycle
        let (cam_req_env, _) = bridge.start_continuity_camera(
            phone_bridge_v2::ContinuityCameraMode::DocumentScan,
            "pocket",
            22_000,
        );
        let req_id = match cam_req_env {
            phone_bridge_v2::BridgeEnvelope::CameraRequest(r) => {
                assert!(r.auto_deskew);
                r.request_id
            }
            _ => panic!("expected CameraRequest"),
        };
        assert!(bridge.pending_camera().is_some());
        let res_pill = bridge.handle_incoming_envelope(
            phone_bridge_v2::BridgeEnvelope::CameraResult(phone_bridge_v2::CameraResultFrame {
                request_id: req_id,
                mime: "image/jpeg".into(),
                width: 2400,
                height: 3200,
                byte_len: 420_000,
                saved_path: None,
                completed_at_ms: 25_000,
            }),
            25_000,
            false,
        );
        assert!(res_pill.is_some());
        assert!(bridge.pending_camera().is_none());

        // 5. mDNS `_glint._tcp.local.` packet & TXT RDATA round-trip
        bridge.configure_mdns(
            "workstation",
            47_812,
            Ipv4Addr::new(192, 168, 1, 44),
            "a1b2c3d4",
        );
        let mdns = bridge.mdns_descriptor();
        assert_eq!(mdns.service_type, "_glint._tcp.local.");
        assert_eq!(mdns.instance_name, "workstation._glint._tcp.local.");
        let txt = mdns.encode_txt_rdata();
        let parsed_txt = phone_bridge_v2::MdnsServiceDescriptor::parse_txt_rdata(&txt);
        assert!(parsed_txt.contains(&("ver".into(), "2".into())));
        assert!(parsed_txt.contains(&("proto".into(), "xchacha20poly1305".into())));
        let pkt = mdns.encode_mdns_announcement(120);
        assert!(pkt.len() > 80);
        assert_eq!(&pkt[2..4], &0x8400u16.to_be_bytes()); // Authoritative mDNS response
        assert_eq!(&pkt[6..8], &4u16.to_be_bytes()); // 4 answer RRs (PTR, SRV, TXT, A)
    }

    // ------------------------------------------------------------------------
    // #33 Copy & Download Progress Monitor: Velocity, ETA, Completion & UIA Parser
    // ------------------------------------------------------------------------

    #[test]
    fn transfer_history_requires_completion_evidence_and_hides_private_paths() {
        use copy_monitor::{parse_explorer_status_texts, CopyMonitor, TransferState};
        let mut monitor = CopyMonitor::with_downloads_dir(PathBuf::new());
        let sample = |percent: f64, title: &str| {
            parse_explorer_status_texts(
                15,
                title,
                &["Copying secret.pdf from Private to Archive".into()],
                Some(percent),
                1_000,
            )
            .unwrap()
        };
        monitor.merge_explorer_snapshot(vec![sample(97., "97% complete")], 1_000);
        let pill = monitor.public_activity(1_100).unwrap();
        assert_eq!(pill.title, "Copying files");
        assert!(pill.subtitle.is_none());
        monitor.merge_explorer_snapshot(Vec::new(), 2_000);
        assert!(monitor.completed_transfers().is_empty());
        assert_eq!(monitor.ended_transfers()[0].state, TransferState::Ended);
        assert!(monitor.public_activity(2_000).is_none());
        monitor.merge_explorer_snapshot(vec![sample(99., "Cancelling")], 3_000);
        monitor.merge_explorer_snapshot(Vec::new(), 4_000);
        assert_eq!(monitor.ended_transfers()[0].state, TransferState::Cancelled);
        monitor.merge_explorer_snapshot(vec![sample(100., "100% complete")], 5_000);
        monitor.merge_explorer_snapshot(Vec::new(), 6_000);
        assert_eq!(monitor.completed_transfers().len(), 1);
        assert!(monitor.latest_completed().unwrap().target_path.is_none());
        assert!(monitor.public_activity(6_100).is_some());
        assert!(monitor.public_activity(14_000).is_none());
    }

    #[test]
    fn removed_partial_does_not_claim_an_existing_target() {
        let dir = unique_temp_dir("transfer-existing");
        let mut monitor = copy_monitor::CopyMonitor::with_downloads_dir(dir.clone());
        let partial = dir.join("duplicate.txt.part");
        let original = dir.join("duplicate.txt");
        fs::write(&original, b"original").unwrap();
        fs::write(&partial, b"new").unwrap();
        fs::write(dir.join(".glint-test.part"), b"internal").unwrap();
        monitor.poll_downloads_dir(1_000);
        assert_eq!(monitor.active_transfers().len(), 1);
        fs::remove_file(partial).unwrap();
        assert!(monitor.poll_downloads_dir(2_000).is_empty());
        assert!(monitor.active_transfers().is_empty());
        assert_eq!(monitor.ended_transfers().len(), 1);
        assert_eq!(fs::read(original).unwrap(), b"original");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn copy_monitor_velocity_eta_completion_and_explorer_status_parsing() {
        // 1. Velocity & ETA math
        let bps1 = copy_monitor::smooth_velocity_bps(0.0, 0, 10 * 1024 * 1024, 1_000);
        assert!((bps1 - 10.0 * 1024.0 * 1024.0).abs() < 1.0);
        let bps2 =
            copy_monitor::smooth_velocity_bps(bps1, 10 * 1024 * 1024, 30 * 1024 * 1024, 1_000);
        // EMA: 0.35 * 20MB/s + 0.65 * 10MB/s = 13.5 MB/s
        assert!((bps2 - 13.5 * 1024.0 * 1024.0).abs() < 10.0);
        let eta = copy_monitor::compute_eta_secs(
            30 * 1024 * 1024,
            Some(165 * 1024 * 1024),
            13.5 * 1024.0 * 1024.0,
        );
        assert_eq!(eta, Some(10));
        assert_eq!(copy_monitor::compute_eta_secs(100, Some(100), 0.0), Some(0));
        assert_eq!(copy_monitor::compute_eta_secs(50, Some(100), 0.0), None);

        // 2. Real temp Downloads dir `.crdownload` growth & atomic completion detection
        let dir = unique_temp_dir("downloads");
        let mut monitor = copy_monitor::CopyMonitor::with_downloads_dir(dir.clone());
        let partial = dir.join("glint-installer.exe.crdownload");
        let final_file = dir.join("glint-installer.exe");

        {
            let mut f = fs::File::create(&partial).unwrap();
            f.write_all(&vec![0xaa; 256 * 1024]).unwrap();
        }
        assert!(monitor.poll_downloads_dir(1_000).is_empty());
        assert_eq!(monitor.active_transfers().len(), 1);

        // Grow partial file by +512 KiB over 500ms -> ~1 MiB/s
        {
            let mut f = fs::OpenOptions::new().append(true).open(&partial).unwrap();
            f.write_all(&vec![0xbb; 512 * 1024]).unwrap();
        }
        assert!(monitor.poll_downloads_dir(1_500).is_empty());
        let active = monitor.active_transfers()[0];
        assert!(active.bytes_per_sec > 900_000.0);
        assert_eq!(active.throughput_history_mbps.len(), 1);
        let pill = monitor.project_live_activity().expect("active pill");
        assert!(pill.title.contains("Downloading glint-installer.exe"));

        // Browser completes download by renaming `.crdownload` -> final `.exe`
        fs::rename(&partial, &final_file).unwrap();
        let done = monitor.poll_downloads_dir(2_000);
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].state, copy_monitor::TransferState::Completed);
        assert_eq!(done[0].target_path.as_deref(), Some(final_file.as_path()));
        let actions = done[0].completion_actions();
        assert_eq!(actions.len(), 3);
        let done_pill = monitor.project_live_activity().expect("completed pill");
        assert_eq!(done_pill.progress, Some(1.0));
        assert!(done_pill.title.contains("Downloaded glint-installer.exe"));

        // 3. Explorer OperationStatusWindow UIA parser
        let xfer = copy_monitor::parse_explorer_status_texts(
            0x1234,
            "64% complete",
            &[
                "Copying 12 items from D:\\Raw to E:\\Backup".into(),
                "Speed: 1.40 GB/s".into(),
                "About 18 seconds remaining".into(),
                "Name: demo_4k.mov".into(),
            ],
            Some(64.0),
            3_000,
        )
        .expect("should parse explorer copy");
        assert_eq!(xfer.source, copy_monitor::TransferSource::ExplorerCopy);
        assert_eq!(xfer.source_label.as_deref(), Some(r"D:\Raw"));
        assert_eq!(xfer.destination_label.as_deref(), Some(r"E:\Backup"));
        assert_eq!(xfer.eta_secs, Some(18));
        assert!(xfer.bytes_per_sec > 1_000_000_000.0);
        let xpill = xfer.to_live_activity();
        assert!(xpill.title.contains("Copying 64%"));
        assert!(xpill.title.contains("GB/s"));

        let _ = fs::remove_dir_all(&dir);
    }

    // ------------------------------------------------------------------------
    // #34 Smart Start Auditor: Live Registry Enumeration, Scoring & Watchdog
    // ------------------------------------------------------------------------

    #[test]
    fn startup_auditor_live_registry_scan_impact_scoring_and_watchdog() {
        // 1. Live Win32 Registry & Startup folder enumeration (read-only!)
        let live_entries = startup_audit::enumerate_startup_entries_live(false);
        for entry in &live_entries {
            assert!(!entry.name.is_empty());
            assert!(!entry.command.is_empty());
            assert!((5..=100).contains(&entry.impact.score));
        }

        // 2. StartupApproved 12-byte binary codec
        let enabled_bytes = startup_audit::encode_startup_approved_bytes(true, 1_750_000_000);
        let disabled_bytes = startup_audit::encode_startup_approved_bytes(false, 1_750_000_000);
        assert_eq!(
            startup_audit::decode_startup_approved_enabled(&enabled_bytes),
            Some(true)
        );
        assert_eq!(
            startup_audit::decode_startup_approved_enabled(&disabled_bytes),
            Some(false)
        );

        // 3. Impact scoring: Glint (Low) vs Adobe Creative Cloud (High)
        let glint_entry = startup_audit::StartupEntry::build(
            "Glint",
            r"C:\Users\me\AppData\Local\Glint\glint.exe",
            startup_audit::StartupSource::HkcuRun,
            startup_audit::StartupState::Enabled,
        );
        assert_eq!(glint_entry.impact.impact, startup_audit::BootImpact::Low);

        let adobe_entry = startup_audit::StartupEntry::build(
            "Adobe Creative Cloud",
            r"C:\Program Files\Adobe\Creative Cloud\ACC\Creative Cloud.exe",
            startup_audit::StartupSource::HklmRun64,
            startup_audit::StartupState::Enabled,
        );
        assert_eq!(adobe_entry.impact.impact, startup_audit::BootImpact::High);

        // 4. Watchdog snapshot diff & Allow/Block + Delayed60s policy persistence
        let mut auditor = startup_audit::StartupAuditor::new();
        assert!(auditor
            .ingest_snapshot(vec![glint_entry.clone()], 1_000)
            .is_empty());
        let alerts = auditor.ingest_snapshot(vec![glint_entry.clone(), adobe_entry.clone()], 2_000);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].entry.name, "Adobe Creative Cloud");
        assert!(auditor.latest_pending_alert_pill().is_some());

        // Block alert -> marks entry Disabled
        assert_eq!(
            auditor.resolve_alert(&alerts[0].id, false, false).unwrap(),
            startup_audit::WatchdogDecision::Blocked
        );
        assert!(auditor.latest_pending_alert_pill().is_none());

        // Toggle Delayed60s and persist policy round-trip
        let updated = auditor
            .set_entry_state(
                &adobe_entry.id,
                startup_audit::StartupState::Delayed60s,
                false,
            )
            .unwrap();
        assert_eq!(updated.state, startup_audit::StartupState::Delayed60s);

        let dir = unique_temp_dir("startup-policy");
        let policy_path = dir.join("smart-start.json");
        auditor.policy.save_to(&policy_path).unwrap();
        let loaded = startup_audit::SmartStartPolicyStore::load_from(&policy_path).unwrap();
        assert_eq!(loaded, auditor.policy);
        let _ = fs::remove_dir_all(&dir);

        // 5. Real RegNotifyChangeKeyValue watcher cleanly starts and stops without hanging
        if let Ok(watcher) = startup_audit::StartupRegistryWatcher::start_hkcu_run() {
            assert_eq!(watcher.change_count(), 0);
            watcher.stop();
        }
    }

    // ------------------------------------------------------------------------
    // #43 App Cleaner: Live Uninstall Scan, Strict Denylist & Leftover Byte Calc
    // ------------------------------------------------------------------------

    #[test]
    fn app_cleaner_strict_denylist_leftover_matcher_and_live_registry_scan() {
        // 1. Live Win32 Uninstall registry scan (read-only!)
        let live_apps = app_cleaner::enumerate_installed_apps_live(false);
        // Any Windows host has installed Win32 entries, and every entry must have a non-empty name.
        for app in &live_apps {
            assert!(!app.display_name.is_empty());
        }

        // 2. Strict protected-system-path denylist MUST reject every dangerous path!
        let must_block = [
            r"",
            r"relative\folder",
            r"C:\",
            r"C:\Windows",
            r"C:\Windows\System32",
            r"C:\Program Files\MyApp",
            r"C:\Users\alice",
            r"C:\Users\alice\AppData",
            r"C:\Users\alice\AppData\Roaming",
            r"C:\Users\alice\AppData\Local",
            r"C:\Users\alice\AppData\LocalLow",
            r"C:\Users\alice\AppData\Local\Temp",
            r"C:\Users\alice\AppData\Local\Microsoft",
            r"C:\Users\alice\AppData\Roaming\Microsoft\Credentials",
            r"C:\Users\alice\AppData\Roaming\Microsoft\Crypto",
            r"C:\Users\alice\AppData\Local\Microsoft\Vault",
            r"C:\Users\alice\AppData\Local\Packages",
            r"C:\Users\alice\AppData\Local\Glint",
            r"C:\Users\alice\AppData\Roaming\Glint\vault",
            r"C:\Users\alice\AppData\Local\Windows\Caches",
            r"C:\Users\alice\AppData\Local\MyApp\..\..\Windows",
            r"\\server\share\AppData\Local\MyApp",
            r"\\?\C:\Windows\System32",
        ];
        for raw in must_block {
            assert!(
                app_cleaner::is_protected_path(Path::new(raw)),
                "denylist FAILED to block protected path `{raw}`"
            );
        }

        // Legitimate third-party user-space leftover directory MUST be allowed!
        assert!(!app_cleaner::is_protected_path(Path::new(
            r"C:\Users\alice\AppData\Roaming\AcmeNotePad"
        )));
        assert!(!app_cleaner::is_protected_path(Path::new(
            r"C:\Users\alice\AppData\Local\AcmeNotePad-Cache"
        )));

        // 3. Leftover matcher + exact byte calculation + dry-run recycle defense-in-depth
        let sandbox = unique_temp_dir("appcleaner-sandbox");
        let fake_roaming = sandbox.join("FakeRoaming");
        let fake_local = sandbox.join("FakeLocal");
        fs::create_dir_all(fake_roaming.join("AcmeSynth")).unwrap();
        fs::create_dir_all(fake_roaming.join("Microsoft")).unwrap();
        fs::create_dir_all(fake_roaming.join("Glint")).unwrap();
        fs::create_dir_all(fake_local.join("AcmeSynth-Cache")).unwrap();
        fs::create_dir_all(fake_local.join("UnrelatedTool")).unwrap();

        fs::write(
            fake_roaming.join("AcmeSynth").join("presets.bin"),
            vec![1u8; 4096],
        )
        .unwrap();
        fs::write(
            fake_local.join("AcmeSynth-Cache").join("shader.dat"),
            vec![2u8; 8192],
        )
        .unwrap();
        fs::write(fake_roaming.join("Glint").join("suite-config.json"), b"{}").unwrap();

        let target_app = app_cleaner::InstalledApp {
            id: "RegistryHkcu:AcmeSynth".into(),
            display_name: "AcmeSynth 2.4 (x64)".into(),
            publisher: "Acme Audio Inc.".into(),
            version: "2.4.0".into(),
            source: app_cleaner::AppInstallSource::RegistryHkcu,
            install_location: None,
            uninstall_command: Some("uninstall.exe".into()),
            quiet_uninstall_command: None,
            estimated_size_bytes: 50_000_000,
            package_full_name: None,
        };

        let mut cleaner = app_cleaner::AppCleaner::new();
        let plan = cleaner.prepare_clean_plan_in_roots(
            &target_app,
            &[
                (
                    app_cleaner::LeftoverRootKind::RoamingAppData,
                    fake_roaming.clone(),
                ),
                (
                    app_cleaner::LeftoverRootKind::LocalAppData,
                    fake_local.clone(),
                ),
            ],
        );
        assert!(!plan.protected_app);
        assert_eq!(plan.leftovers.len(), 2);
        assert_eq!(plan.total_reclaimable_bytes, 4096 + 8192);
        assert!(plan
            .leftovers
            .iter()
            .all(|l| !l.path.ends_with("Glint") && !l.path.ends_with("Microsoft")));

        // Dry-run recycle returns exact bytes and refuses any injected protected path
        let mixed = vec![
            fake_roaming.join("AcmeSynth"),
            PathBuf::from(r"C:\Windows"),
            fake_roaming.join("Glint"),
        ];
        let report = app_cleaner::move_paths_to_recycle_bin(&mixed, false).unwrap();
        assert_eq!(report.recycled_paths.len(), 1);
        assert_eq!(report.blocked_paths.len(), 2);
        assert_eq!(report.bytes_reclaimed, 4096);
        assert!(!report.executed_win32);

        // Verify double-null UTF-16LE SHFileOperationW encoding
        let encoded = app_cleaner::encode_double_null_utf16(&[PathBuf::from(r"C:\Temp\a")]);
        assert!(encoded.ends_with(&[0, 0]));

        // Protected app (`Glint`) cannot be cleaned
        let glint_app = app_cleaner::InstalledApp {
            id: "RegistryHkcu:Glint".into(),
            display_name: "Glint".into(),
            publisher: "Glint".into(),
            version: "1.0.0".into(),
            source: app_cleaner::AppInstallSource::RegistryHkcu,
            install_location: None,
            uninstall_command: None,
            quiet_uninstall_command: None,
            estimated_size_bytes: 0,
            package_full_name: None,
        };
        let glint_plan = cleaner.prepare_clean_plan_in_roots(
            &glint_app,
            &[(app_cleaner::LeftoverRootKind::RoamingAppData, fake_roaming)],
        );
        assert!(glint_plan.protected_app);
        assert!(glint_plan.leftovers.is_empty());
        assert!(cleaner.recycle_selected_leftovers(false).is_err());

        let _ = fs::remove_dir_all(&sandbox);
    }

    // ------------------------------------------------------------------------
    // All 9 Viewport Resolutions Zero-Overlap & Zero-Clipping Verification
    // ------------------------------------------------------------------------

    #[test]
    fn all_six_continuity_layouts_preserve_zero_overlap_across_all_9_viewports() {
        for (label, w, h, dpi) in all_nine_viewports() {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);

            let pocket_r = pocket::PocketShelfLayout::compute(&m, 5, pocket::PocketDockEdge::Right);
            assert!(
                m.is_non_overlapping(pocket_r.card),
                "{label} Pocket right clipped"
            );
            assert_eq!(pocket_r.action_buttons.len(), 5);
            assert!(pocket_r.card.w <= pocket::POCKET_IDEAL_WIDTH_DIP + 0.01);

            let pocket_l = pocket::PocketShelfLayout::compute(&m, 3, pocket::PocketDockEdge::Left);
            assert!(
                m.is_non_overlapping(pocket_l.card),
                "{label} Pocket left clipped"
            );

            let ql = quick_look::QuickLookModalLayout::compute(&m, true);
            assert!(m.is_non_overlapping(ql.modal), "{label} QuickLook clipped");
            assert!(ql.nav_prev_btn.is_some() && ql.nav_next_btn.is_some());
            assert!(
                ql.content_viewport.h >= 48.0,
                "{label} QuickLook viewport collapsed"
            );

            let phone = phone_bridge_v2::PhoneBridgePanelLayout::compute(&m);
            assert!(
                m.is_non_overlapping(phone.card),
                "{label} PhoneBridge clipped"
            );

            let xfer = copy_monitor::TransferHudLayout::compute(&m);
            assert!(
                m.is_non_overlapping(xfer.card),
                "{label} TransferHud clipped"
            );
            assert_eq!(xfer.action_buttons.len(), 3);

            let startup = startup_audit::StartupAuditPanelLayout::compute(&m);
            assert!(
                m.is_non_overlapping(startup.panel),
                "{label} StartupAudit clipped"
            );

            let cleaner = app_cleaner::AppCleanerPanelLayout::compute(&m);
            assert!(
                m.is_non_overlapping(cleaner.sheet),
                "{label} AppCleaner clipped"
            );
        }
    }

    // ------------------------------------------------------------------------
    // ContinuityDomain FeatureRuntime Contract & Cross-Feature Orchestration
    // ------------------------------------------------------------------------

    #[test]
    fn continuity_domain_feature_runtime_and_cross_feature_wiring() {
        let mut domain = ContinuityDomain::new_simulated();
        assert_eq!(domain.domain_name(), "continuity");
        assert_eq!(domain.owned_features().len(), 6);
        assert_eq!(domain.health_report().len(), 6);

        let dir = unique_temp_dir("domain-wiring");
        let sample = dir.join("brief.md");
        fs::write(&sample, "# Hello\nBody text").unwrap();

        // Stage file into Pocket -> SendToPhone handoff updates PhoneBridge queue
        let r1 = domain.handle_action(&SuiteAction::StageFilesInPocket {
            paths: vec![sample.to_string_lossy().into_owned()],
        });
        assert!(r1.is_handled());
        let r2 = domain.handle_action(&SuiteAction::Custom {
            feature: FeatureId::F08GlintPocket,
            command: "send_to_phone".into(),
            payload: None,
        });
        assert!(r2.is_handled());
        assert_eq!(domain.phone_bridge.queued_file_offers().len(), 1);

        // Quick Look file action
        let r3 = domain.handle_action(&SuiteAction::QuickLookFile {
            path: sample.to_string_lossy().into_owned(),
        });
        assert!(r3.is_handled());
        assert!(domain.quick_look.is_open());

        // Phone Continuity Camera action
        let r4 = domain.handle_action(&SuiteAction::PhoneStartContinuityCamera);
        assert!(r4.is_handled());
        assert!(domain.phone_bridge.pending_camera().is_some());

        // Unrelated action returns Unhandled
        assert_eq!(
            domain.handle_action(&SuiteAction::ToggleMicMute),
            ActionOutcome::Unhandled
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
