//! Local actions for the shared Studio browser. Background work returns
//! data only. Shell, clipboard and startup changes require a local click.
mod inventory;
mod shelf;
mod transfers;

use super::Page;
use crate::{
    phone::{clipboard, Tap},
    quick,
    suite::FeatureId::{self, *},
    App,
};
use std::thread::{self, JoinHandle};

#[derive(Default)]
pub(crate) struct State {
    inventory: inventory::State,
    shelf: shelf::State,
    transfers: transfers::State,
    phone: PhoneSelection,
}

#[derive(Default)]
struct PhoneSelection {
    connection: Option<u32>,
    sequence: u32,
    incoming: Option<u32>,
}

fn spawn<T: Send + 'static>(
    name: &str,
    task: impl FnOnce() -> T + Send + 'static,
) -> Result<JoinHandle<T>, String> {
    thread::Builder::new()
        .name(name.into())
        .spawn(task)
        .map_err(|_| format!("Could not start {name}."))
}

fn finished<T>(job: &mut Option<JoinHandle<T>>) -> Option<Result<T, String>> {
    if !job.as_ref()?.is_finished() {
        return None;
    }
    Some(
        job.take()?
            .join()
            .map_err(|_| "Background operation failed.".to_owned()),
    )
}

fn open_settings(uri: &'static str, title: &str) -> Result<String, String> {
    if crate::shell::launch(uri) {
        Ok(format!("Opened {title}. Review changes in Windows."))
    } else {
        Err(format!("Could not open {title}."))
    }
}

pub(crate) fn page(app: &mut App, id: FeatureId, input: &str) -> Page {
    if app.s.demo || !app.suite.continuity.execute_win32 || !app.suite.config.is_enabled(id) {
        return Page::new("Live controls are unavailable.", "");
    }
    match id {
        F08GlintPocket => shelf::page(app),
        F12PhoneBridge => phone_page(app),
        F33TransferInterceptor => transfers::page(app),
        F34SmartStartAuditor | F43AppUninstaller => inventory::page(app, id, input),
        _ => Page::new("Unavailable", ""),
    }
}

pub(crate) fn run(app: &mut App, id: FeatureId, key: u32, _input: &str) -> Result<String, String> {
    if app.s.demo || !app.suite.continuity.execute_win32 || !app.suite.config.is_enabled(id) {
        return Err("Live controls are unavailable.".into());
    }
    match id {
        F08GlintPocket => shelf::run(app, key),
        F12PhoneBridge => phone_run(app, key),
        F33TransferInterceptor => transfers::run(app, key),
        F34SmartStartAuditor | F43AppUninstaller => inventory::run(app, id, key),
        _ => Err("Unavailable.".into()),
    }
}

pub(crate) fn tick(app: &mut App, now_ms: u64) {
    if app.s.demo || !app.suite.continuity.execute_win32 {
        return;
    }
    let active = app.s.suite_ui.detail.as_ref().map(|d| d.id);
    let enabled = app.suite.config.is_enabled(F12PhoneBridge);
    app.s.quick.phone.set_enabled(enabled);
    app.suite.continuity.phone_bridge.set_browser_status(
        app.s.quick.phone.widget_status(),
        app.s.quick.phone.connection().is_some(),
    );
    if !enabled {
        app.actions.continuity.phone = PhoneSelection::default();
    } else if active == Some(F12PhoneBridge) {
        app.actions.refresh = true;
    }
    inventory::tick(app, now_ms);
    shelf::tick(app);
    transfers::tick(app, now_ms);
}

fn phone_page(app: &mut App) -> Page {
    let phone = &app.s.quick.phone;
    let mut page = Page::new(
        format!(
            "{} · Trusted Wi-Fi only · No automatic clipboard access",
            phone.widget_status()
        ),
        "",
    );
    let selected = &mut app.actions.continuity.phone;
    *selected = PhoneSelection {
        connection: phone.connection(),
        ..Default::default()
    };
    if selected.connection.is_some() {
        if let Some((id, chars)) = phone.text_offer() {
            selected.incoming = Some(id);
            page.confirm(
                4,
                format!("Copy {chars} characters from phone"),
                "Replaces your PC clipboard. Approve only text you just offered.",
            );
            page.row(
                5,
                "Discard incoming text",
                "Keep your PC clipboard unchanged",
            );
        }
        if phone.text_enabled() {
            selected.sequence = clipboard::sequence();
            page.confirm(
                3,
                "Send current PC text once",
                "Up to 2 KiB. Check for passwords and login codes first.",
            );
            page.row(
                6,
                "Turn off clipboard sharing",
                "Discard pending offers and keep file sharing connected",
            );
        } else {
            page.confirm(
                2,
                "Allow text offers for this connection",
                "Choose each transfer separately. Access ends on disconnect.",
            );
        }
    }
    page.row(
        1,
        if phone.active() {
            "Open phone controls"
        } else {
            "Pair a phone"
        },
        if selected.connection.is_some() {
            "Choose files here or take a photo on your phone for Downloads."
        } else {
            "Scan the QR, match codes and allow. Return here to share text."
        },
    );
    if phone.active() {
        page.row(
            7,
            "Disconnect and revoke access",
            "End the session and stop pending transfers",
        );
    }
    if !phone.status_message().is_empty() {
        page.row(8, "Latest phone update", phone.status_message());
    }
    page
}

fn phone_run(app: &mut App, key: u32) -> Result<String, String> {
    if key == 1 {
        app.quick_page(quick::Page::Phone, app.v.layout.quick())
            .map_err(|e| e.to_string())?;
        return Ok("Approve the matching code in Phone controls.".into());
    }
    if key == 7 {
        app.control(quick::Command::Transfer(Tap::Stop), app.v.layout.quick())
            .map_err(|e| e.to_string())?;
        return Ok("Disconnected. Access revoked.".into());
    }
    let phone = &app.s.quick.phone;
    let selected = &app.actions.continuity.phone;
    if key == 8 {
        return Ok(phone.status_message().into());
    }
    if phone.connection().is_none() || selected.connection != phone.connection() {
        return Err("Phone connection changed. Review again.".into());
    }
    match key {
        2 => {
            phone.allow_text(true)?;
            Ok("Requested text sharing on this connection.".into())
        }
        3 => {
            phone.export_text(selected.sequence, &app.suite.vaults.clipboard.ignored_apps)?;
            Ok("Queued one text transfer. Check your phone.".into())
        }
        4 | 5 => {
            let id = selected.incoming.ok_or("No incoming offer.")?;
            if key == 5 {
                phone.dismiss_text(id)?;
                Ok("Discarded text offer.".into())
            } else {
                phone.import_text(id, app.v.hwnd)?;
                Ok("Copied phone text to the PC clipboard.".into())
            }
        }
        6 => {
            phone.allow_text(false)?;
            Ok("Requested clipboard revocation.".into())
        }
        _ => Err("Refresh Phone Bridge.".into()),
    }
}
