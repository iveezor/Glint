//! Explicitly enabled for one session. The shortcut thread only handles
//! switch chords. Enumeration, rendering and activation stay on the UI thread.
use super::{rails::Surface, App, F17FastAltTab};
use crate::{
    paint::{b, inset, Box2, BLUE, DIM, WHITE},
    shell::{self, Thumb},
    suite::{
        shell_dock::multi_monitor::RectPx, vaults::clipboard_vault::now_epoch_ms,
        window_mgr::alt_tab::ForegroundMruHook,
    },
    theme_studio::ResponsiveMetrics,
};
use ::windows::Win32::{
    Foundation::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use std::sync::atomic::{AtomicBool, Ordering};

const SWITCH: u32 = WM_APP + 0x33a;
const REVEAL: usize = 0x33a;
const RELEASE: usize = 4;
const CANCEL: usize = 5;
static ENABLED: AtomicBool = AtomicBool::new(false);
static CYCLING: AtomicBool = AtomicBool::new(false);

pub(crate) fn switch_key(host: HWND, data: &KBDLLHOOKSTRUCT, down: bool) -> bool {
    if !ENABLED.load(Ordering::Relaxed)
        || data.flags.contains(LLKHF_INJECTED)
        || shell::HIDDEN.load(Ordering::Relaxed)
    {
        return false;
    }
    let vk = VIRTUAL_KEY(data.vkCode as u16);
    let send = |code| unsafe { PostMessageW(Some(host), SWITCH, WPARAM(code), LPARAM(0)).is_ok() };
    if !down
        && matches!(vk, VK_MENU | VK_LMENU | VK_RMENU)
        && CYCLING.swap(false, Ordering::Relaxed)
    {
        send(RELEASE);
        return false;
    }
    if down && vk == VK_ESCAPE && CYCLING.swap(false, Ordering::Relaxed) {
        return send(CANCEL);
    }
    if !matches!(vk, VK_TAB | VK_OEM_3) {
        return false;
    }
    if !down {
        return CYCLING.load(Ordering::Relaxed);
    }
    let held = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.0 as i32) < 0 };
    if !data.flags.contains(LLKHF_ALTDOWN) || [VK_CONTROL, VK_LWIN, VK_RWIN].into_iter().any(held) {
        return false;
    }
    let code = usize::from(vk == VK_OEM_3) * 2 + usize::from(held(VK_SHIFT));
    if send(code) {
        CYCLING.store(true, Ordering::Relaxed);
        true
    } else {
        false
    }
}

#[derive(Default)]
pub(super) struct Switcher {
    requested: bool,
    thumbs: Vec<Thumb>,
    strip: Option<(RectPx, Surface)>,
}
impl Switcher {
    pub(super) fn enabled(&self) -> bool {
        self.requested
    }
}
pub(super) fn toggle(app: &mut App) -> Result<String, String> {
    if app.router.is_none() {
        return Err("Glint’s shortcut listener is unavailable".into());
    }
    let enable = !app.actions.windows.switcher.requested;
    app.actions.windows.switcher.requested = enable;
    sync(app);
    Ok(if enable {
        "Glint switcher enabled for this session"
    } else {
        "Windows switcher restored"
    }
    .into())
}

pub(super) fn sync(app: &mut App) {
    let ui = &mut app.actions.windows.switcher;
    if !app.suite.config.is_enabled(F17FastAltTab) {
        ui.requested = false
    }
    let active = ui.requested && !app.hidden && !app.suite.gaming_yield.should_yield_gpu();
    ENABLED.store(active, Ordering::Relaxed);
    if !active
        && (ui.strip.is_some()
            || CYCLING.load(Ordering::Relaxed)
            || app.suite.window_mgr.alt_tab.is_session_active())
    {
        CYCLING.store(false, Ordering::Relaxed);
        finish(app, false);
    }
}

fn finish(app: &mut App, commit: bool) {
    app.v.cancel(REVEAL);
    let ui = &mut app.actions.windows.switcher;
    ui.thumbs.clear();
    ui.strip = None;
    let alt = &mut app.suite.window_mgr.alt_tab;
    let valid = alt
        .session()
        .and_then(|s| s.items.get(s.selected_index))
        .is_some_and(|w| {
            let mut pid = 0;
            unsafe {
                GetWindowThreadProcessId(HWND(w.hwnd as _), Some(&mut pid));
            }
            pid != 0 && pid == w.pid
        });
    if commit && valid {
        alt.commit(now_epoch_ms(), true);
    } else {
        alt.cancel();
    }
}

pub(super) fn event(app: &mut App, msg: &MSG) -> ::windows::core::Result<bool> {
    let reveal = msg.message == WM_TIMER && msg.wParam.0 == REVEAL;
    if msg.message != SWITCH && !reveal {
        return Ok(false);
    }
    let now = now_epoch_ms();
    if !ENABLED.load(Ordering::Relaxed)
        || app.hidden
        || !app.suite.config.is_enabled(F17FastAltTab)
        || app.suite.gaming_yield.should_yield_gpu()
    {
        finish(app, false);
        return Ok(true);
    }
    if reveal {
        app.v.cancel(REVEAL);
        if !ForegroundMruHook::is_alt_held() {
            // Modifier may have been released on another desktop. A queued
            // release or cancel owns the decision if the hook saw it.
            if CYCLING.swap(false, Ordering::Relaxed) {
                finish(app, false)
            }
            return Ok(true);
        }
    } else {
        let action = msg.wParam.0;
        if action >= RELEASE {
            finish(app, action == RELEASE);
            return Ok(true);
        }
        let alt = &mut app.suite.window_mgr.alt_tab;
        if !alt.is_session_active() {
            alt.refresh_from_system();
        }
        let step = alt.cycle(action & 2 != 0, action & 1 != 0, None, now);
        if !step.active {
            finish(app, false);
            return Ok(true);
        }
        if !step.overlay_visible {
            app.v.timer(REVEAL, alt.reveal_delay_ms as u32);
            return Ok(true);
        }
    }
    if app.suite.window_mgr.alt_tab.is_session_active() {
        // DWM maintains thumbnails. An unchanged selection only needs the
        // modifier watchdog, not a new set of live handles on each timer.
        if !reveal || app.actions.windows.switcher.strip.is_none() {
            draw(app, now)?;
        }
        app.v.timer(REVEAL, 250);
    }
    Ok(true)
}

fn draw(app: &mut App, now: u64) -> ::windows::core::Result<()> {
    let screen = app.v.screen;
    let monitors = &app.s.quick.monitors;
    let fg = unsafe { GetForegroundWindow() };
    let monitor = crate::suite::shell_dock::multi_monitor::monitor_handle_for_window(fg);
    let (bounds, dpi) = monitors
        .iter()
        .find(|m| {
            crate::suite::shell_dock::multi_monitor::monitor_handle_at_point(
                m.bounds.left,
                m.bounds.top,
            ) == monitor
        })
        .map_or((screen.bounds, screen.dpi), |m| (m.bounds, m.dpi));
    let metrics = ResponsiveMetrics::for_viewport(
        (bounds.right - bounds.left) as u32,
        (bounds.bottom - bounds.top) as u32,
        dpi,
    );
    let scale = metrics.dpi_scale;
    let alt = &mut app.suite.window_mgr.alt_tab;
    let Some(layout) = alt.compute_layout(&metrics, now) else {
        return Ok(());
    };
    let Some(session) = alt.session() else {
        return Ok(());
    };
    let strip = layout.strip_rect;
    let rect = RectPx::new(
        bounds.left + (strip.x * scale).round() as i32,
        bounds.top + (strip.y * scale).round() as i32,
        bounds.left + ((strip.x + strip.w) * scale).round() as i32,
        bounds.top + ((strip.y + strip.h) * scale).round() as i32,
    );
    let ui = &mut app.actions.windows.switcher;
    ui.thumbs.clear();
    if ui.strip.as_ref().is_none_or(|(r, _)| *r != rect) {
        ui.strip = Some((
            rect,
            Surface::new(
                &app.v.scene,
                app.v.hwnd,
                rect,
                scale,
                layout.corner_radius_dip,
                false,
            )?,
        ));
    }
    let Some((_, surface)) = &ui.strip else {
        return Ok(());
    };
    let local = |r: Box2| b(r.x - strip.x, r.y - strip.y, r.w, r.h);
    app.v.scene.paint(&surface.layer, |c| {
        for card in &layout.cards {
            let frame = local(card.card_rect);
            c.fill(
                frame,
                12.,
                if card.selected {
                    0x60478aca
                } else {
                    0x46132436
                },
            );
            c.border(
                inset(frame, 0.8),
                11.,
                if card.selected { BLUE } else { 0x36ddeeff },
                1.5,
            );
            let icon = local(card.icon_badge);
            if let Some(win) = app
                .s
                .wins
                .iter()
                .position(|w| w.hwnd.0 as isize == card.hwnd)
            {
                if let Some(g) = app.s.groups.iter().find(|g| g.wins.contains(&win)) {
                    crate::ui::icon(c, g.item(&app.s), icon);
                }
            }
            c.text(&card.title, local(card.title_rect), 12, WHITE);
            let well = local(card.thumb_well);
            c.fill(well, 7., 0xcc0d1725);
            c.mid(&session.items[card.item_index].exe, well, 12, DIM);
        }
        c.mid(
            &format!(
                "{} / {}   ·   Release Alt to switch   ·   Esc to cancel",
                session.selected_index + 1,
                session.items.len()
            ),
            local(layout.action_bar_rect),
            12,
            DIM,
        );
    })?;
    surface.show()?;
    for card in layout.cards {
        let well = local(card.thumb_well);
        if let Ok(mut thumb) = Thumb::new(surface.hwnd(), HWND(card.hwnd as _)) {
            if thumb.place(well, well, scale, 255).is_ok() {
                ui.thumbs.push(thumb)
            }
        }
    }
    Ok(())
}
