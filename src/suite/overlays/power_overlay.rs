//! Feature #21: Native Power, Sleep, Shutdown & Lock Overlay.
//!
//! Replaces the legacy Windows `Alt+F4` shutdown dialog with a centered Nightfall glass
//! 5-tile deck backed by real Win32 power APIs:
//! - `LockWorkStation` (`user32.dll`)
//! - `SetSuspendState` (`powrprof.dll`) for Sleep & Hibernate (with `IsPwrSuspendAllowed` /
//!   `IsPwrHibernateAllowed` capability probing)
//! - `InitiateSystemShutdownExW` with `SeShutdownPrivilege` token privilege enablement
//! - `Shift+Restart` UEFI BIOS firmware reboot (`shutdown.exe /r /fw /t 0`)
//! - Scheduled Sleep / Shutdown / Hibernate countdown timer (`30m`, `1h`, custom minutes)
//! - Keyboard shortcut mapper (`L`, `S`, `H`, `R`, `Shift+R`, `U`, `Esc`, arrow/Tab navigation)
//! - Responsive centered 5-tile Nightfall glass deck layout guaranteed non-overlapping across
//!   all 9 display/DPI profiles.

use crate::{
    paint::{b, Box2},
    suite::{bus::LiveActivityFrame, PowerAction},
    theme_studio::{ResponsiveMetrics, ThemeTokens},
};
use serde::{Deserialize, Serialize};
use std::{
    os::windows::process::CommandExt,
    process::Command,
    sync::{Arc, Mutex},
};
use windows::{
    core::{HSTRING, PCWSTR},
    Win32::{
        Foundation::{CloseHandle, GetLastError, ERROR_SUCCESS, HANDLE, LUID},
        Security::{
            AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES,
            SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES,
            TOKEN_QUERY,
        },
        System::{
            Power::{IsPwrHibernateAllowed, IsPwrSuspendAllowed, SetSuspendState},
            Shutdown::{
                InitiateSystemShutdownExW, LockWorkStation, SHTDN_REASON_FLAG_PLANNED,
                SHTDN_REASON_MAJOR_OTHER,
            },
            SystemInformation::GetSystemDirectoryW,
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    },
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Nightfall warm coral danger accent for the Shut Down tile.
pub const SHUTDOWN_CORAL: u32 = 0xffff_6b7a;
/// Nightfall Glacier accent for active/UEFI focus highlights.
pub const POWER_GLACIER: u32 = 0xffa7_ccff;
/// Nightfall warm amber accent for scheduled countdowns.
pub const SCHEDULE_AMBER: u32 = 0xffff_ba8e;

// ============================================================================
// Win32 Hardware Power Capabilities & Execution Backend
// ============================================================================

/// Read-only hardware power capability snapshot queried from `powrprof.dll`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerCapabilities {
    pub sleep_supported: bool,
    pub hibernate_supported: bool,
}

impl PowerCapabilities {
    /// Safely probes live Windows sleep & hibernate capabilities (read-only).
    pub fn probe() -> Self {
        Self {
            sleep_supported: unsafe { IsPwrSuspendAllowed() },
            hibernate_supported: unsafe { IsPwrHibernateAllowed() },
        }
    }
}

/// Abstract power execution backend so production invokes real Win32 APIs while
/// automated tests verify every transition safely without locking or shutting down the host PC.
pub trait PowerBackend: Send + Sync {
    fn lock_workstation(&self) -> Result<(), String>;
    fn sleep(&self) -> Result<(), String>;
    fn hibernate(&self) -> Result<(), String>;
    fn restart(&self) -> Result<(), String>;
    fn restart_uefi(&self) -> Result<(), String>;
    fn shutdown(&self) -> Result<(), String>;
    fn capabilities(&self) -> PowerCapabilities {
        PowerCapabilities::probe()
    }
}

struct OwnedToken(HANDLE);

impl Drop for OwnedToken {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

// Restore the previous token privileges even if the operation fails.
struct ShutdownPrivilege(OwnedToken, TOKEN_PRIVILEGES);
impl Drop for ShutdownPrivilege {
    fn drop(&mut self) {
        unsafe {
            let _ = AdjustTokenPrivileges(self.0 .0, false, Some(&self.1), 0, None, None);
        }
    }
}

fn enable_shutdown_privilege() -> Result<ShutdownPrivilege, String> {
    let mut raw_token = HANDLE::default();
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut raw_token,
        )
    }
    .map_err(|e| format!("OpenProcessToken failed: {e}"))?;
    let token = OwnedToken(raw_token);

    let mut luid = LUID::default();
    unsafe { LookupPrivilegeValueW(PCWSTR::null(), SE_SHUTDOWN_NAME, &mut luid) }
        .map_err(|e| format!("LookupPrivilegeValueW(SeShutdownPrivilege) failed: {e}"))?;

    let tp = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    let mut previous = TOKEN_PRIVILEGES::default();
    let mut length = 0;
    unsafe {
        AdjustTokenPrivileges(
            token.0,
            false,
            Some(&tp),
            size_of::<TOKEN_PRIVILEGES>() as u32,
            Some(&mut previous),
            Some(&mut length),
        )
    }
    .map_err(|e| format!("AdjustTokenPrivileges failed: {e}"))?;

    let last = unsafe { GetLastError() };
    if last != ERROR_SUCCESS {
        return Err(format!(
            "SeShutdownPrivilege was not assigned (Win32 error {})",
            last.0
        ));
    }
    Ok(ShutdownPrivilege(token, previous))
}

/// Production Win32 Power Execution Backend (`user32`, `powrprof`, `advapi32`, UEFI `shutdown.exe`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Win32PowerBackend;

impl PowerBackend for Win32PowerBackend {
    fn lock_workstation(&self) -> Result<(), String> {
        unsafe { LockWorkStation() }.map_err(|e| format!("LockWorkStation failed: {e}"))
    }

    fn sleep(&self) -> Result<(), String> {
        let _privilege = enable_shutdown_privilege()?;
        let ok = unsafe { SetSuspendState(false, false, false) };
        if ok {
            Ok(())
        } else {
            Err("SetSuspendState(sleep) returned false".into())
        }
    }

    fn hibernate(&self) -> Result<(), String> {
        if !unsafe { IsPwrHibernateAllowed() } {
            return Err("Hibernate is not enabled on this system".into());
        }
        let _privilege = enable_shutdown_privilege()?;
        let ok = unsafe { SetSuspendState(true, false, false) };
        if ok {
            Ok(())
        } else {
            Err("SetSuspendState(hibernate) returned false".into())
        }
    }

    fn restart(&self) -> Result<(), String> {
        let _privilege = enable_shutdown_privilege()?;
        let msg = HSTRING::from("Glint Power Overlay: Restarting system");
        unsafe {
            InitiateSystemShutdownExW(
                PCWSTR::null(),
                PCWSTR(msg.as_ptr()),
                0,
                false,
                true,
                SHTDN_REASON_MAJOR_OTHER | SHTDN_REASON_FLAG_PLANNED,
            )
        }
        .map_err(|e| format!("InitiateSystemShutdownExW(restart) failed: {e}"))
    }

    fn restart_uefi(&self) -> Result<(), String> {
        let mut path = [0u16; 32768];
        let len = unsafe { GetSystemDirectoryW(Some(&mut path)) } as usize;
        if len == 0 || len >= path.len() {
            return Err("Windows system directory unavailable".into());
        }
        let system = std::path::PathBuf::from(String::from_utf16_lossy(&path[..len]));
        let status = Command::new(system.join("shutdown.exe"))
            .args(["/r", "/fw", "/t", "0"])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map_err(|e| format!("failed to invoke UEFI reboot: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!(
                "shutdown /r /fw /t 0 exited with status {status} (requires elevation & UEFI firmware)"
            ))
        }
    }

    fn shutdown(&self) -> Result<(), String> {
        let _privilege = enable_shutdown_privilege()?;
        let msg = HSTRING::from("Glint Power Overlay: Shutting down system");
        unsafe {
            InitiateSystemShutdownExW(
                PCWSTR::null(),
                PCWSTR(msg.as_ptr()),
                0,
                false,
                false,
                SHTDN_REASON_MAJOR_OTHER | SHTDN_REASON_FLAG_PLANNED,
            )
        }
        .map_err(|e| format!("InitiateSystemShutdownExW(shutdown) failed: {e}"))
    }
}

/// Safe recording mock backend for unit tests — never executes real system power changes.
#[derive(Clone, Default)]
pub struct MockPowerBackend {
    pub executed: Arc<Mutex<Vec<PowerAction>>>,
    pub caps: PowerCapabilities,
}

impl Default for PowerCapabilities {
    fn default() -> Self {
        Self {
            sleep_supported: true,
            hibernate_supported: true,
        }
    }
}

impl MockPowerBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn recorded(&self) -> Vec<PowerAction> {
        self.executed.lock().map(|g| g.clone()).unwrap_or_default()
    }

    fn push(&self, action: PowerAction) -> Result<(), String> {
        if let Ok(mut guard) = self.executed.lock() {
            guard.push(action);
        }
        Ok(())
    }
}

impl PowerBackend for MockPowerBackend {
    fn lock_workstation(&self) -> Result<(), String> {
        self.push(PowerAction::Lock)
    }

    fn sleep(&self) -> Result<(), String> {
        self.push(PowerAction::Sleep)
    }

    fn hibernate(&self) -> Result<(), String> {
        if !self.caps.hibernate_supported {
            return Err("Hibernate disabled".into());
        }
        self.push(PowerAction::Hibernate)
    }

    fn restart(&self) -> Result<(), String> {
        self.push(PowerAction::Restart)
    }

    fn restart_uefi(&self) -> Result<(), String> {
        self.push(PowerAction::RestartUefi)
    }

    fn shutdown(&self) -> Result<(), String> {
        self.push(PowerAction::Shutdown)
    }

    fn capabilities(&self) -> PowerCapabilities {
        self.caps
    }
}

// ============================================================================
// Keyboard Shortcuts, Tiles & Scheduled Countdown Timer
// ============================================================================

/// The 5 sculptural tiles displayed on the centered Nightfall Power Deck.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerTileKind {
    Lock,
    Sleep,
    Hibernate,
    Restart,
    Shutdown,
}

impl PowerTileKind {
    pub const ALL: [Self; 5] = [
        Self::Lock,
        Self::Sleep,
        Self::Hibernate,
        Self::Restart,
        Self::Shutdown,
    ];

    pub const fn label(self, shift_held: bool) -> &'static str {
        match self {
            Self::Lock => "Lock",
            Self::Sleep => "Sleep",
            Self::Hibernate => "Hibernate",
            Self::Restart if shift_held => "UEFI BIOS",
            Self::Restart => "Restart",
            Self::Shutdown => "Shut Down",
        }
    }

    pub const fn shortcut_badge(self, shift_held: bool) -> &'static str {
        match self {
            Self::Lock => "L",
            Self::Sleep => "S",
            Self::Hibernate => "H",
            Self::Restart if shift_held => "⇧R",
            Self::Restart => "R",
            Self::Shutdown => "U",
        }
    }

    pub const fn to_action(self, shift_held: bool) -> PowerAction {
        match self {
            Self::Lock => PowerAction::Lock,
            Self::Sleep => PowerAction::Sleep,
            Self::Hibernate => PowerAction::Hibernate,
            Self::Restart if shift_held => PowerAction::RestartUefi,
            Self::Restart => PowerAction::Restart,
            Self::Shutdown => PowerAction::Shutdown,
        }
    }

    pub const fn accent_argb(self, shift_held: bool) -> u32 {
        match self {
            Self::Shutdown => SHUTDOWN_CORAL,
            Self::Restart if shift_held => SCHEDULE_AMBER,
            _ => POWER_GLACIER,
        }
    }
}

/// Keyboard command decoded from Win32 virtual keys inside the Power Overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerKeyCommand {
    Execute(PowerAction),
    MoveFocus(i8),
    ConfirmFocused,
    Dismiss,
}

/// Maps Win32 virtual-key codes (`L`, `S`, `H`, `R`, `Shift+R`, `U`, `Esc`, arrows, `Enter`, `Tab`).
pub fn map_power_shortcut_vk(vk: u16, shift_held: bool) -> Option<PowerKeyCommand> {
    match vk {
        0x1B => Some(PowerKeyCommand::Dismiss),        // VK_ESCAPE
        0x0D => Some(PowerKeyCommand::ConfirmFocused), // VK_RETURN
        0x25 => Some(PowerKeyCommand::MoveFocus(-1)),  // VK_LEFT
        0x27 => Some(PowerKeyCommand::MoveFocus(1)),   // VK_RIGHT
        0x09 => Some(PowerKeyCommand::MoveFocus(if shift_held { -1 } else { 1 })), // VK_TAB
        0x4C => Some(PowerKeyCommand::Execute(PowerAction::Lock)), // 'L'
        0x53 => Some(PowerKeyCommand::Execute(PowerAction::Sleep)), // 'S'
        0x48 => Some(PowerKeyCommand::Execute(PowerAction::Hibernate)), // 'H'
        0x52 => Some(PowerKeyCommand::Execute(if shift_held {
            PowerAction::RestartUefi
        } else {
            PowerAction::Restart
        })), // 'R' / Shift+'R'
        0x55 => Some(PowerKeyCommand::Execute(PowerAction::Shutdown)), // 'U'
        _ => None,
    }
}

/// Kind of scheduled delayed power transition (`30m`, `1h`, custom).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduledPowerKind {
    Sleep,
    Hibernate,
    Shutdown,
}

impl ScheduledPowerKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Sleep => "Sleep",
            Self::Hibernate => "Hibernate",
            Self::Shutdown => "Shut Down",
        }
    }

    pub const fn to_action(self) -> PowerAction {
        match self {
            Self::Sleep => PowerAction::Sleep,
            Self::Hibernate => PowerAction::Hibernate,
            Self::Shutdown => PowerAction::Shutdown,
        }
    }
}

/// Quick preset durations shown in the bottom schedule micro-pill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchedulePreset {
    Minutes30,
    Hour1,
    Hours2,
    CustomMinutes(u32),
}

impl SchedulePreset {
    pub const fn minutes(self) -> u32 {
        match self {
            Self::Minutes30 => 30,
            Self::Hour1 => 60,
            Self::Hours2 => 120,
            Self::CustomMinutes(m) => m,
        }
    }

    pub fn label(self) -> String {
        let mins = self.minutes();
        if mins >= 60 && mins.is_multiple_of(60) {
            format!("{}h", mins / 60)
        } else {
            format!("{mins}m")
        }
    }
}

/// Active scheduled countdown timer state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledPowerTimer {
    pub kind: ScheduledPowerKind,
    pub started_ms: u64,
    pub target_ms: u64,
    pub duration_secs: u64,
}

impl ScheduledPowerTimer {
    pub fn remaining_secs(&self, now_ms: u64) -> u64 {
        self.target_ms.saturating_sub(now_ms).div_ceil(1_000)
    }

    pub fn progress(&self, now_ms: u64) -> f32 {
        let total = self.target_ms.saturating_sub(self.started_ms).max(1);
        let elapsed = now_ms.saturating_sub(self.started_ms).min(total);
        (elapsed as f32 / total as f32).clamp(0.0, 1.0)
    }

    pub fn is_due(&self, now_ms: u64) -> bool {
        now_ms >= self.target_ms
    }

    pub fn format_badge(&self, now_ms: u64) -> String {
        let rem = self.remaining_secs(now_ms);
        let h = rem / 3600;
        let m = (rem % 3600) / 60;
        let s = rem % 60;
        if h > 0 {
            format!("{} in {h}h {:02}m", self.kind.label(), m)
        } else if m > 0 {
            format!("{} in {m}m {:02}s", self.kind.label(), s)
        } else {
            format!("{} in {s}s", self.kind.label())
        }
    }

    /// Projects this countdown cleanly into Feature #6's Dynamic Pill.
    pub fn to_live_activity(self, now_ms: u64) -> LiveActivityFrame {
        LiveActivityFrame {
            id: "power-schedule".into(),
            title: self.format_badge(now_ms),
            subtitle: Some("Cancel in Power Overlay".into()),
            progress: Some(self.progress(now_ms)),
            accent_argb: Some(SCHEDULE_AMBER),
            priority: 65,
            expires_in_secs: Some(self.remaining_secs(now_ms).min(u64::from(u32::MAX)) as u32),
        }
    }
}

/// Stateful controller for Feature #21 Native Power Overlay.
pub struct PowerOverlayController {
    enabled: bool,
    pending: Option<PowerAction>,
    visible: bool,
    focused_index: usize,
    shift_held: bool,
    scheduled: Option<ScheduledPowerTimer>,
    last_action: Option<PowerAction>,
    backend: Box<dyn PowerBackend>,
}

impl Default for PowerOverlayController {
    fn default() -> Self {
        #[cfg(test)]
        let backend: Box<dyn PowerBackend> = Box::new(MockPowerBackend::new());
        #[cfg(not(test))]
        let backend: Box<dyn PowerBackend> = Box::new(Win32PowerBackend);
        Self::with_backend(backend)
    }
}

impl PowerOverlayController {
    pub fn new() -> Self {
        Self::with_backend(Box::new(Win32PowerBackend))
    }

    pub fn with_backend(backend: Box<dyn PowerBackend>) -> Self {
        Self {
            enabled: true,
            pending: None,
            visible: false,
            focused_index: 0,
            shift_held: false,
            scheduled: None,
            last_action: None,
            backend,
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.dismiss();
            self.cancel_schedule();
        }
    }

    pub fn open(&mut self) {
        if !self.enabled {
            return;
        }
        self.pending = None;
        self.visible = true;
        self.focused_index = 0;
    }

    pub fn dismiss(&mut self) {
        self.pending = None;
        self.visible = false;
        self.shift_held = false;
    }

    pub fn set_shift_held(&mut self, shift: bool) {
        self.shift_held = shift;
    }

    pub fn is_shift_held(&self) -> bool {
        self.shift_held
    }

    pub fn focused_tile(&self) -> PowerTileKind {
        PowerTileKind::ALL[self.focused_index % PowerTileKind::ALL.len()]
    }

    pub fn capabilities(&self) -> PowerCapabilities {
        self.backend.capabilities()
    }

    pub fn scheduled_timer(&self) -> Option<ScheduledPowerTimer> {
        self.scheduled
    }

    pub fn last_action(&self) -> Option<PowerAction> {
        self.last_action
    }

    /// Schedules a delayed Sleep / Hibernate / Shutdown timer (clamped 1..=1440 minutes).
    pub fn schedule(
        &mut self,
        kind: ScheduledPowerKind,
        minutes: u32,
        now_ms: u64,
    ) -> Result<ScheduledPowerTimer, String> {
        if !self.enabled {
            return Err("Power overlay is disabled".into());
        }
        if minutes == 0 || minutes > 24 * 60 {
            return Err("scheduled duration must be between 1 and 1440 minutes".into());
        }
        let duration_secs = u64::from(minutes) * 60;
        let timer = ScheduledPowerTimer {
            kind,
            started_ms: now_ms,
            target_ms: now_ms.saturating_add(duration_secs * 1_000),
            duration_secs,
        };
        self.scheduled = Some(timer);
        Ok(timer)
    }

    pub fn cancel_schedule(&mut self) -> bool {
        self.scheduled.take().is_some()
    }

    /// Handles a keyboard input while the overlay is active.
    pub fn handle_key(
        &mut self,
        vk: u16,
        shift_held: bool,
        now_ms: u64,
    ) -> Result<Option<PowerAction>, String> {
        if !self.visible || !self.enabled {
            return Ok(None);
        }
        self.shift_held = shift_held;
        let Some(cmd) = map_power_shortcut_vk(vk, shift_held) else {
            return Ok(None);
        };
        match cmd {
            PowerKeyCommand::Dismiss => {
                self.dismiss();
                Ok(None)
            }
            PowerKeyCommand::MoveFocus(delta) => {
                self.pending = None;
                let len = PowerTileKind::ALL.len() as isize;
                let next = (self.focused_index as isize + isize::from(delta)).rem_euclid(len);
                self.focused_index = next as usize;
                Ok(None)
            }
            PowerKeyCommand::ConfirmFocused => {
                if let Some(action) = self.pending.take() {
                    self.execute(action, now_ms)?;
                    Ok(Some(action))
                } else {
                    self.pending = Some(self.focused_tile().to_action(shift_held));
                    Ok(None)
                }
            }
            PowerKeyCommand::Execute(action) => {
                self.pending = Some(action);
                Ok(None)
            }
        }
    }

    /// Executes a `PowerAction` via the configured `PowerBackend` (or arms the countdown timer).
    pub fn execute(&mut self, action: PowerAction, now_ms: u64) -> Result<(), String> {
        if !self.enabled {
            return Err("Power overlay is disabled".into());
        }
        match action {
            PowerAction::Lock => self.backend.lock_workstation()?,
            PowerAction::Sleep => self.backend.sleep()?,
            PowerAction::Hibernate => self.backend.hibernate()?,
            PowerAction::Restart => self.backend.restart()?,
            PowerAction::RestartUefi => self.backend.restart_uefi()?,
            PowerAction::Shutdown => self.backend.shutdown()?,
            PowerAction::ScheduleSleepMinutes(mins) => {
                self.schedule(ScheduledPowerKind::Sleep, mins, now_ms)?;
                self.last_action = Some(action);
                self.dismiss();
                return Ok(());
            }
        }
        self.last_action = Some(action);
        self.dismiss();
        Ok(())
    }

    /// Advances the scheduled countdown timer and executes the target power action when due.
    pub fn tick(&mut self, now_ms: u64) -> Result<Option<PowerAction>, String> {
        let Some(timer) = self.scheduled else {
            return Ok(None);
        };
        if !timer.is_due(now_ms) {
            return Ok(None);
        }
        self.scheduled = None;
        let action = timer.kind.to_action();
        self.execute(action, now_ms)?;
        Ok(Some(action))
    }
}

// ============================================================================
// Responsive Centered 5-Tile Nightfall Glass Deck Layout
// ============================================================================

/// Positioned geometry for a single power action tile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PowerTileRect {
    pub kind: PowerTileKind,
    pub rect: Box2,
    pub radius: f32,
    pub accent_argb: u32,
}

/// Complete responsive geometry for the centered 5-tile Nightfall Power Deck.
#[derive(Clone, Debug, PartialEq)]
pub struct PowerDeckLayout {
    pub backdrop_rect: Box2,
    pub deck_rect: Box2,
    pub tiles: [PowerTileRect; 5],
    pub schedule_pill: Box2,
    pub deck_radius: f32,
    pub two_row_reflow: bool,
}

impl PowerDeckLayout {
    /// Computes the centered 5-tile Nightfall Power Deck clamped safely for any viewport/DPI.
    ///
    /// Uses the canonical `560 × 168` tile deck + `36px` schedule micro-pill on landscape
    /// screens, automatically reflowing into a balanced `3 + 2` two-row deck on narrow portrait
    /// viewports so tiles never collide, clip, or overlap the dock band.
    pub fn compute(metrics: &ResponsiveMetrics, tokens: &ThemeTokens, shift_held: bool) -> Self {
        let two_row_reflow = metrics.usable_overlay_w < 460.0;
        let ideal_w = if two_row_reflow {
            metrics.usable_overlay_w.min(360.0)
        } else {
            560.0
        };
        let ideal_h = if two_row_reflow { 268.0 } else { 216.0 };

        let deck_rect = metrics.centered_overlay(ideal_w, ideal_h);
        let pad = 14.0_f32.min(deck_rect.w * 0.04).min(deck_rect.h * 0.08);
        let gap = 10.0_f32.min(deck_rect.w * 0.025);
        let sched_h = 32.0_f32.min((deck_rect.h - 2.0 * pad) * 0.22);
        let sched_gap = 10.0_f32.min((deck_rect.h - 2.0 * pad) * 0.06);

        let tiles_x = deck_rect.x + pad;
        let tiles_y = deck_rect.y + pad;
        let tiles_w = (deck_rect.w - 2.0 * pad).max(60.0);
        let tiles_h = (deck_rect.h - 2.0 * pad - sched_h - sched_gap).max(48.0);
        let tile_radius = tokens.scaled_radius(20.0);

        let mut rects = [Box2::default(); 5];
        if !two_row_reflow {
            let tile_w = ((tiles_w - 4.0 * gap) / 5.0).max(16.0);
            for (i, slot) in rects.iter_mut().enumerate() {
                let x = tiles_x + i as f32 * (tile_w + gap);
                *slot = b(x, tiles_y, tile_w, tiles_h);
            }
        } else {
            let row_h = ((tiles_h - gap) * 0.5).max(20.0);
            let top_tile_w = ((tiles_w - 2.0 * gap) / 3.0).max(16.0);
            for (i, slot) in rects.iter_mut().take(3).enumerate() {
                *slot = b(
                    tiles_x + i as f32 * (top_tile_w + gap),
                    tiles_y,
                    top_tile_w,
                    row_h,
                );
            }
            let bot_row_w = 2.0 * top_tile_w + gap;
            let bot_x = tiles_x + (tiles_w - bot_row_w) * 0.5;
            let bot_y = tiles_y + row_h + gap;
            for (j, slot) in rects.iter_mut().skip(3).enumerate() {
                *slot = b(
                    bot_x + j as f32 * (top_tile_w + gap),
                    bot_y,
                    top_tile_w,
                    row_h,
                );
            }
        }

        let tiles = std::array::from_fn(|i| {
            let kind = PowerTileKind::ALL[i];
            PowerTileRect {
                kind,
                rect: rects[i],
                radius: tile_radius,
                accent_argb: kind.accent_argb(shift_held),
            }
        });

        let sched_w = (tiles_w * 0.72).clamp(180.0_f32.min(tiles_w), tiles_w);
        let schedule_pill = b(
            deck_rect.x + (deck_rect.w - sched_w) * 0.5,
            deck_rect.y + deck_rect.h - pad - sched_h,
            sched_w,
            sched_h,
        );

        Self {
            backdrop_rect: b(0.0, 0.0, metrics.viewport_w, metrics.viewport_h),
            deck_rect,
            tiles,
            schedule_pill,
            deck_radius: tokens.scaled_radius(28.0),
            two_row_reflow,
        }
    }

    /// Hit-tests a DIP pointer coordinate against the 5 tiles.
    pub fn hit_test_tile(&self, x: f32, y: f32) -> Option<PowerTileKind> {
        self.tiles
            .iter()
            .find(|t| t.rect.round_hit(x, y, t.radius))
            .map(|t| t.kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme_studio::MaterialFamily;

    #[test]
    fn live_power_capabilities_probe_succeeds() {
        // Safe read-only Win32 powrprof probe.
        let caps = PowerCapabilities::probe();
        // Both fields are valid booleans (at least confirm probe completes without panic).
        let _ = (caps.sleep_supported, caps.hibernate_supported);
    }

    #[test]
    fn keyboard_shortcuts_and_shift_uefi_restart_execute_cleanly() {
        let mock = MockPowerBackend::new();
        let recorder = mock.clone();
        let mut ctrl = PowerOverlayController::with_backend(Box::new(mock));

        ctrl.open();
        assert!(ctrl.is_visible());
        assert_eq!(ctrl.focused_tile(), PowerTileKind::Lock);

        // Arrow navigation wraps cleanly across all 5 tiles.
        ctrl.handle_key(0x27, false, 1_000).unwrap();
        assert_eq!(ctrl.focused_tile(), PowerTileKind::Sleep);
        ctrl.handle_key(0x25, false, 1_000).unwrap();
        assert_eq!(ctrl.focused_tile(), PowerTileKind::Lock);

        // Shift+R stages a UEFI firmware reboot. Escape cancels, Enter confirms.
        assert_eq!(ctrl.handle_key(0x52, true, 1_500).unwrap(), None);
        ctrl.handle_key(0x1b, false, 1_600).unwrap();
        assert!(recorder.recorded().is_empty());
        ctrl.open();
        assert_eq!(ctrl.handle_key(0x52, true, 2_000).unwrap(), None);
        assert_eq!(
            ctrl.handle_key(0x0d, false, 2_000).unwrap(),
            Some(PowerAction::RestartUefi)
        );
        assert!(!ctrl.is_visible());

        // Plain R triggers normal restart; L/S/H/U map accurately; Esc dismisses.
        for (vk, expected) in [
            (0x4C, PowerAction::Lock),
            (0x53, PowerAction::Sleep),
            (0x48, PowerAction::Hibernate),
            (0x52, PowerAction::Restart),
            (0x55, PowerAction::Shutdown),
        ] {
            ctrl.open();
            assert_eq!(ctrl.handle_key(vk, false, 3_000).unwrap(), None);
            assert_eq!(ctrl.handle_key(0x0d, false, 3_001).unwrap(), Some(expected));
        }

        ctrl.open();
        assert_eq!(ctrl.handle_key(0x1B, false, 4_000).unwrap(), None);
        assert!(!ctrl.is_visible());

        assert_eq!(
            recorder.recorded(),
            vec![
                PowerAction::RestartUefi,
                PowerAction::Lock,
                PowerAction::Sleep,
                PowerAction::Hibernate,
                PowerAction::Restart,
                PowerAction::Shutdown,
            ]
        );
    }

    #[test]
    fn scheduled_sleep_and_shutdown_timer_counts_down_and_fires() {
        let mock = MockPowerBackend::new();
        let recorder = mock.clone();
        let mut ctrl = PowerOverlayController::with_backend(Box::new(mock));

        ctrl.execute(PowerAction::ScheduleSleepMinutes(30), 10_000)
            .unwrap();
        let timer = ctrl.scheduled_timer().expect("timer armed");
        assert_eq!(timer.remaining_secs(10_000), 1_800);
        assert!(timer.format_badge(10_000).contains("Sleep in 30m"));

        // Halfway through: not due yet, projects live activity progress ~0.5.
        assert_eq!(ctrl.tick(10_000 + 900_000).unwrap(), None);
        let frame = timer.to_live_activity(10_000 + 900_000);
        assert!((frame.progress.unwrap() - 0.5).abs() < 0.01);

        // Due at T+30m: executes Sleep and disarms.
        assert_eq!(
            ctrl.tick(10_000 + 1_800_000).unwrap(),
            Some(PowerAction::Sleep)
        );
        assert!(ctrl.scheduled_timer().is_none());
        assert_eq!(recorder.recorded(), vec![PowerAction::Sleep]);

        // Cancellation clears scheduled shutdown before firing.
        ctrl.schedule(ScheduledPowerKind::Shutdown, 60, 5_000)
            .unwrap();
        assert!(ctrl.cancel_schedule());
        assert_eq!(ctrl.tick(5_000 + 3_600_000).unwrap(), None);
    }

    #[test]
    fn power_deck_layout_has_zero_overlap_across_all_nine_resolutions() {
        let tokens = MaterialFamily::NightfallObsidian.default_tokens();
        let profiles = [
            ("1280x720@100%", 1280u32, 720u32, 96u32),
            ("1366x768@100%", 1366, 768, 96),
            ("1920x1080@100%", 1920, 1080, 96),
            ("1920x1080@125%", 1920, 1080, 120),
            ("2560x1440@150%", 2560, 1440, 144),
            ("3440x1440 Ultrawide", 3440, 1440, 96),
            ("3840x2160@200%", 3840, 2160, 192),
            ("1080x1920 Portrait", 1080, 1920, 96),
            ("1080x1920 Portrait@150%", 1080, 1920, 144),
        ];

        for (label, w, h, dpi) in profiles {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);
            let layout = PowerDeckLayout::compute(&m, &tokens, false);
            assert!(
                m.is_non_overlapping(layout.deck_rect),
                "{label}: deck overlapped dock or clipped: {:?}",
                layout.deck_rect
            );
            // Every tile must lie strictly inside deck_rect and be pairwise disjoint.
            for (i, a) in layout.tiles.iter().enumerate() {
                assert!(
                    a.rect.w > 16.0 && a.rect.h > 16.0,
                    "{label}: tile {i} collapsed"
                );
                assert!(
                    a.rect.x >= layout.deck_rect.x - 0.01
                        && a.rect.y >= layout.deck_rect.y - 0.01
                        && a.rect.x + a.rect.w <= layout.deck_rect.x + layout.deck_rect.w + 0.01
                        && a.rect.y + a.rect.h <= layout.deck_rect.y + layout.deck_rect.h + 0.01,
                    "{label}: tile {i} outside deck"
                );
                for (j, other) in layout.tiles.iter().enumerate().skip(i + 1) {
                    let disjoint = a.rect.x + a.rect.w <= other.rect.x + 0.01
                        || other.rect.x + other.rect.w <= a.rect.x + 0.01
                        || a.rect.y + a.rect.h <= other.rect.y + 0.01
                        || other.rect.y + other.rect.h <= a.rect.y + 0.01;
                    assert!(disjoint, "{label}: tile {i} overlapped tile {j}");
                }
                // Schedule pill must not overlap any tile.
                assert!(
                    a.rect.y + a.rect.h <= layout.schedule_pill.y + 0.01,
                    "{label}: tile {i} overlapped schedule pill"
                );
            }
            // Center of first tile hit-tests to Lock.
            let lock = layout.tiles[0].rect;
            assert_eq!(
                layout.hit_test_tile(lock.x + lock.w * 0.5, lock.y + lock.h * 0.5),
                Some(PowerTileKind::Lock)
            );
        }

        // Also stress ultra-narrow 380px viewport to verify 3+2 reflow stays disjoint.
        let narrow = ResponsiveMetrics::for_viewport(400, 800, 96);
        let reflow = PowerDeckLayout::compute(&narrow, &tokens, true);
        assert!(reflow.two_row_reflow);
        assert!(narrow.is_non_overlapping(reflow.deck_rect));
        assert_eq!(reflow.tiles[3].accent_argb, SCHEDULE_AMBER);
    }
}
