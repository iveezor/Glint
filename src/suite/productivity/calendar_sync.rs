//! Feature #23: Calendar Sync 2.0 — Google Calendar, Outlook/ICS & Next-Meeting HUD.
//!
//! Production-grade native Rust + Win32 implementation:
//! - Complete RFC 5545 `.ics` / iCalendar parser with multi-line unfolding, `VTIMEZONE` offset
//!   resolution, IANA/Windows `TZID` table, `DURATION` fallback, text unescaping, and nested
//!   `VALARM` isolation.
//! - Smart Meeting Join URL extractor detecting Google Meet, Zoom, Microsoft Teams, Discord,
//!   and Webex links from `URL`, `CONFERENCE`, `LOCATION`, and `DESCRIPTION`.
//! - Local OAuth2 loopback (`127.0.0.1` ephemeral port) PKCE (`S256`) flow builder & callback
//!   server + secure token storage strictly in Windows Credential Manager (`CredWriteW` /
//!   `CredReadW` / `CredDeleteW` — never plaintext on disk).
//! - Multi-calendar color-coded event cache persisted atomically for `<5ms` offline reads.
//! - Pre-Meeting Dynamic Pill Projector emitting a `LiveActivityFrame` (`"Standup in 4m · Join"`)
//!   starting 5 minutes before any meeting.

use crate::{
    paint::{b, Box2},
    shell,
    suite::bus::LiveActivityFrame,
    theme_studio::{ResponsiveMetrics, ViewportClass},
};
use data_encoding::BASE64URL_NOPAD;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    ffi::c_void,
    fmt, fs,
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    ptr,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::{
    core::{w, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Networking::WinHttp::{
            WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
            WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
            WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
            WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_DISABLE_COOKIES, WINHTTP_FLAG_REFRESH,
            WINHTTP_FLAG_SECURE, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2,
            WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_OPTION_DISABLE_FEATURE,
            WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
        },
        Security::{
            Credentials::{
                CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_FLAGS,
                CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
            },
            Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE},
        },
    },
};

/// Default pre-meeting countdown window (5 minutes = 300 seconds) for the Center Dynamic Pill.
pub const DEFAULT_PRE_MEETING_WINDOW_SECS: i64 = 300;
/// Grace window after meeting start (2 minutes) where `[Join]` remains available on the pill.
pub const MEETING_JOIN_GRACE_SECS: i64 = 120;
/// Default Work / Personal / Deadlines Nightfall calendar dot colors (`0xAARRGGBB`).
pub const COLOR_WORK_ICE_BLUE: u32 = 0xff7c_c6ff;
pub const COLOR_PERSONAL_VIOLET: u32 = 0xffc0_84fc;
pub const COLOR_DEADLINES_MINT: u32 = 0xff6e_e7b7;
pub const COLOR_AMBER_FOCUS: u32 = 0xffff_ba8e;

const CALENDAR_CACHE_FILENAME: &str = "calendar-sync-cache.json";
const MAX_ICS_BYTES: usize = 8 * 1024 * 1024;
const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const CRED_TARGET_PREFIX: &str = "Glint/";

// ============================================================================
// Errors
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CalendarError {
    InvalidInput(String),
    InvalidIcs(String),
    CredentialError(String),
    OAuthError(String),
    NetworkError(String),
    Io(String),
}

impl fmt::Display for CalendarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(s) => write!(f, "invalid calendar input: {s}"),
            Self::InvalidIcs(s) => write!(f, "invalid iCalendar data: {s}"),
            Self::CredentialError(s) => write!(f, "Windows Credential Manager error: {s}"),
            Self::OAuthError(s) => write!(f, "OAuth2 loopback error: {s}"),
            Self::NetworkError(s) => write!(f, "calendar network error: {s}"),
            Self::Io(s) => write!(f, "calendar I/O error: {s}"),
        }
    }
}

impl std::error::Error for CalendarError {}

// ============================================================================
// Windows Credential Manager Vault (CredWriteW / CredReadW / CredDeleteW)
// ============================================================================

/// RAII guard for a `CREDENTIALW` pointer allocated by `CredReadW`.
struct CredBufferGuard(*mut CREDENTIALW);

impl Drop for CredBufferGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CredFree(self.0.cast());
            }
            self.0 = ptr::null_mut();
        }
    }
}

/// Zero-plaintext secret vault backed directly by Win32 Credential Manager (`advapi32.dll`).
///
/// All target names are strictly namespaced under `Glint/` so Glint never touches unrelated
/// Windows credentials. Reused by Calendar Sync (#23) and Smart Home (#46).
pub struct CredentialVault;

impl CredentialVault {
    /// Builds a validated canonical Credential Manager target name under `Glint/`.
    pub fn scoped_target(namespace: &str, key: &str) -> Result<String, CalendarError> {
        let ns = namespace.trim();
        let k = key.trim();
        if ns.is_empty()
            || k.is_empty()
            || ns.chars().any(|c| c.is_control() || c == '\\')
            || k.chars().any(|c| c.is_control() || c == '\\')
        {
            return Err(CalendarError::InvalidInput(
                "invalid credential target namespace or key".into(),
            ));
        }
        Ok(format!("{CRED_TARGET_PREFIX}{ns}/{k}"))
    }

    /// Writes a secret byte slice into Windows Credential Manager (`CredWriteW`).
    pub fn write_secret(target: &str, username: &str, secret: &[u8]) -> Result<(), CalendarError> {
        if !target.starts_with(CRED_TARGET_PREFIX) {
            return Err(CalendarError::CredentialError(
                "credential target must start with Glint/".into(),
            ));
        }
        if secret.len() > 512 * 1024 {
            return Err(CalendarError::CredentialError(
                "credential payload exceeds maximum size".into(),
            ));
        }
        let mut target_w: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
        let mut user_w: Vec<u16> = username.encode_utf16().chain(std::iter::once(0)).collect();
        let mut comment_w: Vec<u16> = "Glint 1.0 Secure Credential"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut blob = secret.to_vec();

        let cred = CREDENTIALW {
            Flags: CRED_FLAGS(0),
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target_w.as_mut_ptr()),
            Comment: PWSTR(comment_w.as_mut_ptr()),
            LastWritten: Default::default(),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: if blob.is_empty() {
                ptr::null_mut()
            } else {
                blob.as_mut_ptr()
            },
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: ptr::null_mut(),
            TargetAlias: PWSTR::null(),
            UserName: PWSTR(user_w.as_mut_ptr()),
        };

        let res = unsafe { CredWriteW(&cred, 0) };
        zeroize_bytes(&mut blob);
        res.map_err(|e| CalendarError::CredentialError(format!("CredWriteW failed: {e}")))
    }

    /// Reads a secret byte slice from Windows Credential Manager (`CredReadW`), freeing the OS
    /// allocation deterministically via RAII `CredBufferGuard`.
    pub fn read_secret(target: &str) -> Result<Option<Vec<u8>>, CalendarError> {
        if !target.starts_with(CRED_TARGET_PREFIX) {
            return Err(CalendarError::CredentialError(
                "credential target must start with Glint/".into(),
            ));
        }
        let wide = HSTRING::from(target);
        let mut raw_ptr: *mut CREDENTIALW = ptr::null_mut();
        match unsafe { CredReadW(&wide, CRED_TYPE_GENERIC, None, &mut raw_ptr) } {
            Ok(()) => {
                let guard = CredBufferGuard(raw_ptr);
                if guard.0.is_null() {
                    return Ok(None);
                }
                let cred = unsafe { &*guard.0 };
                let len = cred.CredentialBlobSize as usize;
                if len == 0 || cred.CredentialBlob.is_null() {
                    return Ok(Some(Vec::new()));
                }
                let bytes = unsafe { std::slice::from_raw_parts(cred.CredentialBlob, len) };
                Ok(Some(bytes.to_vec()))
            }
            Err(err) => {
                // ERROR_NOT_FOUND = 1168 (0x80070490)
                if err.code().0 as u32 == 0x8007_0490 {
                    Ok(None)
                } else {
                    Err(CalendarError::CredentialError(format!(
                        "CredReadW failed: {err}"
                    )))
                }
            }
        }
    }

    /// Deletes a secret from Windows Credential Manager (`CredDeleteW`). Succeeds cleanly if absent.
    pub fn delete_secret(target: &str) -> Result<bool, CalendarError> {
        if !target.starts_with(CRED_TARGET_PREFIX) {
            return Err(CalendarError::CredentialError(
                "credential target must start with Glint/".into(),
            ));
        }
        let wide = HSTRING::from(target);
        match unsafe { CredDeleteW(&wide, CRED_TYPE_GENERIC, None) } {
            Ok(()) => Ok(true),
            Err(err) if err.code().0 as u32 == 0x8007_0490 => Ok(false),
            Err(err) => Err(CalendarError::CredentialError(format!(
                "CredDeleteW failed: {err}"
            ))),
        }
    }
}

fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe { ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

// ============================================================================
// Pure-Rust Civil DateTime <-> Unix Epoch Seconds (Howard Hinnant algorithm)
// ============================================================================

/// Civil date-time in Gregorian calendar (UTC unless offset applied).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CivilDateTime {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl CivilDateTime {
    pub const fn new(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Self {
        Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
        }
    }

    pub fn is_valid(&self) -> bool {
        if !(1..=12).contains(&self.month) || self.hour > 23 || self.minute > 59 || self.second > 60
        {
            return false;
        }
        let dim = days_in_month(self.year, self.month);
        (1..=dim).contains(&self.day)
    }

    pub fn to_epoch_seconds(self) -> Option<i64> {
        if !self.is_valid() {
            return None;
        }
        let days = days_from_civil(self.year, self.month, self.day);
        let secs = i64::from(self.hour) * 3600
            + i64::from(self.minute) * 60
            + i64::from(self.second.min(59));
        days.checked_mul(86_400)?.checked_add(secs)
    }

    pub fn from_epoch_seconds(epoch_s: i64) -> Self {
        let days = epoch_s.div_euclid(86_400);
        let rem = epoch_s.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        let hour = (rem / 3600) as u8;
        let minute = ((rem % 3600) / 60) as u8;
        let second = (rem % 60) as u8;
        Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
        }
    }
}

pub fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Converts Gregorian `(year, month, day)` to days since `1970-01-01`.
pub fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400; // [0, 399]
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

/// Converts days since `1970-01-01` back to Gregorian `(year, month, day)`.
pub fn civil_from_days(days_since_epoch: i64) -> (i32, u8, u8) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = mp + if mp < 10 { 3 } else { -9 }; // [1, 12]
    let year = y + if m <= 2 { 1 } else { 0 };
    (year as i32, m as u8, d as u8)
}

/// Day of week (`0 = Sunday .. 6 = Saturday`) from Unix epoch day count.
pub fn weekday_from_days(days_since_epoch: i64) -> u8 {
    // 1970-01-01 was Thursday (4).
    (days_since_epoch + 4).rem_euclid(7) as u8
}

pub fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

// ============================================================================
// Smart Meeting Join URL Extractor
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingProvider {
    GoogleMeet,
    Zoom,
    MicrosoftTeams,
    Discord,
    Webex,
    Other,
}

impl MeetingProvider {
    pub const fn label(self) -> &'static str {
        match self {
            Self::GoogleMeet => "Google Meet",
            Self::Zoom => "Zoom",
            Self::MicrosoftTeams => "Microsoft Teams",
            Self::Discord => "Discord",
            Self::Webex => "Webex",
            Self::Other => "Meeting Link",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeetingLink {
    pub provider: MeetingProvider,
    pub url: String,
}

/// Verifies a join URL uses a safe browser/conferencing protocol before launching via ShellExecute.
pub fn is_safe_meeting_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 || trimmed.chars().any(char::is_control) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("zoommtg://")
        || lower.starts_with("msteams://")
}

/// Scans `URL`, `CONFERENCE`, `LOCATION`, and `DESCRIPTION` in priority order to extract a joinable
/// Google Meet, Zoom, Microsoft Teams, Discord, or Webex meeting URL.
pub fn extract_meeting_link(
    url_field: Option<&str>,
    conference_field: Option<&str>,
    location: Option<&str>,
    description: Option<&str>,
) -> Option<MeetingLink> {
    let mut fallback_other: Option<MeetingLink> = None;

    for (idx, source) in [conference_field, url_field, location, description]
        .into_iter()
        .enumerate()
    {
        let Some(text) = source else { continue };
        for candidate in extract_urls_from_text(text) {
            if !is_safe_meeting_url(&candidate) {
                continue;
            }
            if let Some(provider) = classify_meeting_url(&candidate) {
                return Some(MeetingLink {
                    provider,
                    url: candidate,
                });
            }
            // Explicit CONFERENCE or URL property fallback when not matching a major vendor.
            if idx <= 1 && fallback_other.is_none() && candidate.starts_with("https://") {
                fallback_other = Some(MeetingLink {
                    provider: MeetingProvider::Other,
                    url: candidate,
                });
            }
        }
    }
    fallback_other
}

fn classify_meeting_url(url: &str) -> Option<MeetingProvider> {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("zoommtg://") {
        return Some(MeetingProvider::Zoom);
    }
    if lower.starts_with("msteams://") {
        return Some(MeetingProvider::MicrosoftTeams);
    }
    let after_scheme = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))?;
    let host = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    let path = after_scheme
        .find('/')
        .map(|i| &after_scheme[i..])
        .unwrap_or("/");

    if host == "meet.google.com" && path.len() > 1 {
        return Some(MeetingProvider::GoogleMeet);
    }
    if (host == "zoom.us" || host.ends_with(".zoom.us"))
        && (path.starts_with("/j/")
            || path.starts_with("/wc/")
            || path.starts_with("/my/")
            || path.starts_with("/s/"))
    {
        return Some(MeetingProvider::Zoom);
    }
    if (host == "teams.microsoft.com"
        && (path.starts_with("/l/meetup-join") || path.starts_with("/meet/")))
        || (host == "teams.live.com" && path.starts_with("/meet/"))
    {
        return Some(MeetingProvider::MicrosoftTeams);
    }
    if (host == "discord.gg" && path.len() > 1)
        || ((host == "discord.com" || host == "ptb.discord.com" || host == "canary.discord.com")
            && (path.starts_with("/channels/")
                || path.starts_with("/events/")
                || path.starts_with("/invite/")))
    {
        return Some(MeetingProvider::Discord);
    }
    if (host == "webex.com" || host.ends_with(".webex.com"))
        && (path.contains("/meet/") || path.contains("j.php") || path.contains("/join/"))
    {
        return Some(MeetingProvider::Webex);
    }
    None
}

fn extract_urls_from_text(text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let prefixes = ["https://", "http://", "zoommtg://", "msteams://"];
    let bytes = text.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let matched = prefixes.iter().find(|p| {
            text.get(i..i + p.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(p))
        });
        if matched.is_some() {
            let start = i;
            let mut end = i;
            for (rel, ch) in text[start..].char_indices() {
                if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'' | '{' | '}' | '|') {
                    break;
                }
                end = start + rel + ch.len_utf8();
            }
            let raw = &text[start..end];
            let cleaned = trim_url_trailing_punct(raw);
            if !cleaned.is_empty() {
                urls.push(cleaned.to_owned());
            }
            i = end.max(start + 1);
        } else {
            let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
            i += ch_len;
        }
    }
    urls
}

fn trim_url_trailing_punct(mut s: &str) -> &str {
    while let Some(last) = s.chars().last() {
        let strip = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '>' | ']' | '"' | '\'' => true,
            ')' => {
                // Keep balanced parentheses inside URLs, strip unmatched closing ')'.
                let opens = s.chars().filter(|&c| c == '(').count();
                let closes = s.chars().filter(|&c| c == ')').count();
                closes > opens
            }
            _ => false,
        };
        if strip {
            s = &s[..s.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    s
}

// ============================================================================
// Complete RFC 5545 .ics / iCalendar Parser
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventStatus {
    #[default]
    Confirmed,
    Tentative,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEvent {
    pub uid: String,
    pub calendar_id: String,
    pub summary: String,
    pub start_epoch_s: i64,
    pub end_epoch_s: i64,
    pub all_day: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_link: Option<MeetingLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organizer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rrule: Option<String>,
    pub color_argb: u32,
    pub status: EventStatus,
}

/// Unfolds RFC 5545 §3.1 folded lines (CRLF/LF followed by a single space or tab).
pub fn unfold_ics_lines(raw: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let normalized = raw.replace("\r\n", "\n");
    for piece in normalized.split('\n') {
        let piece = piece.trim_end_matches('\r');
        if let Some(cont) = piece.strip_prefix(' ').or_else(|| piece.strip_prefix('\t')) {
            if let Some(prev) = lines.last_mut() {
                prev.push_str(cont);
                continue;
            }
        }
        if !piece.is_empty() {
            lines.push(piece.to_owned());
        }
    }
    lines
}

#[derive(Clone, Debug)]
struct IcsProperty {
    name: String,
    params: HashMap<String, String>,
    value: String,
}

fn parse_ics_property(line: &str) -> Option<IcsProperty> {
    // Split at the first ':' that is NOT inside double quotes.
    let mut in_quotes = false;
    let mut colon_idx = None;
    for (idx, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ':' if !in_quotes => {
                colon_idx = Some(idx);
                break;
            }
            _ => {}
        }
    }
    let idx = colon_idx?;
    let header = &line[..idx];
    let value = &line[idx + 1..];

    // Split header by ';' outside quotes.
    let mut segments = Vec::new();
    let mut seg_start = 0usize;
    in_quotes = false;
    for (i, ch) in header.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                segments.push(&header[seg_start..i]);
                seg_start = i + 1;
            }
            _ => {}
        }
    }
    segments.push(&header[seg_start..]);

    let name = segments.first()?.trim().to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }

    let mut params = HashMap::new();
    for seg in segments.into_iter().skip(1) {
        if let Some((k, v)) = seg.split_once('=') {
            let key = k.trim().to_ascii_uppercase();
            let val = v.trim().trim_matches('"').to_owned();
            if !key.is_empty() {
                params.insert(key, val);
            }
        }
    }

    Some(IcsProperty {
        name,
        params,
        value: value.to_owned(),
    })
}

fn unescape_ics_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(',') => out.push(','),
                Some(';') => out.push(';'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Parses an RFC 5545 `TZOFFSETTO` / `TZOFFSETFROM` value like `-0500`, `+0530`, or `+020000`.
fn parse_tz_offset_secs(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 5 {
        return None;
    }
    let sign = match s.as_bytes()[0] {
        b'+' => 1i64,
        b'-' => -1i64,
        _ => return None,
    };
    let hours: i64 = s.get(1..3)?.parse().ok()?;
    let mins: i64 = s.get(3..5)?.parse().ok()?;
    let secs: i64 = if s.len() >= 7 {
        s.get(5..7)?.parse().unwrap_or(0)
    } else {
        0
    };
    Some(sign * (hours * 3600 + mins * 60 + secs))
}

/// Resolves a `TZID` offset in seconds east of UTC using parsed `VTIMEZONE` definitions first,
/// falling back to a curated IANA + Windows timezone standard-offset table.
fn resolve_tzid_offset_secs(tzid: &str, vtimezones: &HashMap<String, i64>) -> i64 {
    let clean = tzid.trim().trim_matches('"');
    if let Some(&off) = vtimezones.get(clean) {
        return off;
    }
    if let Some((_, &off)) = vtimezones
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(clean))
    {
        return off;
    }
    // Check explicit UTC±HH:MM / GMT±HH forms.
    let upper = clean.to_ascii_uppercase();
    if upper == "UTC" || upper == "ETC/UTC" || upper == "GMT" || upper == "Z" {
        return 0;
    }
    if let Some(rest) = upper
        .strip_prefix("UTC")
        .or_else(|| upper.strip_prefix("GMT"))
    {
        let compact: String = rest.chars().filter(|&c| c != ':').collect();
        if let Some(off) = parse_tz_offset_secs(&compact) {
            return off;
        }
    }

    match clean.to_ascii_lowercase().as_str() {
        // Americas
        "america/new_york" | "us/eastern" | "eastern standard time" => -5 * 3600,
        "america/chicago" | "us/central" | "central standard time" => -6 * 3600,
        "america/denver" | "us/mountain" | "mountain standard time" => -7 * 3600,
        "america/los_angeles" | "us/pacific" | "pacific standard time" => -8 * 3600,
        "america/anchorage" | "alaskan standard time" => -9 * 3600,
        "pacific/honolulu" | "hawaiian standard time" => -10 * 3600,
        "america/toronto" | "america/detroit" => -5 * 3600,
        "america/vancouver" => -8 * 3600,
        "america/sao_paulo" | "e. south america standard time" => -3 * 3600,
        // Europe
        "europe/london" | "gmt standard time" => 0,
        "europe/paris"
        | "europe/berlin"
        | "europe/amsterdam"
        | "europe/madrid"
        | "europe/rome"
        | "europe/zurich"
        | "w. europe standard time"
        | "romance standard time"
        | "central europe standard time" => 3600,
        "europe/helsinki" | "europe/athens" | "europe/kyiv" | "fle standard time" => 2 * 3600,
        "europe/moscow" | "russian standard time" => 3 * 3600,
        // Asia / Pacific
        "asia/dubai" | "arabian standard time" => 4 * 3600,
        "asia/kolkata" | "asia/calcutta" | "india standard time" => 5 * 3600 + 1800,
        "asia/singapore" | "asia/shanghai" | "asia/hong_kong" | "china standard time" => 8 * 3600,
        "asia/tokyo" | "asia/seoul" | "tokyo standard time" | "korea standard time" => 9 * 3600,
        "australia/sydney" | "aus eastern standard time" => 10 * 3600,
        "pacific/auckland" | "new zealand standard time" => 12 * 3600,
        _ => 0,
    }
}

/// Parses an RFC 5545 `DTSTART` / `DTEND` value (`YYYYMMDDTHHMMSSZ`, `YYYYMMDDTHHMMSS`, or `YYYYMMDD`).
fn parse_ics_datetime(
    prop: &IcsProperty,
    vtimezones: &HashMap<String, i64>,
) -> Option<(i64, bool)> {
    let val = prop.value.trim();
    let is_date_only = prop
        .params
        .get("VALUE")
        .is_some_and(|v| v.eq_ignore_ascii_case("DATE"))
        || (val.len() == 8 && val.bytes().all(|b| b.is_ascii_digit()));

    if is_date_only {
        if val.len() < 8 {
            return None;
        }
        let year: i32 = val.get(0..4)?.parse().ok()?;
        let month: u8 = val.get(4..6)?.parse().ok()?;
        let day: u8 = val.get(6..8)?.parse().ok()?;
        let dt = CivilDateTime::new(year, month, day, 0, 0, 0);
        return Some((dt.to_epoch_seconds()?, true));
    }

    // Format: YYYYMMDDTHHMMSS[Z]
    if val.len() < 15 || !val.as_bytes()[8].eq_ignore_ascii_case(&b'T') {
        return None;
    }
    let year: i32 = val.get(0..4)?.parse().ok()?;
    let month: u8 = val.get(4..6)?.parse().ok()?;
    let day: u8 = val.get(6..8)?.parse().ok()?;
    let hour: u8 = val.get(9..11)?.parse().ok()?;
    let minute: u8 = val.get(11..13)?.parse().ok()?;
    let second: u8 = val.get(13..15)?.parse().ok()?;
    let utc_naive =
        CivilDateTime::new(year, month, day, hour, minute, second).to_epoch_seconds()?;

    if val.ends_with('Z') || val.ends_with('z') {
        Some((utc_naive, false))
    } else if let Some(tzid) = prop.params.get("TZID") {
        let offset = resolve_tzid_offset_secs(tzid, vtimezones);
        // local_time = utc_time + offset => utc_time = local_time - offset
        Some((utc_naive.saturating_sub(offset), false))
    } else {
        // Floating local time (treat as UTC epoch consistently unless TZID specified).
        Some((utc_naive, false))
    }
}

/// Parses RFC 5545 `DURATION` (e.g., `PT30M`, `PT1H30M`, `P1D`, `P1DT2H15M`).
fn parse_ics_duration_secs(raw: &str) -> Option<i64> {
    let mut s = raw.trim();
    let sign = if let Some(rest) = s.strip_prefix('-') {
        s = rest;
        -1i64
    } else if let Some(rest) = s.strip_prefix('+') {
        s = rest;
        1i64
    } else {
        1i64
    };
    s = s.strip_prefix('P').or_else(|| s.strip_prefix('p'))?;
    let mut total = 0i64;
    let mut num = 0i64;
    let mut has_num = false;
    let mut in_time = false;

    for ch in s.chars() {
        match ch {
            '0'..='9' => {
                num = num
                    .saturating_mul(10)
                    .saturating_add(i64::from(ch as u8 - b'0'));
                has_num = true;
            }
            'T' | 't' => in_time = true,
            'W' | 'w' if has_num => {
                total = total.saturating_add(num.saturating_mul(7 * 86_400));
                num = 0;
                has_num = false;
            }
            'D' | 'd' if has_num => {
                total = total.saturating_add(num.saturating_mul(86_400));
                num = 0;
                has_num = false;
            }
            'H' | 'h' if has_num && in_time => {
                total = total.saturating_add(num.saturating_mul(3600));
                num = 0;
                has_num = false;
            }
            'M' | 'm' if has_num && in_time => {
                total = total.saturating_add(num.saturating_mul(60));
                num = 0;
                has_num = false;
            }
            'S' | 's' if has_num && in_time => {
                total = total.saturating_add(num);
                num = 0;
                has_num = false;
            }
            _ => return None,
        }
    }
    Some(sign * total)
}

#[derive(Default)]
struct VEventBuilder {
    exceptions: Vec<i64>,
    replacement: Option<i64>,
    uid: Option<String>,
    summary: Option<String>,
    dtstart: Option<(i64, bool)>,
    dtend: Option<(i64, bool)>,
    duration_secs: Option<i64>,
    location: Option<String>,
    description: Option<String>,
    url: Option<String>,
    conference: Option<String>,
    organizer: Option<String>,
    rrule: Option<String>,
    status: EventStatus,
}

/// Parses a complete RFC 5545 `.ics` / iCalendar payload into sorted `CalendarEvent`s.
pub fn parse_ics(
    ics_text: &str,
    calendar_id: &str,
    color_argb: u32,
) -> Result<Vec<CalendarEvent>, CalendarError> {
    parse_instances(ics_text, calendar_id, color_argb, None)
}

fn parse_instances(
    ics_text: &str,
    calendar_id: &str,
    color_argb: u32,
    now: Option<i64>,
) -> Result<Vec<CalendarEvent>, CalendarError> {
    if ics_text.len() > MAX_ICS_BYTES {
        return Err(CalendarError::InvalidIcs(
            "ICS payload exceeds 8 MiB limit".into(),
        ));
    }
    let lines = unfold_ics_lines(ics_text);
    if !lines
        .iter()
        .any(|l| l.eq_ignore_ascii_case("BEGIN:VCALENDAR"))
    {
        return Err(CalendarError::InvalidIcs(
            "missing BEGIN:VCALENDAR header".into(),
        ));
    }

    // Pass 1: extract VTIMEZONE TZID -> TZOFFSETTO map so TZID references before or after
    // VTIMEZONE blocks resolve accurately.
    let mut vtimezones: HashMap<String, i64> = HashMap::new();
    {
        let mut in_tz = false;
        let mut in_standard = false;
        let mut in_daylight = false;
        let mut cur_tzid: Option<String> = None;
        let mut cur_std_off: Option<i64> = None;
        let mut cur_any_off: Option<i64> = None;

        for line in &lines {
            let upper = line.to_ascii_uppercase();
            if upper == "BEGIN:VTIMEZONE" {
                in_tz = true;
                cur_tzid = None;
                cur_std_off = None;
                cur_any_off = None;
                continue;
            }
            if upper == "END:VTIMEZONE" {
                if let Some(id) = cur_tzid.take() {
                    if let Some(off) = cur_std_off.or(cur_any_off) {
                        vtimezones.insert(id, off);
                    }
                }
                in_tz = false;
                in_standard = false;
                in_daylight = false;
                continue;
            }
            if !in_tz {
                continue;
            }
            if upper == "BEGIN:STANDARD" {
                in_standard = true;
                continue;
            }
            if upper == "END:STANDARD" {
                in_standard = false;
                continue;
            }
            if upper == "BEGIN:DAYLIGHT" {
                in_daylight = true;
                continue;
            }
            if upper == "END:DAYLIGHT" {
                in_daylight = false;
                continue;
            }
            if let Some(prop) = parse_ics_property(line) {
                match prop.name.as_str() {
                    "TZID" => cur_tzid = Some(prop.value.trim().to_owned()),
                    "TZOFFSETTO" if in_standard || in_daylight => {
                        if let Some(off) = parse_tz_offset_secs(&prop.value) {
                            if in_standard {
                                cur_std_off = Some(off);
                            } else if cur_any_off.is_none() {
                                cur_any_off = Some(off);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // Pass 2: parse all VEVENT blocks while cleanly ignoring nested VALARM sub-blocks.
    let mut events = Vec::new();
    let mut exceptions: HashMap<String, std::collections::HashSet<i64>> = HashMap::new();
    let mut in_event = false;
    let mut alarm_depth = 0u32;
    let mut cur = VEventBuilder::default();
    let mut seq = 0u64;

    for line in &lines {
        let upper = line.to_ascii_uppercase();
        if upper == "BEGIN:VEVENT" {
            in_event = true;
            alarm_depth = 0;
            cur = VEventBuilder::default();
            continue;
        }
        if upper == "END:VEVENT" {
            if in_event {
                if let Some(uid) = &cur.uid {
                    if !cur.exceptions.is_empty() || cur.replacement.is_some() {
                        let omit = exceptions.entry(uid.clone()).or_default();
                        omit.extend(cur.exceptions.drain(..));
                        omit.extend(cur.replacement);
                    }
                }
                seq += 1;
                if let Some((start_s, all_day)) = cur.dtstart {
                    let end_s = cur
                        .dtend
                        .map(|(e, _)| e)
                        .or_else(|| cur.duration_secs.map(|d| start_s.saturating_add(d.max(0))))
                        .unwrap_or_else(|| {
                            if all_day {
                                start_s.saturating_add(86_400)
                            } else {
                                start_s.saturating_add(1800)
                            }
                        })
                        .max(start_s);
                    let summary = cur
                        .summary
                        .take()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "Untitled Event".into());
                    let mut uid = cur
                        .uid
                        .take()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("{calendar_id}-{start_s}-{seq}"));
                    if let Some(original) = cur.replacement {
                        uid.push_str(&format!("@{original}"));
                    }
                    let join_link = extract_meeting_link(
                        cur.url.as_deref(),
                        cur.conference.as_deref(),
                        cur.location.as_deref(),
                        cur.description.as_deref(),
                    );
                    events.push(CalendarEvent {
                        uid,
                        calendar_id: calendar_id.to_owned(),
                        summary,
                        start_epoch_s: start_s,
                        end_epoch_s: end_s,
                        all_day,
                        location: cur.location.take(),
                        description: cur.description.take(),
                        url: cur.url.take(),
                        join_link,
                        organizer: cur.organizer.take(),
                        rrule: cur.rrule.take(),
                        color_argb,
                        status: cur.status,
                    });
                }
            }
            in_event = false;
            alarm_depth = 0;
            continue;
        }
        if !in_event {
            continue;
        }
        if upper == "BEGIN:VALARM" {
            alarm_depth = alarm_depth.saturating_add(1);
            continue;
        }
        if upper == "END:VALARM" {
            alarm_depth = alarm_depth.saturating_sub(1);
            continue;
        }
        if alarm_depth > 0 {
            continue;
        }

        let Some(prop) = parse_ics_property(line) else {
            continue;
        };
        match prop.name.as_str() {
            "UID" => cur.uid = Some(prop.value.trim().to_owned()),
            "SUMMARY" => cur.summary = Some(unescape_ics_text(prop.value.trim())),
            "DTSTART" => cur.dtstart = parse_ics_datetime(&prop, &vtimezones),
            "DTEND" => cur.dtend = parse_ics_datetime(&prop, &vtimezones),
            "EXDATE" => {
                let mut date = IcsProperty {
                    name: "EXDATE".into(),
                    params: prop.params,
                    value: String::new(),
                };
                for v in prop.value.split(',') {
                    date.value = v.to_owned();
                    if let Some((epoch, _)) = parse_ics_datetime(&date, &vtimezones) {
                        cur.exceptions.push(epoch)
                    }
                }
            }
            "RECURRENCE-ID" => {
                cur.replacement = parse_ics_datetime(&prop, &vtimezones).map(|v| v.0)
            }
            "DURATION" => cur.duration_secs = parse_ics_duration_secs(&prop.value),
            "LOCATION" => {
                let s = unescape_ics_text(prop.value.trim());
                if !s.is_empty() {
                    cur.location = Some(s);
                }
            }
            "DESCRIPTION" => {
                let s = unescape_ics_text(prop.value.trim());
                if !s.is_empty() {
                    cur.description = Some(s);
                }
            }
            "URL" => {
                let s = prop.value.trim().to_owned();
                if !s.is_empty() {
                    cur.url = Some(s);
                }
            }
            "CONFERENCE" | "X-GOOGLE-CONFERENCE" => {
                let s = prop.value.trim().to_owned();
                if !s.is_empty() {
                    cur.conference = Some(s);
                }
            }
            "ORGANIZER" => {
                let cn = prop.params.get("CN").cloned().unwrap_or_else(|| {
                    prop.value
                        .trim()
                        .strip_prefix("mailto:")
                        .or_else(|| prop.value.trim().strip_prefix("MAILTO:"))
                        .unwrap_or(prop.value.trim())
                        .to_owned()
                });
                if !cn.is_empty() {
                    cur.organizer = Some(cn);
                }
            }
            "RRULE" => {
                let s = prop.value.trim().to_owned();
                if !s.is_empty() {
                    cur.rrule = Some(s);
                }
            }
            "STATUS" => {
                cur.status = match prop.value.trim().to_ascii_uppercase().as_str() {
                    "TENTATIVE" => EventStatus::Tentative,
                    "CANCELLED" => EventStatus::Cancelled,
                    _ => EventStatus::Confirmed,
                };
            }
            _ => {}
        }
    }

    if let Some(now) = now {
        let mut budget = MAX_ICS_BYTES;
        let mut extra = Vec::new();
        for master in events
            .iter()
            .filter(|e| e.rrule.is_some() && e.status != EventStatus::Cancelled)
        {
            let omitted = exceptions.get(&master.uid);
            let bytes = serde_json::to_vec(master)
                .map_err(|e| CalendarError::InvalidIcs(e.to_string()))?
                .len();
            for start in recurring_starts(master, now) {
                if omitted.is_some_and(|d| d.contains(&start)) {
                    continue;
                }
                budget = budget.checked_sub(bytes).ok_or_else(|| {
                    CalendarError::InvalidIcs("too many recurring instances".into())
                })?;
                let mut copy = master.clone();
                copy.uid.push_str(&format!("@{start}"));
                copy.rrule = None;
                copy.end_epoch_s = copy.end_epoch_s.saturating_add(start - copy.start_epoch_s);
                copy.start_epoch_s = start;
                extra.push(copy);
            }
        }
        events.retain(|e| {
            !exceptions
                .get(&e.uid)
                .is_some_and(|d| d.contains(&e.start_epoch_s))
        });
        events.extend(extra);
    }
    events.sort_by(|a, b| {
        a.start_epoch_s
            .cmp(&b.start_epoch_s)
            .then_with(|| a.uid.cmp(&b.uid))
    });
    Ok(events)
}

/// Expand simple daily and weekly series around the visible agenda. Avoid
/// guessing at unsupported rules. Refreshing the feed advances this window.
fn recurring_starts(master: &CalendarEvent, now: i64) -> Vec<i64> {
    let Some(rule) = &master.rrule else {
        return Vec::new();
    };
    let mut frequency = "";
    let mut step = 1;
    let mut count = i64::MAX;
    let mut until = now.saturating_add(120 * 86400);
    let mut weekdays = Vec::new();
    let rule = rule.to_ascii_uppercase();
    for item in rule.split(';') {
        let Some((key, value)) = item.split_once('=') else {
            return Vec::new();
        };
        match key {
            "FREQ" => frequency = value,
            "INTERVAL" => step = value.parse::<i64>().unwrap_or(0),
            "COUNT" => count = value.parse::<i64>().unwrap_or(0),
            "UNTIL" => {
                let Some(date) = parse_ics_property(&format!("UNTIL:{value}")) else {
                    return Vec::new();
                };
                let Some((epoch, all_day)) = parse_ics_datetime(&date, &HashMap::new()) else {
                    return Vec::new();
                };
                until = until.min(if all_day { epoch + 86399 } else { epoch });
            }
            "BYDAY" => {
                for day in value.split(',') {
                    let Some(num) = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"]
                        .iter()
                        .position(|v| *v == day)
                    else {
                        return Vec::new();
                    };
                    weekdays.push(num as i64);
                }
            }
            "WKST" if value == "MO" => {}
            _ => return Vec::new(),
        }
    }
    if !(1..=366).contains(&step) || count < 2 {
        return Vec::new();
    }
    let start = master.start_epoch_s;
    let first = now.saturating_sub(86400);
    let mut out = Vec::new();
    match frequency {
        "DAILY" if weekdays.is_empty() => {
            let stride = step * 86400;
            let mut i = (first.saturating_sub(start) / stride).max(1);
            while i < count {
                let next = start.saturating_add(i.saturating_mul(stride));
                if next > until {
                    break;
                }
                if next >= first {
                    out.push(next)
                }
                i += 1;
            }
        }
        "WEEKLY" => {
            let dow = (start.div_euclid(86400) + 3).rem_euclid(7);
            if weekdays.is_empty() {
                weekdays.push(dow)
            }
            weekdays.sort_unstable();
            weekdays.dedup();
            let week = start - dow * 86400;
            let stride = step * 7 * 86400;
            let mut w = (first.saturating_sub(week) / stride).max(0);
            let mut used = if w == 0 {
                1
            } else {
                1 + weekdays.iter().filter(|d| **d > dow).count() as i64
                    + (w - 1) * weekdays.len() as i64
            };
            while used < count {
                let monday = week.saturating_add(w.saturating_mul(stride));
                if monday > until {
                    break;
                }
                for d in &weekdays {
                    let next = monday.saturating_add(d * 86400);
                    if next <= start {
                        continue;
                    }
                    used += 1;
                    if used <= count && next >= first && next <= until {
                        out.push(next)
                    }
                }
                w += 1;
            }
        }
        _ => {}
    }
    out
}

// ============================================================================
// Local OAuth2 Loopback (127.0.0.1 ephemeral port) PKCE Auth Flow
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarProvider {
    GoogleCalendar,
    MicrosoftOutlook,
    IcsSubscription,
    CalDav,
}

impl CalendarProvider {
    pub const fn auth_endpoint(self) -> Option<&'static str> {
        match self {
            Self::GoogleCalendar => Some("https://accounts.google.com/o/oauth2/v2/auth"),
            Self::MicrosoftOutlook => {
                Some("https://login.microsoftonline.com/common/oauth2/v2.0/authorize")
            }
            Self::IcsSubscription | Self::CalDav => None,
        }
    }

    pub const fn token_endpoint(self) -> Option<&'static str> {
        match self {
            Self::GoogleCalendar => Some("https://oauth2.googleapis.com/token"),
            Self::MicrosoftOutlook => {
                Some("https://login.microsoftonline.com/common/oauth2/v2.0/token")
            }
            Self::IcsSubscription | Self::CalDav => None,
        }
    }

    pub const fn default_scope(self) -> &'static str {
        match self {
            Self::GoogleCalendar => "https://www.googleapis.com/auth/calendar.readonly",
            Self::MicrosoftOutlook => "Calendars.Read offline_access",
            Self::IcsSubscription | Self::CalDav => "",
        }
    }
}

/// RFC 7636 PKCE (`S256`) verifier, challenge, and CSRF state token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PkceChallenge {
    pub code_verifier: String,
    pub code_challenge: String,
    pub state: String,
}

impl PkceChallenge {
    /// Generates a cryptographically secure PKCE verifier (`S256`) using `getrandom` + Win32 BCrypt SHA-256.
    pub fn generate() -> Result<Self, CalendarError> {
        let mut verifier_raw = [0u8; 32];
        let mut state_raw = [0u8; 24];
        getrandom::fill(&mut verifier_raw)
            .map_err(|_| CalendarError::OAuthError("OS CSPRNG unavailable".into()))?;
        getrandom::fill(&mut state_raw)
            .map_err(|_| CalendarError::OAuthError("OS CSPRNG unavailable".into()))?;
        let code_verifier = BASE64URL_NOPAD.encode(&verifier_raw);
        let state = BASE64URL_NOPAD.encode(&state_raw);
        Self::from_verifier_and_state(code_verifier, state)
    }

    /// Deterministic constructor (useful for RFC 7636 test vectors).
    pub fn from_verifier_and_state(
        code_verifier: String,
        state: String,
    ) -> Result<Self, CalendarError> {
        if code_verifier.len() < 43 || code_verifier.len() > 128 {
            return Err(CalendarError::OAuthError(
                "PKCE code_verifier must be 43..=128 characters".into(),
            ));
        }
        let digest = sha256_bcrypt(code_verifier.as_bytes())?;
        let code_challenge = BASE64URL_NOPAD.encode(&digest);
        Ok(Self {
            code_verifier,
            code_challenge,
            state,
        })
    }
}

fn sha256_bcrypt(data: &[u8]) -> Result<[u8; 32], CalendarError> {
    let mut out = [0u8; 32];
    unsafe {
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out)
            .ok()
            .map_err(|e| CalendarError::OAuthError(format!("BCrypt SHA-256 failed: {e}")))?;
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OAuthCallbackResult {
    pub authorization_code: String,
    pub redirect_uri: String,
    pub code_verifier: String,
}

/// Active local loopback OAuth2 receiver bound to `127.0.0.1:<ephemeral_port>`.
///
/// The `TcpListener` is released automatically when dropped (clean RAII).
pub struct LoopbackAuthSession {
    provider: CalendarProvider,
    client_id: String,
    scope: String,
    pkce: PkceChallenge,
    listener: TcpListener,
    local_addr: SocketAddr,
}

impl LoopbackAuthSession {
    /// Binds a real `127.0.0.1:0` ephemeral TCP loopback listener and prepares a PKCE auth session.
    pub fn start(
        provider: CalendarProvider,
        client_id: impl Into<String>,
        scope_override: Option<String>,
    ) -> Result<Self, CalendarError> {
        if provider.auth_endpoint().is_none() {
            return Err(CalendarError::OAuthError(
                "provider does not use OAuth2 loopback flow".into(),
            ));
        }
        let client_id = client_id.into();
        if client_id.trim().is_empty() {
            return Err(CalendarError::OAuthError(
                "OAuth2 client_id must not be empty".into(),
            ));
        }
        let pkce = PkceChallenge::generate()?;
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| CalendarError::OAuthError(format!("loopback bind failed: {e}")))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| CalendarError::OAuthError(format!("local_addr failed: {e}")))?;
        let scope = scope_override.unwrap_or_else(|| provider.default_scope().to_owned());
        Ok(Self {
            provider,
            client_id,
            scope,
            pkce,
            listener,
            local_addr,
        })
    }

    pub fn port(&self) -> u16 {
        self.local_addr.port()
    }

    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}/oauth/callback", self.local_addr.port())
    }

    pub fn pkce(&self) -> &PkceChallenge {
        &self.pkce
    }

    /// Builds the complete RFC 8252 + RFC 7636 OAuth2 authorization URL to open in the system browser.
    pub fn authorization_url(&self) -> Result<String, CalendarError> {
        let base = self
            .provider
            .auth_endpoint()
            .ok_or_else(|| CalendarError::OAuthError("missing auth endpoint".into()))?;
        let redirect = self.redirect_uri();
        let mut url = format!(
            "{base}?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256",
            percent_encode(&self.client_id),
            percent_encode(&redirect),
            percent_encode(&self.scope),
            percent_encode(&self.pkce.state),
            percent_encode(&self.pkce.code_challenge),
        );
        if self.provider == CalendarProvider::GoogleCalendar {
            url.push_str("&access_type=offline&prompt=consent");
        }
        Ok(url)
    }

    /// Builds the `application/x-www-form-urlencoded` body for the authorization-code token exchange.
    pub fn build_token_exchange_body(&self, code: &str) -> String {
        format!(
            "grant_type=authorization_code&client_id={}&code={}&redirect_uri={}&code_verifier={}",
            percent_encode(&self.client_id),
            percent_encode(code),
            percent_encode(&self.redirect_uri()),
            percent_encode(&self.pkce.code_verifier),
        )
    }

    /// Accepts one HTTP GET callback on the ephemeral loopback socket within `timeout`, validates
    /// the CSRF `state`, responds with a clean Nightfall HTML status page, and returns the code.
    pub fn accept_callback(&self, timeout: Duration) -> Result<OAuthCallbackResult, CalendarError> {
        self.listener
            .set_nonblocking(true)
            .map_err(|e| CalendarError::OAuthError(e.to_string()))?;
        let deadline = Instant::now() + timeout;
        let mut stream: TcpStream = loop {
            match self.listener.accept() {
                Ok((s, _)) => break s,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Err(CalendarError::OAuthError(
                            "timed out waiting for OAuth2 loopback callback".into(),
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => {
                    return Err(CalendarError::OAuthError(format!(
                        "loopback accept failed: {e}"
                    )));
                }
            }
        };

        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

        let mut buf = [0u8; 4096];
        let n = stream
            .read(&mut buf)
            .map_err(|e| CalendarError::OAuthError(format!("callback read failed: {e}")))?;
        let req = String::from_utf8_lossy(&buf[..n]);
        let request_line = req.lines().next().unwrap_or("");
        let target = request_line.split_whitespace().nth(1).unwrap_or("");
        let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
        let params = parse_query_params(query);

        if let Some(err) = params.get("error") {
            let _ = write_loopback_html(
                &mut stream,
                400,
                "Glint Calendar Authorization Cancelled",
                "You can close this tab and return to Glint.",
            );
            return Err(CalendarError::OAuthError(format!(
                "provider returned error: {err}"
            )));
        }

        let got_state = params.get("state").map(String::as_str).unwrap_or("");
        if got_state != self.pkce.state {
            let _ = write_loopback_html(
                &mut stream,
                400,
                "Invalid OAuth2 State",
                "State token mismatch. Please restart sign-in from Glint.",
            );
            return Err(CalendarError::OAuthError("OAuth2 state mismatch".into()));
        }

        let Some(code) = params.get("code").filter(|c| !c.trim().is_empty()).cloned() else {
            let _ = write_loopback_html(
                &mut stream,
                400,
                "Missing Authorization Code",
                "No authorization code was supplied.",
            );
            return Err(CalendarError::OAuthError(
                "missing authorization code in callback".into(),
            ));
        };

        let _ = write_loopback_html(
            &mut stream,
            200,
            "Connected to Glint Calendar",
            "Tokens are stored securely in Windows Credential Manager. You may close this tab.",
        );

        Ok(OAuthCallbackResult {
            authorization_code: code,
            redirect_uri: self.redirect_uri(),
            code_verifier: self.pkce.code_verifier.clone(),
        })
    }
}

fn write_loopback_html(
    stream: &mut TcpStream,
    status_code: u16,
    heading: &str,
    body_text: &str,
) -> io::Result<()> {
    let status_text = if status_code == 200 {
        "OK"
    } else {
        "Bad Request"
    };
    let html = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>{heading}</title>\
         <style>body{{background:#101622;color:#fafbfd;font-family:'Segoe UI',sans-serif;\
         display:flex;align-items:center;justify-content:center;height:100vh;margin:0;}}\
         .card{{background:#192336;border:1px solid rgba(167,204,255,.22);border-radius:20px;\
         padding:28px 34px;max-width:420px;text-align:center;}}h1{{font-size:18px;margin:0 0 10px;\
         color:#a7ccff;}}p{{font-size:14px;color:#bec4d6;margin:0;}}</style></head>\
         <body><div class=\"card\"><h1>{heading}</h1><p>{body_text}</p></div></body></html>"
    );
    let resp = format!(
        "HTTP/1.1 {status_code} {status_text}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
    stream.write_all(resp.as_bytes())?;
    stream.flush()
}

/// OAuth2 token bundle serialized ONLY into Windows Credential Manager (never to plaintext files).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthTokenBundle {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    pub expires_at_epoch_s: i64,
    #[serde(default)]
    pub token_type: String,
    #[serde(default)]
    pub scope: String,
}

impl OAuthTokenBundle {
    pub fn is_expired(&self, now_epoch_s: i64) -> bool {
        now_epoch_s + 60 >= self.expires_at_epoch_s
    }

    pub fn save_to_credential_manager(
        &self,
        account_id: &str,
        account_label: &str,
    ) -> Result<String, CalendarError> {
        let target = CredentialVault::scoped_target("Calendar", account_id)?;
        let mut raw =
            serde_json::to_vec(self).map_err(|e| CalendarError::CredentialError(e.to_string()))?;
        let res = CredentialVault::write_secret(&target, account_label, &raw);
        zeroize_bytes(&mut raw);
        res?;
        Ok(target)
    }

    pub fn load_from_credential_manager(account_id: &str) -> Result<Option<Self>, CalendarError> {
        let target = CredentialVault::scoped_target("Calendar", account_id)?;
        let Some(mut raw) = CredentialVault::read_secret(&target)? else {
            return Ok(None);
        };
        let parsed = serde_json::from_slice::<Self>(&raw)
            .map_err(|e| CalendarError::CredentialError(e.to_string()));
        zeroize_bytes(&mut raw);
        parsed.map(Some)
    }

    pub fn delete_from_credential_manager(account_id: &str) -> Result<bool, CalendarError> {
        let target = CredentialVault::scoped_target("Calendar", account_id)?;
        CredentialVault::delete_secret(&target)
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_query_params(query: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

// ============================================================================
// RAII WinHTTP Helper for Remote ICS Feeds & OAuth2 Token Exchange
// ============================================================================

struct WinHttpHandle(*mut c_void);

impl WinHttpHandle {
    fn open(ptr: *mut c_void) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
            self.0 = ptr::null_mut();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedHttpUrl {
    https: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

fn parse_http_url(raw: &str) -> Result<ParsedHttpUrl, CalendarError> {
    let trimmed = raw.trim();
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(CalendarError::NetworkError(
            "URL must start with https:// or http://".into(),
        ));
    };
    let (authority, path_and_query) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_owned()),
        None => (rest, "/".to_owned()),
    };
    let (host, port) = if let Some((h, p)) = authority.rsplit_once(':') {
        let parsed_port = p
            .parse::<u16>()
            .map_err(|_| CalendarError::NetworkError("invalid port in URL".into()))?;
        (h.to_owned(), parsed_port)
    } else {
        (authority.to_owned(), if https { 443 } else { 80 })
    };
    if host.is_empty() {
        return Err(CalendarError::NetworkError("empty host in URL".into()));
    }
    Ok(ParsedHttpUrl {
        https,
        host,
        port,
        path_and_query,
    })
}

/// Fetches a remote `.ics` calendar feed over HTTPS via native Win32 WinHTTP.
pub fn fetch_ics_over_winhttp(
    url: &str,
    bearer_token: Option<&str>,
) -> Result<String, CalendarError> {
    let parsed = parse_http_url(url)?;
    if !parsed.https && parsed.host != "127.0.0.1" && parsed.host != "localhost" {
        return Err(CalendarError::NetworkError(
            "remote ICS feeds must use HTTPS".into(),
        ));
    }
    let bytes = winhttp_request(&parsed, "GET", bearer_token, None, None)?;
    String::from_utf8(bytes)
        .map_err(|e| CalendarError::InvalidIcs(format!("ICS response not valid UTF-8: {e}")))
}

fn winhttp_request(
    url: &ParsedHttpUrl,
    method: &str,
    bearer_token: Option<&str>,
    content_type: Option<&str>,
    body: Option<&[u8]>,
) -> Result<Vec<u8>, CalendarError> {
    unsafe {
        let session = WinHttpHandle::open(WinHttpOpen(
            w!("GlintCalendarSync/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))
        .ok_or_else(|| CalendarError::NetworkError("WinHttpOpen failed".into()))?;

        let tls = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
        if WinHttpSetOption(
            Some(session.0),
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            Some(&tls.to_ne_bytes()),
        )
        .is_err()
        {
            let tls12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
            let _ = WinHttpSetOption(
                Some(session.0),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                Some(&tls12.to_ne_bytes()),
            );
        }
        let _ = WinHttpSetTimeouts(session.0, 5000, 6000, 6000, 10000);

        let host_w = HSTRING::from(url.host.as_str());
        let conn = WinHttpHandle::open(WinHttpConnect(session.0, &host_w, url.port, 0))
            .ok_or_else(|| CalendarError::NetworkError("WinHttpConnect failed".into()))?;

        let method_w = HSTRING::from(method);
        let path_w = HSTRING::from(url.path_and_query.as_str());
        let flags = if url.https {
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH
        } else {
            WINHTTP_FLAG_REFRESH
        };
        let req = WinHttpHandle::open(WinHttpOpenRequest(
            conn.0,
            &method_w,
            &path_w,
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            flags,
        ))
        .ok_or_else(|| CalendarError::NetworkError("WinHttpOpenRequest failed".into()))?;

        let disable = WINHTTP_DISABLE_COOKIES;
        let _ = WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&disable.to_ne_bytes()),
        );

        let mut headers = String::new();
        if let Some(tok) = bearer_token {
            headers.push_str(&format!("Authorization: Bearer {tok}\r\n"));
        }
        if let Some(ct) = content_type {
            headers.push_str(&format!("Content-Type: {ct}\r\n"));
        }
        if !headers.is_empty() {
            let hdr_w: Vec<u16> = headers.encode_utf16().collect();
            let _ = WinHttpAddRequestHeaders(
                req.0,
                &hdr_w,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );
        }

        let body_slice = body.unwrap_or(&[]);
        WinHttpSendRequest(
            req.0,
            None,
            if body_slice.is_empty() {
                None
            } else {
                Some(body_slice.as_ptr().cast())
            },
            body_slice.len() as u32,
            body_slice.len() as u32,
            0,
        )
        .map_err(|e| CalendarError::NetworkError(format!("WinHttpSendRequest: {e}")))?;

        WinHttpReceiveResponse(req.0, ptr::null_mut())
            .map_err(|e| CalendarError::NetworkError(format!("WinHttpReceiveResponse: {e}")))?;

        let mut status = 0u32;
        let mut status_len = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(ptr::addr_of_mut!(status).cast()),
            &mut status_len,
            ptr::null_mut(),
        )
        .map_err(|e| CalendarError::NetworkError(format!("WinHttpQueryHeaders: {e}")))?;

        let mut out = Vec::new();
        let mut chunk = [0u8; 16_384];
        loop {
            let mut read = 0u32;
            WinHttpReadData(
                req.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            )
            .map_err(|e| CalendarError::NetworkError(format!("WinHttpReadData: {e}")))?;
            if read == 0 {
                break;
            }
            if out.len() + read as usize > MAX_HTTP_RESPONSE_BYTES {
                return Err(CalendarError::NetworkError(
                    "response exceeds 8 MiB limit".into(),
                ));
            }
            out.extend_from_slice(&chunk[..read as usize]);
        }

        if !(200..300).contains(&status) {
            return Err(CalendarError::NetworkError(format!("HTTP status {status}")));
        }
        Ok(out)
    }
}

// ============================================================================
// Multi-Calendar Color-Coded Offline Store & Pre-Meeting Dynamic Pill Projector
// ============================================================================

/// Calendar source metadata. Notice: NEVER stores OAuth tokens or secrets — only the
/// Windows Credential Manager `credential_target` identifier!
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarSource {
    pub id: String,
    pub name: String,
    pub provider: CalendarProvider,
    pub color_argb: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ics_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_target: Option<String>,
    pub enabled: bool,
    pub last_synced_epoch_s: i64,
}

impl CalendarSource {
    pub fn ics_feed(
        id: impl Into<String>,
        name: impl Into<String>,
        ics_url: impl Into<String>,
        color_argb: u32,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            provider: CalendarProvider::IcsSubscription,
            color_argb,
            ics_url: Some(ics_url.into()),
            credential_target: None,
            enabled: true,
            last_synced_epoch_s: 0,
        }
    }

    pub fn oauth_account(
        id: impl Into<String>,
        name: impl Into<String>,
        provider: CalendarProvider,
        color_argb: u32,
        credential_target: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            provider,
            color_argb,
            ics_url: None,
            credential_target: Some(credential_target.into()),
            enabled: true,
            last_synced_epoch_s: 0,
        }
    }
}

/// Pre-meeting projection ready for Glint's Center Dynamic Pill (`#6` / `#23`).
#[derive(Clone, Debug, PartialEq)]
pub struct CalendarPillProjection {
    pub event_uid: String,
    pub event_summary: String,
    pub minutes_until: i64,
    pub join_link: Option<MeetingLink>,
    pub frame: LiveActivityFrame,
}

/// Serializable local offline cache (fast `<5ms` reads without touching the network).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarCacheSnapshot {
    pub schema_version: u32,
    pub sources: Vec<CalendarSource>,
    pub events: Vec<CalendarEvent>,
}

/// Complete manager for Feature #23 Calendar Sync 2.0.
#[derive(Clone, Debug)]
pub struct CalendarSyncManager {
    pub enabled: bool,
    pub pre_meeting_window_secs: i64,
    sources: Vec<CalendarSource>,
    /// Maintained strictly sorted by `(start_epoch_s, uid)` for O(log N) range scans.
    events: Vec<CalendarEvent>,
    last_joined_url: Option<String>,
}

impl Default for CalendarSyncManager {
    fn default() -> Self {
        Self::new()
    }
}

impl CalendarSyncManager {
    pub fn new() -> Self {
        Self {
            enabled: true,
            pre_meeting_window_secs: DEFAULT_PRE_MEETING_WINDOW_SECS,
            sources: Vec::new(),
            events: Vec::new(),
            last_joined_url: None,
        }
    }

    pub fn cache_path() -> PathBuf {
        shell::data_file(CALENDAR_CACHE_FILENAME)
    }

    pub fn sources(&self) -> &[CalendarSource] {
        &self.sources
    }

    pub fn events(&self) -> &[CalendarEvent] {
        &self.events
    }

    pub fn last_joined_url(&self) -> Option<&str> {
        self.last_joined_url.as_deref()
    }

    pub fn upsert_source(&mut self, source: CalendarSource) {
        if let Some(existing) = self.sources.iter_mut().find(|s| s.id == source.id) {
            *existing = source;
        } else {
            self.sources.push(source);
        }
    }

    pub fn remove_source(&mut self, calendar_id: &str) -> bool {
        let before = self.sources.len();
        self.sources.retain(|s| s.id != calendar_id);
        self.events.retain(|e| e.calendar_id != calendar_id);
        self.sources.len() != before
    }

    /// Parses an `.ics` payload and replaces cached events for `calendar_id`.
    pub fn import_ics(
        &mut self,
        calendar_id: &str,
        ics_text: &str,
        now_epoch_s: i64,
    ) -> Result<usize, CalendarError> {
        let color = self
            .sources
            .iter()
            .find(|s| s.id == calendar_id)
            .map_or(COLOR_WORK_ICE_BLUE, |s| s.color_argb);
        let parsed = parse_instances(ics_text, calendar_id, color, Some(now_epoch_s))?;
        let count = parsed.len();
        self.events.retain(|e| e.calendar_id != calendar_id);
        self.events.extend(parsed);
        self.events.sort_by(|a, b| {
            a.start_epoch_s
                .cmp(&b.start_epoch_s)
                .then_with(|| a.uid.cmp(&b.uid))
        });
        if let Some(src) = self.sources.iter_mut().find(|s| s.id == calendar_id) {
            src.last_synced_epoch_s = now_epoch_s;
        }
        Ok(count)
    }

    /// Inserts or updates a single event while keeping sorted order.
    pub fn upsert_event(&mut self, event: CalendarEvent) {
        if let Some(existing) = self
            .events
            .iter_mut()
            .find(|e| e.calendar_id == event.calendar_id && e.uid == event.uid)
        {
            *existing = event;
        } else {
            self.events.push(event);
        }
        self.events.sort_by(|a, b| {
            a.start_epoch_s
                .cmp(&b.start_epoch_s)
                .then_with(|| a.uid.cmp(&b.uid))
        });
    }

    fn is_source_enabled(&self, calendar_id: &str) -> bool {
        self.sources
            .iter()
            .find(|s| s.id == calendar_id)
            .is_none_or(|s| s.enabled)
    }

    /// Fast O(log N + K) offline query returning all non-cancelled events overlapping `[start_s, end_s)`.
    pub fn events_in_range(&self, start_s: i64, end_s: i64) -> Vec<&CalendarEvent> {
        if end_s <= start_s || self.events.is_empty() {
            return Vec::new();
        }
        // Events starting after `end_s` cannot overlap; binary search upper bound.
        let upper = self.events.partition_point(|e| e.start_epoch_s < end_s);
        // Multi-day events could start up to 7 days earlier; scan backwards bounded cleanly,
        // or binary-search from `start_s - 7 days` when no ultra-long event precedes.
        let lookback_start = self
            .events
            .partition_point(|e| e.start_epoch_s < start_s.saturating_sub(7 * 86_400));
        self.events[lookback_start..upper]
            .iter()
            .filter(|e| {
                e.status != EventStatus::Cancelled
                    && e.end_epoch_s > start_s
                    && e.start_epoch_s < end_s
                    && self.is_source_enabled(&e.calendar_id)
            })
            .collect()
    }

    /// Returns all events overlapping a specific UTC calendar day `(year, month, day)`.
    pub fn events_for_day(&self, year: i32, month: u8, day: u8) -> Vec<&CalendarEvent> {
        let Some(start) = CivilDateTime::new(year, month, day, 0, 0, 0).to_epoch_seconds() else {
            return Vec::new();
        };
        self.events_in_range(start, start + 86_400)
    }

    /// Returns distinct multi-calendar color dots (`0xAARRGGBB`, max 3 per day) for a month grid.
    pub fn color_dots_for_month(&self, year: i32, month: u8) -> BTreeMap<u8, Vec<u32>> {
        let mut dots: BTreeMap<u8, Vec<u32>> = BTreeMap::new();
        let dim = days_in_month(year, month);
        for day in 1..=dim {
            let day_events = self.events_for_day(year, month, day);
            if day_events.is_empty() {
                continue;
            }
            let mut colors = Vec::new();
            for ev in day_events {
                if !colors.contains(&ev.color_argb) {
                    colors.push(ev.color_argb);
                    if colors.len() >= 3 {
                        break;
                    }
                }
            }
            dots.insert(day, colors);
        }
        dots
    }

    /// Returns the next `limit` upcoming events starting at or after `now_epoch_s`.
    pub fn upcoming_events(&self, now_epoch_s: i64, limit: usize) -> Vec<&CalendarEvent> {
        let start_idx = self.events.partition_point(|e| {
            e.start_epoch_s < now_epoch_s.saturating_sub(MEETING_JOIN_GRACE_SECS)
        });
        self.events[start_idx..]
            .iter()
            .filter(|e| {
                e.status != EventStatus::Cancelled
                    && e.end_epoch_s > now_epoch_s
                    && self.is_source_enabled(&e.calendar_id)
            })
            .take(limit)
            .collect()
    }

    /// Projects the next imminent meeting into a Center Dynamic Pill `LiveActivityFrame`
    /// starting 5 minutes (configurable `pre_meeting_window_secs`) before start time!
    ///
    /// Example title: `"Standup in 4m · Join"`.
    pub fn project_next_meeting_pill(&self, now_epoch_s: i64) -> Option<CalendarPillProjection> {
        if !self.enabled {
            return None;
        }
        let window = self.pre_meeting_window_secs.max(60);
        // Find the soonest non-all-day, non-cancelled meeting within [-MEETING_JOIN_GRACE_SECS, +window].
        let candidate = self
            .events
            .iter()
            .filter(|e| {
                !e.all_day
                    && e.status != EventStatus::Cancelled
                    && self.is_source_enabled(&e.calendar_id)
                    && e.end_epoch_s > now_epoch_s
            })
            .filter_map(|e| {
                let delta = e.start_epoch_s - now_epoch_s;
                if (-MEETING_JOIN_GRACE_SECS..=window).contains(&delta) {
                    Some((delta, e))
                } else {
                    None
                }
            })
            .min_by_key(|(delta, e)| {
                // Prioritize meetings with join links if two start simultaneously.
                (delta.abs(), if e.join_link.is_some() { 0u8 } else { 1u8 })
            });

        let (delta, ev) = candidate?;
        let mins_ceil = if delta <= 0 { 0 } else { (delta + 59) / 60 };
        let short_title: String = ev.summary.trim().chars().take(42).collect();
        let has_join = ev.join_link.is_some();

        let title = match (mins_ceil, has_join) {
            (0, true) => format!("{short_title} now · Join"),
            (0, false) => format!("{short_title} starting now"),
            (m, true) => format!("{short_title} in {m}m · Join"),
            (m, false) => format!("{short_title} in {m}m"),
        };

        let subtitle = ev
            .join_link
            .as_ref()
            .map(|link| format!("{} · Click to join", link.provider.label()))
            .or_else(|| ev.location.clone());

        let progress = if delta <= 0 {
            1.0
        } else {
            (1.0 - (delta as f32 / window as f32)).clamp(0.0, 1.0)
        };

        let expires = (ev.end_epoch_s - now_epoch_s).clamp(30, 600) as u32;
        let frame = LiveActivityFrame {
            id: "calendar:next-meeting".into(),
            title,
            subtitle,
            progress: Some(progress),
            accent_argb: Some(ev.color_argb),
            priority: 92,
            expires_in_secs: Some(expires),
        }
        .sanitized();

        Some(CalendarPillProjection {
            event_uid: ev.uid.clone(),
            event_summary: ev.summary.clone(),
            minutes_until: mins_ceil,
            join_link: ev.join_link.clone(),
            frame,
        })
    }

    /// Validates and records/launches a meeting join URL (`SuiteAction::JoinMeetingUrl`).
    pub fn join_meeting(
        &mut self,
        url: &str,
        execute_shell: bool,
    ) -> Result<String, CalendarError> {
        let trimmed = url.trim();
        if !is_safe_meeting_url(trimmed) {
            return Err(CalendarError::InvalidInput(
                "refused unsafe or malformed meeting URL".into(),
            ));
        }
        self.last_joined_url = Some(trimmed.to_owned());
        if execute_shell {
            let _ = shell::launch(trimmed);
        }
        let provider = classify_meeting_url(trimmed).unwrap_or(MeetingProvider::Other);
        Ok(format!("Joining {} meeting", provider.label()))
    }

    /// Persists the local offline calendar cache atomically (zero secrets included).
    pub fn save_cache_to(&self, path: &Path) -> Result<(), CalendarError> {
        let snap = CalendarCacheSnapshot {
            schema_version: 1,
            sources: self.sources.clone(),
            events: self.events.clone(),
        };
        let json = serde_json::to_vec(&snap).map_err(|e| CalendarError::Io(e.to_string()))?;
        write_atomic_file(path, &json)
    }

    /// Loads the local offline calendar cache for `<5ms` cold reads.
    pub fn load_cache_from(path: &Path) -> Result<Self, CalendarError> {
        let raw = fs::read(path).map_err(|e| CalendarError::Io(e.to_string()))?;
        let mut snap: CalendarCacheSnapshot =
            serde_json::from_slice(&raw).map_err(|e| CalendarError::Io(e.to_string()))?;
        snap.events.sort_by(|a, b| {
            a.start_epoch_s
                .cmp(&b.start_epoch_s)
                .then_with(|| a.uid.cmp(&b.uid))
        });
        Ok(Self {
            enabled: true,
            pre_meeting_window_secs: DEFAULT_PRE_MEETING_WINDOW_SECS,
            sources: snap.sources,
            events: snap.events,
            last_joined_url: None,
        })
    }
}

fn write_atomic_file(path: &Path, data: &[u8]) -> Result<(), CalendarError> {
    let parent = path
        .parent()
        .ok_or_else(|| CalendarError::Io("invalid cache path".into()))?;
    fs::create_dir_all(parent).map_err(|e| CalendarError::Io(e.to_string()))?;
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|_| CalendarError::Io("CSPRNG unavailable".into()))?;
    let stem = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("calendar-cache");
    let tmp = parent.join(format!(
        "{stem}.{}.{:016x}.tmp",
        std::process::id(),
        u64::from_le_bytes(nonce)
    ));
    fs::write(&tmp, data).map_err(|e| CalendarError::Io(e.to_string()))?;
    if fs::rename(&tmp, path).is_ok() {
        return Ok(());
    }
    let res = fs::write(path, data).map_err(|e| CalendarError::Io(e.to_string()));
    let _ = fs::remove_file(&tmp);
    res
}

// ============================================================================
// Responsive Calendar Panel Layout (Zero Overlap Across All 9 Viewports)
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
pub struct CalendarPanelLayout {
    pub panel: Box2,
    pub header: Box2,
    pub month_grid: Box2,
    pub agenda_list: Box2,
    pub next_meeting_banner: Box2,
    pub cell_w: f32,
    pub cell_h: f32,
    pub side_by_side: bool,
}

impl CalendarPanelLayout {
    pub fn compute(metrics: &ResponsiveMetrics) -> Self {
        let side_by_side = matches!(
            metrics.class,
            ViewportClass::Standard | ViewportClass::Ultrawide
        ) && metrics.usable_overlay_w >= 680.0;
        let (ideal_w, ideal_h) = if side_by_side {
            (660.0, 480.0)
        } else if metrics.class == ViewportClass::Portrait {
            (metrics.usable_overlay_w.min(460.0), 580.0)
        } else {
            (400.0, 520.0)
        };
        let panel = metrics.dock_anchored_panel(ideal_w, ideal_h, metrics.viewport_w * 0.25);
        let pad = 14.0;
        let inner_w = (panel.w - 2.0 * pad).max(160.0);
        let header_h = 34.0;
        let banner_h = 44.0;
        let gap = 10.0;

        let header = b(panel.x + pad, panel.y + pad, inner_w, header_h);
        let banner_y = header.y + header.h + gap;
        let next_meeting_banner = b(panel.x + pad, banner_y, inner_w, banner_h);
        let body_y = next_meeting_banner.y + next_meeting_banner.h + gap;
        let body_h = (panel.y + panel.h - pad - body_y).max(100.0);

        let (month_grid, agenda_list) = if side_by_side {
            let left_w = ((inner_w - gap) * 0.54).floor();
            let right_w = (inner_w - gap - left_w).max(120.0);
            (
                b(panel.x + pad, body_y, left_w, body_h),
                b(panel.x + pad + left_w + gap, body_y, right_w, body_h),
            )
        } else {
            let top_h = ((body_h - gap) * 0.55).floor().max(60.0);
            let bot_h = (body_h - gap - top_h).max(40.0);
            (
                b(panel.x + pad, body_y, inner_w, top_h),
                b(panel.x + pad, body_y + top_h + gap, inner_w, bot_h),
            )
        };

        let cell_w = (month_grid.w / 7.0).max(16.0);
        let cell_h = (month_grid.h / 6.0).max(10.0);

        Self {
            panel,
            header,
            month_grid,
            agenda_list,
            next_meeting_banner,
            cell_w,
            cell_h,
            side_by_side,
        }
    }

    pub fn satisfies_invariants(&self, metrics: &ResponsiveMetrics) -> bool {
        metrics.is_non_overlapping(self.panel)
            && rect_inside(self.header, self.panel)
            && rect_inside(self.next_meeting_banner, self.panel)
            && rect_inside(self.month_grid, self.panel)
            && rect_inside(self.agenda_list, self.panel)
            && rects_disjoint(self.month_grid, self.agenda_list)
            && rects_disjoint(self.header, self.next_meeting_banner)
            && rects_disjoint(self.next_meeting_banner, self.month_grid)
    }
}

pub(crate) fn rect_inside(inner: Box2, outer: Box2) -> bool {
    const EPS: f32 = 0.05;
    inner.w > 0.0
        && inner.h > 0.0
        && inner.x >= outer.x - EPS
        && inner.y >= outer.y - EPS
        && inner.x + inner.w <= outer.x + outer.w + EPS
        && inner.y + inner.h <= outer.y + outer.h + EPS
}

pub(crate) fn rects_disjoint(a: Box2, b: Box2) -> bool {
    const EPS: f32 = 0.05;
    a.x + a.w <= b.x + EPS
        || b.x + b.w <= a.x + EPS
        || a.y + a.h <= b.y + EPS
        || b.y + b.h <= a.y + EPS
}

#[cfg(test)]
mod tests {
    #[test]
    fn weekly_occurrences_replace_and_exclude_without_duplicate_reminders() {
        let body = concat!(
            "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:weekly\nDTSTART:20260406T120000Z\n",
            "RRULE:FREQ=WEEKLY;BYDAY=MO,WE;COUNT=5\nEXDATE:20260408T120000Z\nEND:VEVENT\n",
            "BEGIN:VEVENT\nUID:weekly\nRECURRENCE-ID:20260413T120000Z\n",
            "DTSTART:20260413T140000Z\nSUMMARY:Moved\nEND:VEVENT\nEND:VCALENDAR"
        );
        let now = super::CivilDateTime::new(2026, 4, 6, 0, 0, 0)
            .to_epoch_seconds()
            .unwrap();
        let events = super::parse_instances(body, "work", 0, Some(now)).unwrap();
        assert_eq!(events.len(), 4);
        assert_eq!(events[1].summary, "Moved");
        assert_eq!(events[3].start_epoch_s, now + 14 * 86400 + 12 * 3600);
    }
    use super::*;

    const SAMPLE_ICS: &str = concat!(
        "BEGIN:VCALENDAR\r\n",
        "VERSION:2.0\r\n",
        "PRODID:-//Glint//CalendarSync//EN\r\n",
        "BEGIN:VTIMEZONE\r\n",
        "TZID:America/New_York\r\n",
        "BEGIN:STANDARD\r\n",
        "TZOFFSETFROM:-0400\r\n",
        "TZOFFSETTO:-0500\r\n",
        "END:STANDARD\r\n",
        "END:VTIMEZONE\r\n",
        "BEGIN:VEVENT\r\n",
        "UID:standup-001@glint.app\r\n",
        "DTSTART:20260410T150000Z\r\n",
        "DTEND:20260410T153000Z\r\n",
        "SUMMARY:Engineering \r\n",
        " Standup\r\n",
        "LOCATION:https://meet.google.com/abc-defg-hij\r\n",
        "DESCRIPTION:Daily sync\\nAgenda: ship Wave 3\\,\r\n",
        "\t review clippy.\r\n",
        "BEGIN:VALARM\r\n",
        "ACTION:DISPLAY\r\n",
        "SUMMARY:DO NOT OVERWRITE SUMMARY\r\n",
        "DESCRIPTION:DO NOT OVERWRITE DESCRIPTION\r\n",
        "TRIGGER:-PT5M\r\n",
        "END:VALARM\r\n",
        "END:VEVENT\r\n",
        "BEGIN:VEVENT\r\n",
        "UID:zoom-design@glint.app\r\n",
        "DTSTART;TZID=\"America/New_York\":20260410T110000\r\n",
        "DURATION:PT45M\r\n",
        "SUMMARY:Design Review\r\n",
        "DESCRIPTION:Join Zoom Meeting: https://us06web.zoom.us/j/89123456789?pwd=xyz.\r\n",
        "END:VEVENT\r\n",
        "BEGIN:VEVENT\r\n",
        "UID:allday-launch@glint.app\r\n",
        "DTSTART;VALUE=DATE:20260410\r\n",
        "SUMMARY:Glint 1.0 Milestone\r\n",
        "END:VEVENT\r\n",
        "END:VCALENDAR\r\n",
    );

    #[test]
    fn rfc5545_unfolding_tzid_valarm_and_meeting_url_extraction() {
        let events = parse_ics(SAMPLE_ICS, "work", COLOR_WORK_ICE_BLUE).unwrap();
        assert_eq!(events.len(), 3);

        let all_day = events
            .iter()
            .find(|e| e.uid == "allday-launch@glint.app")
            .unwrap();
        assert!(all_day.all_day);
        assert_eq!(all_day.end_epoch_s - all_day.start_epoch_s, 86_400);

        let standup = events
            .iter()
            .find(|e| e.uid == "standup-001@glint.app")
            .unwrap();
        // Multi-line unfolded summary, untouched by nested VALARM!
        assert_eq!(standup.summary, "Engineering Standup");
        assert_eq!(
            standup.description.as_deref(),
            Some("Daily sync\nAgenda: ship Wave 3, review clippy.")
        );
        assert_eq!(
            standup.join_link,
            Some(MeetingLink {
                provider: MeetingProvider::GoogleMeet,
                url: "https://meet.google.com/abc-defg-hij".into(),
            })
        );

        let zoom = events
            .iter()
            .find(|e| e.uid == "zoom-design@glint.app")
            .unwrap();
        // 11:00 America/New_York (-05:00) == 16:00 UTC; duration 45m => 16:45 UTC.
        let expected_zoom_start = CivilDateTime::new(2026, 4, 10, 16, 0, 0)
            .to_epoch_seconds()
            .unwrap();
        assert_eq!(zoom.start_epoch_s, expected_zoom_start);
        assert_eq!(zoom.end_epoch_s, expected_zoom_start + 45 * 60);
        assert_eq!(
            zoom.join_link,
            Some(MeetingLink {
                provider: MeetingProvider::Zoom,
                url: "https://us06web.zoom.us/j/89123456789?pwd=xyz".into(),
            })
        );
    }

    #[test]
    fn meeting_url_extractor_detects_all_five_major_providers() {
        let cases = [
            (
                "Room A (https://meet.google.com/qwe-rtyu-iop).",
                MeetingProvider::GoogleMeet,
                "https://meet.google.com/qwe-rtyu-iop",
            ),
            (
                "Click https://acme.zoom.us/j/1234567890!",
                MeetingProvider::Zoom,
                "https://acme.zoom.us/j/1234567890",
            ),
            (
                "Teams link: <https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc>",
                MeetingProvider::MicrosoftTeams,
                "https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc",
            ),
            (
                "Voice channel https://discord.gg/glint-suite;",
                MeetingProvider::Discord,
                "https://discord.gg/glint-suite",
            ),
            (
                "Webex: https://company.webex.com/meet/alex,",
                MeetingProvider::Webex,
                "https://company.webex.com/meet/alex",
            ),
        ];
        for (text, expected_provider, expected_url) in cases {
            let link = extract_meeting_link(None, None, None, Some(text)).unwrap();
            assert_eq!(link.provider, expected_provider);
            assert_eq!(link.url, expected_url);
        }
        assert!(!is_safe_meeting_url("javascript:alert(1)"));
        assert!(!is_safe_meeting_url("file:///C:/Windows/cmd.exe"));
        assert!(is_safe_meeting_url("zoommtg://zoom.us/join?confno=123"));
    }

    #[test]
    fn pre_meeting_pill_projects_five_minutes_before_start() {
        let mut mgr = CalendarSyncManager::new();
        mgr.upsert_source(CalendarSource::ics_feed(
            "work",
            "Work",
            "https://example.com/work.ics",
            COLOR_WORK_ICE_BLUE,
        ));
        mgr.import_ics("work", SAMPLE_ICS, 1_700_000_000).unwrap();

        let standup_start = CivilDateTime::new(2026, 4, 10, 15, 0, 0)
            .to_epoch_seconds()
            .unwrap();

        // 10 minutes before -> no pill yet.
        assert!(mgr.project_next_meeting_pill(standup_start - 600).is_none());

        // 4 minutes before -> pill projected with Join action!
        let proj = mgr.project_next_meeting_pill(standup_start - 240).unwrap();
        assert_eq!(proj.minutes_until, 4);
        assert_eq!(proj.frame.title, "Engineering Standup in 4m · Join");
        assert_eq!(proj.frame.id, "calendar:next-meeting");
        assert!(proj.join_link.is_some());

        // At start time -> "now · Join".
        let now_proj = mgr.project_next_meeting_pill(standup_start).unwrap();
        assert_eq!(now_proj.frame.title, "Engineering Standup now · Join");
    }

    #[test]
    fn oauth2_loopback_pkce_flow_and_local_callback() {
        let session =
            LoopbackAuthSession::start(CalendarProvider::GoogleCalendar, "glint-client-id", None)
                .unwrap();
        let auth_url = session.authorization_url().unwrap();
        assert!(auth_url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
        assert!(auth_url.contains("code_challenge_method=S256"));
        assert!(auth_url.contains(&format!("127.0.0.1%3A{}", session.port())));

        let port = session.port();
        let state = session.pkce().state.clone();
        let client_handle = std::thread::spawn(move || {
            let mut conn = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let req = format!(
                "GET /oauth/callback?code=AUTH_CODE_99&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
            );
            conn.write_all(req.as_bytes()).unwrap();
            let mut resp = String::new();
            let _ = conn.read_to_string(&mut resp);
            resp
        });

        let cb = session.accept_callback(Duration::from_secs(3)).unwrap();
        assert_eq!(cb.authorization_code, "AUTH_CODE_99");
        assert_eq!(cb.code_verifier, session.pkce().code_verifier);
        let body = session.build_token_exchange_body(&cb.authorization_code);
        assert!(body.contains("grant_type=authorization_code"));
        assert!(body.contains("code=AUTH_CODE_99"));

        let html = client_handle.join().unwrap();
        assert!(html.contains("200 OK"));
        assert!(html.contains("Connected to Glint Calendar"));
    }

    #[test]
    fn offline_cache_round_trip_and_sub_5ms_queries() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "glint-cal-cache-{}-{:016x}.json",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));

        let mut mgr = CalendarSyncManager::new();
        mgr.upsert_source(CalendarSource::ics_feed(
            "work",
            "Work",
            "https://example.com/work.ics",
            COLOR_WORK_ICE_BLUE,
        ));
        mgr.upsert_source(CalendarSource::ics_feed(
            "personal",
            "Personal",
            "https://example.com/personal.ics",
            COLOR_PERSONAL_VIOLET,
        ));
        let base = CivilDateTime::new(2026, 4, 1, 9, 0, 0)
            .to_epoch_seconds()
            .unwrap();
        for i in 0..500i64 {
            mgr.upsert_event(CalendarEvent {
                uid: format!("ev-{i}"),
                calendar_id: if i % 2 == 0 { "work" } else { "personal" }.into(),
                summary: format!("Event {i}"),
                start_epoch_s: base + i * 3600,
                end_epoch_s: base + i * 3600 + 1800,
                all_day: false,
                location: None,
                description: None,
                url: None,
                join_link: None,
                organizer: None,
                rrule: None,
                color_argb: if i % 2 == 0 {
                    COLOR_WORK_ICE_BLUE
                } else {
                    COLOR_PERSONAL_VIOLET
                },
                status: EventStatus::Confirmed,
            });
        }
        mgr.save_cache_to(&path).unwrap();
        let loaded = CalendarSyncManager::load_cache_from(&path).unwrap();
        assert_eq!(loaded.events().len(), 500);

        let t0 = Instant::now();
        let day_events = loaded.events_for_day(2026, 4, 10);
        let elapsed = t0.elapsed();
        assert!(!day_events.is_empty());
        assert!(
            elapsed < Duration::from_millis(5),
            "offline read took {elapsed:?}"
        );

        let dots = loaded.color_dots_for_month(2026, 4);
        assert!(dots.get(&10).unwrap().len() == 2);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn windows_credential_manager_round_trip() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let acct = format!(
            "test-cal-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        );
        let bundle = OAuthTokenBundle {
            access_token: "ya29.test_access_token".into(),
            refresh_token: Some("1//test_refresh_token".into()),
            expires_at_epoch_s: 1_900_000_000,
            token_type: "Bearer".into(),
            scope: "calendar.readonly".into(),
        };
        let target = bundle
            .save_to_credential_manager(&acct, "test@glint.app")
            .unwrap();
        assert!(target.starts_with("Glint/Calendar/"));
        let loaded = OAuthTokenBundle::load_from_credential_manager(&acct)
            .unwrap()
            .unwrap();
        assert_eq!(loaded, bundle);
        assert!(OAuthTokenBundle::delete_from_credential_manager(&acct).unwrap());
        assert!(OAuthTokenBundle::load_from_credential_manager(&acct)
            .unwrap()
            .is_none());
    }
}
