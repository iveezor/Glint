//! Feature #12: Phone Bridge 2.0 — Universal Clipboard, Notification Mirroring & Camera Continuity.
//!
//! Extends Glint's zero-cloud local LAN `XChaCha20-Poly1305` bridge (`src/phone/wire.rs`):
//! - Authenticated encrypted envelope codec (`BridgeCryptoSession`) with directional nonces and AAD.
//! - Live paired device telemetry (model, platform, battery %, charging, LAN signal, cipher).
//! - Bidirectional Universal Clipboard sync with loop-breaking deduplication and 1s pill feedback.
//! - High-precision regex-free SMS / 2FA OTP auto-detector catching 4–8 digit verification codes
//!   (`code is 482910`, `G-391042`, `OTP: 817263`, `738-291`) while strictly rejecting years,
//!   prices, order/invoice numbers, phone numbers, ZIP codes, and IPs, producing 1-click `CopyCode`
//!   notification pills.
//! - Continuity Camera / Document Scan request & result framing.
//! - Zero-cloud mDNS `_glint._tcp.local.` service descriptor & DNS-SD packet encoder.

use crate::{
    paint::{b, Box2},
    suite::{bus::LiveActivityFrame, continuity::pocket::copy_text_to_win32_clipboard},
    theme_studio::ResponsiveMetrics,
};
use chacha20poly1305::{AeadInOut, KeyInit, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, io, net::Ipv4Addr, path::PathBuf};

pub const MDNS_SERVICE_TYPE: &str = "_glint._tcp.local.";
pub const MDNS_MULTICAST_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
pub const MDNS_MULTICAST_PORT: u16 = 5353;
pub const BRIDGE_PROTOCOL_VERSION: u8 = 2;
pub const BRIDGE_CIPHER_LABEL: &str = "XChaCha20-Poly1305 · Local LAN";

const CLIPBOARD_DEDUP_WINDOW_MS: u64 = 5_000;
const MAX_CLIPBOARD_DEDUP_ENTRIES: usize = 32;
const MAX_MIRRORED_NOTIFICATIONS: usize = 64;
const ACCENT_CONTINUITY_BLUE: u32 = 0xffa7_ccff;
const ACCENT_OTP_MINT: u32 = 0xff3c_e589;
const ACCENT_CAMERA_AMBER: u32 = 0xffff_ba8e;

// ============================================================================
// Paired Device Telemetry & Bridge Protocol Envelopes
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhonePlatform {
    Ios,
    Android,
    #[default]
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanSignalQuality {
    #[default]
    Excellent,
    Good,
    Fair,
    Weak,
}

impl LanSignalQuality {
    pub const fn from_rssi_dbm(dbm: i16) -> Self {
        if dbm >= -55 {
            Self::Excellent
        } else if dbm >= -67 {
            Self::Good
        } else if dbm >= -78 {
            Self::Fair
        } else {
            Self::Weak
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Excellent => "Excellent",
            Self::Good => "Good",
            Self::Fair => "Fair",
            Self::Weak => "Weak",
        }
    }
}

/// Real-time telemetry reported by the paired iOS or Android device over local LAN.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDeviceTelemetry {
    pub device_id: String,
    pub model: String,
    pub platform: PhonePlatform,
    pub battery_pct: u8,
    pub charging: bool,
    pub lan_signal_dbm: i16,
    pub lan_quality: LanSignalQuality,
    pub encryption_label: String,
    pub connected: bool,
    pub last_seen_ms: u64,
}

impl PairedDeviceTelemetry {
    pub fn new(
        device_id: impl Into<String>,
        model: impl Into<String>,
        platform: PhonePlatform,
        battery_pct: u8,
        charging: bool,
        lan_signal_dbm: i16,
        now_ms: u64,
    ) -> Self {
        Self {
            device_id: device_id.into(),
            model: model.into(),
            platform,
            battery_pct: battery_pct.min(100),
            charging,
            lan_signal_dbm,
            lan_quality: LanSignalQuality::from_rssi_dbm(lan_signal_dbm),
            encryption_label: BRIDGE_CIPHER_LABEL.to_owned(),
            connected: true,
            last_seen_ms: now_ms,
        }
    }

    pub fn battery_badge(&self) -> String {
        if self.charging {
            format!("{}% · Charging", self.battery_pct)
        } else {
            format!("{}%", self.battery_pct)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncOrigin {
    Pc,
    Phone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardContentKind {
    Text,
    Url,
    OtpCode,
    ImageMeta,
}

/// Bidirectional Universal Clipboard protocol payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardSyncMessage {
    pub id: String,
    pub origin: SyncOrigin,
    pub content_kind: ClipboardContentKind,
    pub text: String,
    pub content_hash: u64,
    pub timestamp_ms: u64,
    pub source_device: String,
}

impl ClipboardSyncMessage {
    pub fn from_text(
        origin: SyncOrigin,
        text: impl Into<String>,
        source_device: impl Into<String>,
        timestamp_ms: u64,
    ) -> Self {
        let text = text.into();
        let hash = fnv1a64(text.as_bytes());
        let trimmed = text.trim();
        let content_kind = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            ClipboardContentKind::Url
        } else if extract_otp_code(trimmed).is_some() {
            ClipboardContentKind::OtpCode
        } else {
            ClipboardContentKind::Text
        };
        Self {
            id: format!("clip-{hash:016x}-{timestamp_ms}"),
            origin,
            content_kind,
            text,
            content_hash: hash,
            timestamp_ms,
            source_device: source_device.into(),
        }
    }
}

/// Continuity Camera / Document Scan capture mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuityCameraMode {
    Photo,
    #[default]
    DocumentScan,
    Receipt,
    Whiteboard,
}

/// Request sent from Windows to the paired phone to launch Continuity Camera / Document Scan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraRequestFrame {
    pub request_id: String,
    pub mode: ContinuityCameraMode,
    pub auto_deskew: bool,
    pub target_surface: String,
    pub issued_at_ms: u64,
}

/// Result returned by the paired phone after capturing a Continuity Camera photo/scan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraResultFrame {
    pub request_id: String,
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub byte_len: u64,
    pub saved_path: Option<PathBuf>,
    pub completed_at_ms: u64,
}

/// Incoming phone notification mirrored over LAN (or BLE ANCS).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncomingPhoneNotification {
    pub id: String,
    pub app_name: String,
    pub sender: String,
    pub body: String,
    pub received_at_ms: u64,
    pub supports_reply: bool,
}

/// Typed Phone Bridge 2.0 wire envelope encrypted via `XChaCha20-Poly1305`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeEnvelope {
    Telemetry(PairedDeviceTelemetry),
    ClipboardSync(ClipboardSyncMessage),
    NotificationMirror(IncomingPhoneNotification),
    NotificationReply {
        notification_id: String,
        reply_text: String,
    },
    CameraRequest(CameraRequestFrame),
    CameraResult(CameraResultFrame),
    FileOffer {
        paths: Vec<String>,
        total_bytes: u64,
    },
    Heartbeat {
        seq: u64,
        timestamp_ms: u64,
    },
}

// ============================================================================
// Authenticated XChaCha20-Poly1305 Wire Codec (Aligned with src/phone/wire.rs)
// ============================================================================

/// Zero-cloud authenticated LAN encryption session matching Glint's `src/phone/wire.rs` scheme:
/// 32-byte shared QR secret + 32-byte connection AAD (`[pc_prefix(16) || phone_prefix(16)]`)
/// and strictly monotonic per-direction 64-bit sequence counters in the 24-byte `XNonce`.
pub struct BridgeCryptoSession {
    cipher: XChaCha20Poly1305,
    aad: [u8; 32],
    is_server: bool,
    tx_seq: u64,
    rx_seq: u64,
}

impl BridgeCryptoSession {
    pub fn new(shared_key: &[u8; 32], aad: [u8; 32], is_server: bool) -> Self {
        Self {
            cipher: XChaCha20Poly1305::new(shared_key.into()),
            aad,
            is_server,
            tx_seq: 0,
            rx_seq: 0,
        }
    }

    pub fn tx_sequence(&self) -> u64 {
        self.tx_seq
    }

    pub fn rx_sequence(&self) -> u64 {
        self.rx_seq
    }

    fn tx_prefix(&self) -> &[u8] {
        if self.is_server {
            &self.aad[..16]
        } else {
            &self.aad[16..]
        }
    }

    fn rx_prefix(&self) -> &[u8] {
        if self.is_server {
            &self.aad[16..]
        } else {
            &self.aad[..16]
        }
    }

    /// Serializes and encrypts a `BridgeEnvelope` with a fresh directional nonce.
    pub fn encrypt_envelope(&mut self, envelope: &BridgeEnvelope) -> io::Result<Vec<u8>> {
        let mut buf = Vec::with_capacity(256);
        buf.push(BRIDGE_PROTOCOL_VERSION);
        serde_json::to_writer(&mut buf, envelope)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let nonce = make_xnonce(self.tx_prefix(), self.tx_seq);
        self.tx_seq = self
            .tx_seq
            .checked_add(1)
            .ok_or_else(|| io::Error::other("tx nonce overflow"))?;
        self.cipher
            .encrypt_in_place(&nonce, &self.aad, &mut buf)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "AEAD encrypt failed"))?;
        Ok(buf)
    }

    /// Authenticates and decrypts an incoming ciphertext frame into a `BridgeEnvelope`.
    pub fn decrypt_envelope(&mut self, mut ciphertext: Vec<u8>) -> io::Result<BridgeEnvelope> {
        let nonce = make_xnonce(self.rx_prefix(), self.rx_seq);
        self.cipher
            .decrypt_in_place(&nonce, &self.aad, &mut ciphertext)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "AEAD decrypt failed"))?;
        self.rx_seq = self
            .rx_seq
            .checked_add(1)
            .ok_or_else(|| io::Error::other("rx nonce overflow"))?;
        if ciphertext.first().copied() != Some(BRIDGE_PROTOCOL_VERSION) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported Phone Bridge v2 frame version",
            ));
        }
        serde_json::from_slice(&ciphertext[1..])
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
}

fn make_xnonce(prefix16: &[u8], counter: u64) -> XNonce {
    let mut nonce = XNonce::default();
    nonce[..16].copy_from_slice(prefix16);
    nonce[16..].copy_from_slice(&counter.to_le_bytes());
    nonce
}

// ============================================================================
// High-Precision Regex-Free SMS / 2FA OTP Auto-Detector
// ============================================================================

/// Extracted 4–8 digit 2FA / OTP verification code match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtpMatch {
    /// Clean digit-only code ready for 1-click paste (e.g. `"482910"`).
    pub code: String,
    /// Original matched token as it appeared in the message (e.g. `"G-391042"` or `"738-291"`).
    pub raw_token: String,
    /// Optional vendor prefix such as `"G"`, `"FB"`, or `"WA"`.
    pub vendor_prefix: Option<String>,
    /// Heuristic confidence score (`0..=100`).
    pub confidence: u8,
}

/// 1-click `CopyCode` pill descriptor generated when a mirrored SMS/notification contains an OTP.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtpNotificationPill {
    pub notification_id: String,
    pub app_name: String,
    pub sender: String,
    pub otp: OtpMatch,
    pub action_label: String,
    pub created_at_ms: u64,
}

impl OtpNotificationPill {
    /// Projects this OTP match into a `#6` Dynamic Pill `LiveActivityFrame`.
    pub fn to_live_activity(&self) -> LiveActivityFrame {
        LiveActivityFrame {
            id: format!("phone-otp-{}", self.notification_id),
            title: format!("{} · Code {}", self.sender, self.otp.code),
            subtitle: Some(format!("{} · Copy Code", self.app_name)),
            progress: None,
            accent_argb: Some(ACCENT_OTP_MINT),
            priority: 82,
            expires_in_secs: Some(30),
        }
    }
}

#[derive(Clone, Debug)]
struct ScanToken<'a> {
    raw: &'a str,
    lower: String,
    start: usize,
    end: usize,
}

/// Pure-Rust, regex-free 4–8 digit SMS / 2FA OTP extractor.
///
/// Catches verification codes such as:
/// - `Your verification code is 482910`
/// - `G-391042 is your Google verification code`
/// - `OTP: 817263`
/// - `Use 738-291 to sign in`
/// - `Apple ID Code: 604 918`
///
/// Strictly rejects false positives: currency/prices (`$1999`, `€4500`, `19.99`), calendar years
/// (`2025`, `2026`), dates (`2026-12-18`), times (`14:30`), phone numbers (`555-123-4567`),
/// order/invoice/tracking numbers (`Order #482910`), ZIP codes (`CA 94105`), card last-4
/// (`ending in 4821`), IPs/ports (`192.168.1.1:8080`), and unit values (`4096KB`, `1920px`).
pub fn extract_otp_code(text: &str) -> Option<OtpMatch> {
    if text.trim().len() < 4 {
        return None;
    }

    let tokens = tokenize_words(text);
    if tokens.is_empty() {
        return None;
    }

    let full_lower = text.to_ascii_lowercase();
    let message_has_otp_context = has_message_otp_context(&full_lower, &tokens);

    let mut best: Option<(u16, OtpMatch)> = None;

    for idx in 0..tokens.len() {
        let tok = &tokens[idx];

        // 1. Vendor-prefixed OTPs like `G-391042`, `FB-829104`, `WA-192837`.
        if let Some((prefix, digits)) = parse_vendor_prefixed_code(tok.raw) {
            if !is_negative_boundary(text, tok.start, tok.end)
                && !is_preceded_by_negative_word(&tokens, idx)
            {
                let score = 120u16 + length_bonus(digits.len());
                let cand = OtpMatch {
                    code: digits,
                    raw_token: tok.raw.to_owned(),
                    vendor_prefix: Some(prefix),
                    confidence: 98,
                };
                update_best(&mut best, score, cand);
            }
            continue;
        }

        // Everything else requires OTP / verification / auth context somewhere in the message.
        if !message_has_otp_context {
            continue;
        }

        // 2. Space-split 3+3 or 4+4 OTP (e.g. `Apple ID Code: 604 918`)
        if idx + 1 < tokens.len()
            && is_all_ascii_digits(tok.raw)
            && is_all_ascii_digits(tokens[idx + 1].raw)
            && ((tok.raw.len() == 3 && tokens[idx + 1].raw.len() == 3)
                || (tok.raw.len() == 4 && tokens[idx + 1].raw.len() == 4))
        {
            let between = &text[tok.end..tokens[idx + 1].start];
            let next_is_digits = tokens
                .get(idx + 2)
                .is_some_and(|t| is_all_ascii_digits(t.raw));
            if between == " "
                && !next_is_digits
                && !is_negative_boundary(text, tok.start, tokens[idx + 1].end)
                && !is_preceded_by_negative_word(&tokens, idx)
                && has_nearby_strong_otp_cue(&tokens, idx, 3)
            {
                let combined = format!("{}{}", tok.raw, tokens[idx + 1].raw);
                let raw = format!("{} {}", tok.raw, tokens[idx + 1].raw);
                let score = 95u16 + length_bonus(combined.len());
                let cand = OtpMatch {
                    code: combined,
                    raw_token: raw,
                    vendor_prefix: None,
                    confidence: 92,
                };
                update_best(&mut best, score, cand);
            }
        }

        // 3. Hyphen-split 3-3 or 4-4 OTP (e.g. `738-291`, `4821-9032`) — strictly excluding phone numbers/dates.
        if let Some(digits) = parse_hyphenated_otp(tok.raw) {
            if !is_negative_boundary(text, tok.start, tok.end)
                && !is_preceded_by_negative_word(&tokens, idx)
            {
                let near = nearby_otp_cue_score(&tokens, idx);
                if near > 0 {
                    let score = 88u16 + near + length_bonus(digits.len());
                    let cand = OtpMatch {
                        code: digits,
                        raw_token: tok.raw.to_owned(),
                        vendor_prefix: None,
                        confidence: score.min(97) as u8,
                    };
                    update_best(&mut best, score, cand);
                }
            }
            continue;
        }

        // 4. Plain 4–8 digit numeric token.
        if is_all_ascii_digits(tok.raw) && (4..=8).contains(&tok.raw.len()) {
            if is_negative_boundary(text, tok.start, tok.end) {
                continue;
            }
            if is_preceded_by_negative_word(&tokens, idx) {
                continue;
            }
            if is_followed_by_unit_word(&tokens, idx) {
                continue;
            }

            // Strict calendar-year guard for 4-digit numbers in 1900..=2099.
            if tok.raw.len() == 4 {
                if let Ok(val) = tok.raw.parse::<u32>() {
                    if (1900..=2099).contains(&val) {
                        // Only allow a year-shaped 4-digit OTP if an explicit strong cue is
                        // immediately adjacent (e.g. `OTP: 2025` or `PIN is 2024`).
                        if !has_immediate_strong_otp_cue(&tokens, idx) {
                            continue;
                        }
                    }
                }
            }

            let near = nearby_otp_cue_score(&tokens, idx);
            if near == 0 {
                continue;
            }
            let score = 70u16 + near + length_bonus(tok.raw.len());
            let cand = OtpMatch {
                code: tok.raw.to_owned(),
                raw_token: tok.raw.to_owned(),
                vendor_prefix: None,
                confidence: score.min(96) as u8,
            };
            update_best(&mut best, score, cand);
        }
    }

    best.map(|(_, m)| m)
}

fn update_best(best: &mut Option<(u16, OtpMatch)>, score: u16, cand: OtpMatch) {
    if best.as_ref().is_none_or(|(s, _)| score > *s) {
        *best = Some((score, cand));
    }
}

fn length_bonus(len: usize) -> u16 {
    match len {
        6 => 14,
        5 | 7 | 8 => 8,
        4 => 2,
        _ => 0,
    }
}

fn tokenize_words(text: &str) -> Vec<ScanToken<'_>> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && !is_token_byte(bytes[i]) {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        while i < bytes.len() && is_token_byte(bytes[i]) {
            i += 1;
        }
        let mut raw = &text[start..i];
        let mut s = start;
        let mut e = i;
        while raw.starts_with('-') {
            raw = &raw[1..];
            s += 1;
        }
        while raw.ends_with('-') {
            raw = &raw[..raw.len() - 1];
            e -= 1;
        }
        if !raw.is_empty() {
            out.push(ScanToken {
                raw,
                lower: raw.to_ascii_lowercase(),
                start: s,
                end: e,
            });
        }
    }
    out
}

const fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

fn is_all_ascii_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn parse_vendor_prefixed_code(raw: &str) -> Option<(String, String)> {
    let (prefix, rest) = raw.split_once('-')?;
    if !matches!(prefix, "G" | "FB" | "WA" | "C" | "V") {
        return None;
    }
    if is_all_ascii_digits(rest) && (4..=8).contains(&rest.len()) {
        Some((prefix.to_owned(), rest.to_owned()))
    } else {
        None
    }
}

fn parse_hyphenated_otp(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw.split('-').collect();
    // Reject 3+ groups (dates 2026-12-18 or phone numbers 555-123-4567).
    if parts.len() != 2 {
        return None;
    }
    let (a, b) = (parts[0], parts[1]);
    if !is_all_ascii_digits(a) || !is_all_ascii_digits(b) {
        return None;
    }
    if (a.len() == 3 && b.len() == 3) || (a.len() == 4 && b.len() == 4) {
        Some(format!("{a}{b}"))
    } else {
        None
    }
}

fn has_message_otp_context(full_lower: &str, tokens: &[ScanToken<'_>]) -> bool {
    if full_lower.contains("one-time")
        || full_lower.contains("one time")
        || full_lower.contains("sign in")
        || full_lower.contains("sign-in")
        || full_lower.contains("log in")
        || full_lower.contains("security code")
        || full_lower.contains("verification code")
        || full_lower.contains("confirmation code")
        || full_lower.contains("login code")
        || full_lower.contains("access code")
        || full_lower.contains("two-factor")
    {
        return true;
    }
    tokens.iter().any(|t| {
        matches!(
            t.lower.as_str(),
            "otp"
                | "code"
                | "passcode"
                | "verify"
                | "verification"
                | "2fa"
                | "mfa"
                | "pin"
                | "signin"
                | "login"
                | "auth"
                | "authenticate"
                | "authentication"
                | "token"
                | "confirm"
                | "confirmation"
        )
    })
}

fn is_negative_boundary(text: &str, start: usize, end: usize) -> bool {
    let before = &text[..start];
    let after = &text[end..];

    // Check immediate character(s) before token.
    if let Some(prev_ch) = before.chars().next_back() {
        if matches!(
            prev_ch,
            '$' | '€' | '£' | '¥' | '₹' | '#' | '+' | '.' | '/' | '@' | '_'
        ) {
            return true;
        }
        // Attached colon (`:8080`, `14:30`) vs keyword colon with space (`OTP: 817263`).
        if prev_ch == ':' {
            let before_colon = &before[..before.len() - 1];
            let prev_is_digit = before_colon
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_digit());
            if prev_is_digit
                || before_colon.ends_with("localhost")
                || before_colon.ends_with(".com")
                || before_colon.ends_with(".local")
            {
                return true;
            }
        }
        // Comma-formatted number (`1,250`)
        if prev_ch == ','
            && before[..before.len() - 1]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_digit())
        {
            return true;
        }
    }

    // Check immediate character(s) after token.
    if let Some(next_ch) = after.chars().next() {
        if matches!(next_ch, '%' | '/' | ':') {
            return true;
        }
        // Decimal point or IP dot (`19.99`, `192.168`) — allow sentence-ending period followed by space/EOF!
        if next_ch == '.'
            && after[1..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit() || c.is_ascii_alphabetic())
        {
            return true;
        }
        // Comma followed by 3 digits (`1,250`)
        if next_ch == ','
            && after[1..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
        {
            return true;
        }
        // Directly attached unit letters (`4096KB`, `1920px`, `2000ms`)
        if next_ch.is_ascii_alphabetic() {
            return true;
        }
    }

    false
}

fn is_preceded_by_negative_word(tokens: &[ScanToken<'_>], idx: usize) -> bool {
    let prev1 = idx.checked_sub(1).and_then(|i| tokens.get(i));
    let prev2 = idx.checked_sub(2).and_then(|i| tokens.get(i));

    if let Some(p1) = prev1 {
        if matches!(
            p1.lower.as_str(),
            "order"
                | "invoice"
                | "tracking"
                | "receipt"
                | "shipment"
                | "ticket"
                | "ref"
                | "reference"
                | "zip"
                | "postal"
                | "card"
                | "visa"
                | "mastercard"
                | "amex"
                | "room"
                | "suite"
                | "apt"
                | "port"
                | "ext"
                | "tel"
                | "phone"
                | "call"
                | "usd"
                | "eur"
                | "gbp"
                | "cad"
                | "aud"
                | "total"
                | "price"
                | "amount"
                | "charged"
                | "billed"
                | "balance"
                | "copyright"
                | "year"
                | "ca"
                | "ny"
                | "tx"
                | "fl"
                | "wa"
                | "jan"
                | "feb"
                | "mar"
                | "apr"
                | "may"
                | "jun"
                | "jul"
                | "aug"
                | "sep"
                | "oct"
                | "nov"
                | "dec"
        ) {
            return true;
        }
        // Two-word negative cues: `ending in 4821`, `last 4`, `order no 482910`, `in 2026`
        if p1.lower == "in" || p1.lower == "no" || p1.lower == "number" {
            if let Some(p2) = prev2 {
                if matches!(
                    p2.lower.as_str(),
                    "ending"
                        | "ends"
                        | "order"
                        | "invoice"
                        | "tracking"
                        | "receipt"
                        | "account"
                        | "card"
                        | "phone"
                        | "reference"
                ) {
                    return true;
                }
            }
        }
    }
    false
}

fn is_followed_by_unit_word(tokens: &[ScanToken<'_>], idx: usize) -> bool {
    let Some(next) = tokens.get(idx + 1) else {
        return false;
    };
    matches!(
        next.lower.as_str(),
        "usd"
            | "eur"
            | "gbp"
            | "dollars"
            | "euros"
            | "pounds"
            | "kb"
            | "mb"
            | "gb"
            | "tb"
            | "px"
            | "hz"
            | "hours"
            | "hrs"
            | "mins"
            | "minutes"
            | "seconds"
            | "days"
            | "items"
    )
}

fn is_strong_otp_cue(word: &str) -> bool {
    matches!(
        word,
        "otp" | "code" | "passcode" | "2fa" | "mfa" | "pin" | "token"
    )
}

fn is_medium_otp_cue(word: &str) -> bool {
    matches!(
        word,
        "verify"
            | "verification"
            | "confirm"
            | "confirmation"
            | "login"
            | "signin"
            | "sign-in"
            | "auth"
            | "authenticate"
            | "authentication"
            | "security"
            | "one-time"
    )
}

fn has_immediate_strong_otp_cue(tokens: &[ScanToken<'_>], idx: usize) -> bool {
    let start = idx.saturating_sub(2);
    tokens[start..idx]
        .iter()
        .any(|t| is_strong_otp_cue(&t.lower))
}

fn is_two_word_otp_cue(tokens: &[ScanToken<'_>], pos: usize) -> bool {
    let Some(curr) = tokens.get(pos) else {
        return false;
    };
    let Some(next) = tokens.get(pos + 1) else {
        return false;
    };
    matches!(
        (curr.lower.as_str(), next.lower.as_str()),
        ("sign", "in") | ("log", "in") | ("one", "time")
    )
}

fn has_nearby_strong_otp_cue(tokens: &[ScanToken<'_>], idx: usize, radius: usize) -> bool {
    let start = idx.saturating_sub(radius);
    let end = (idx + radius + 1).min(tokens.len());
    tokens[start..end].iter().enumerate().any(|(offset, t)| {
        let pos = start + offset;
        pos != idx
            && (is_strong_otp_cue(&t.lower)
                || is_medium_otp_cue(&t.lower)
                || is_two_word_otp_cue(tokens, pos))
    })
}

fn nearby_otp_cue_score(tokens: &[ScanToken<'_>], idx: usize) -> u16 {
    let mut best = 0u16;
    for (pos, tok) in tokens.iter().enumerate() {
        if pos == idx {
            continue;
        }
        let dist = pos.abs_diff(idx);
        if dist > 6 {
            continue;
        }
        let base = if is_strong_otp_cue(&tok.lower) {
            24u16
        } else if is_medium_otp_cue(&tok.lower) || is_two_word_otp_cue(tokens, pos) {
            14u16
        } else {
            0
        };
        if base > 0 {
            let proximity = base.saturating_sub((dist as u16) * 2);
            best = best.max(proximity);
        }
    }
    best
}

// ============================================================================
// Bidirectional Universal Clipboard Deduplication Engine
// ============================================================================

#[derive(Clone, Debug, Default)]
pub struct UniversalClipboardSync {
    recent_hashes: VecDeque<(u64, u64)>,
    last_received: Option<ClipboardSyncMessage>,
    last_sent: Option<ClipboardSyncMessage>,
}

impl UniversalClipboardSync {
    pub fn new() -> Self {
        Self::default()
    }

    fn prune(&mut self, now_ms: u64) {
        while let Some(&(_, ts)) = self.recent_hashes.front() {
            if now_ms.saturating_sub(ts) > CLIPBOARD_DEDUP_WINDOW_MS {
                self.recent_hashes.pop_front();
            } else {
                break;
            }
        }
    }

    fn is_duplicate(&mut self, hash: u64, now_ms: u64) -> bool {
        self.prune(now_ms);
        self.recent_hashes.iter().any(|&(h, _)| h == hash)
    }

    fn remember(&mut self, hash: u64, now_ms: u64) {
        self.prune(now_ms);
        if self.recent_hashes.len() >= MAX_CLIPBOARD_DEDUP_ENTRIES {
            self.recent_hashes.pop_front();
        }
        self.recent_hashes.push_back((hash, now_ms));
    }

    /// Accepts a clipboard payload from the phone, suppressing duplicates and returning a
    /// 1-second Dynamic Pill confirmation (`Copied from iPhone`) when applied.
    pub fn accept_remote(
        &mut self,
        msg: ClipboardSyncMessage,
        now_ms: u64,
        write_os_clipboard: bool,
    ) -> Option<LiveActivityFrame> {
        if msg.text.is_empty() || self.is_duplicate(msg.content_hash, now_ms) {
            return None;
        }
        self.remember(msg.content_hash, now_ms);
        if write_os_clipboard {
            let _ = copy_text_to_win32_clipboard(&msg.text);
        }
        let device = if msg.source_device.trim().is_empty() {
            "Phone".to_owned()
        } else {
            msg.source_device.clone()
        };
        let pill = LiveActivityFrame {
            id: "phone-clipboard-sync".to_owned(),
            title: format!("Copied from {device}"),
            subtitle: Some(truncate_preview(&msg.text, 48)),
            progress: None,
            accent_argb: Some(ACCENT_CONTINUITY_BLUE),
            priority: 68,
            expires_in_secs: Some(1),
        };
        self.last_received = Some(msg);
        Some(pill)
    }

    /// Prepares a local Windows clipboard copy to push to the paired phone, suppressing echo
    /// loops if the same hash was just received from the phone.
    pub fn prepare_local_push(
        &mut self,
        text: &str,
        pc_name: &str,
        target_device_model: &str,
        now_ms: u64,
    ) -> Option<(BridgeEnvelope, LiveActivityFrame)> {
        if text.is_empty() {
            return None;
        }
        let msg = ClipboardSyncMessage::from_text(SyncOrigin::Pc, text, pc_name, now_ms);
        if self.is_duplicate(msg.content_hash, now_ms) {
            return None;
        }
        self.remember(msg.content_hash, now_ms);
        self.last_sent = Some(msg.clone());
        let pill = LiveActivityFrame {
            id: "phone-clipboard-sync".to_owned(),
            title: format!("Sent to {target_device_model}"),
            subtitle: Some(truncate_preview(text, 48)),
            progress: None,
            accent_argb: Some(ACCENT_CONTINUITY_BLUE),
            priority: 64,
            expires_in_secs: Some(1),
        };
        Some((BridgeEnvelope::ClipboardSync(msg), pill))
    }

    pub fn last_received(&self) -> Option<&ClipboardSyncMessage> {
        self.last_received.as_ref()
    }

    pub fn last_sent(&self) -> Option<&ClipboardSyncMessage> {
        self.last_sent.as_ref()
    }
}

// ============================================================================
// mDNS `_glint._tcp.local.` Service Descriptor & Pure-Rust DNS-SD Encoder
// ============================================================================

/// Zero-cloud LAN discovery descriptor for `_glint._tcp.local.`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdnsServiceDescriptor {
    pub service_type: String,
    pub instance_name: String,
    pub host_target: String,
    pub port: u16,
    pub ipv4: Ipv4Addr,
    pub txt_records: Vec<(String, String)>,
}

impl MdnsServiceDescriptor {
    pub fn new(host_name: &str, port: u16, ipv4: Ipv4Addr, key_fingerprint_hex: &str) -> Self {
        let clean_host: String = host_name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .take(32)
            .collect();
        let host = if clean_host.is_empty() {
            "glint-pc".to_owned()
        } else {
            clean_host
        };
        let fp: String = key_fingerprint_hex.chars().take(16).collect();
        Self {
            service_type: MDNS_SERVICE_TYPE.to_owned(),
            instance_name: format!("{host}.{MDNS_SERVICE_TYPE}"),
            host_target: format!("{host}.local."),
            port,
            ipv4,
            txt_records: vec![
                ("ver".into(), BRIDGE_PROTOCOL_VERSION.to_string()),
                ("proto".into(), "xchacha20poly1305".into()),
                ("clip".into(), "1".into()),
                ("notif".into(), "1".into()),
                ("cam".into(), "1".into()),
                ("fp".into(), fp),
            ],
        }
    }

    /// Encodes DNS-SD TXT key=value pairs as length-prefixed RDATA bytes per RFC 6763.
    pub fn encode_txt_rdata(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (k, v) in &self.txt_records {
            let entry = format!("{k}={v}");
            let bytes = entry.as_bytes();
            let len = bytes.len().min(255);
            out.push(len as u8);
            out.extend_from_slice(&bytes[..len]);
        }
        if out.is_empty() {
            out.push(0);
        }
        out
    }

    /// Parses RFC 6763 length-prefixed TXT RDATA back into key-value pairs.
    pub fn parse_txt_rdata(rdata: &[u8]) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut i = 0usize;
        while i < rdata.len() {
            let len = rdata[i] as usize;
            i += 1;
            if len == 0 || i + len > rdata.len() {
                break;
            }
            let s = String::from_utf8_lossy(&rdata[i..i + len]);
            if let Some((k, v)) = s.split_once('=') {
                out.push((k.to_owned(), v.to_owned()));
            }
            i += len;
        }
        out
    }

    /// Encodes a complete RFC 6762 unsolicited mDNS response packet containing PTR, SRV, TXT,
    /// and A records ready for multicast transmission on `224.0.0.251:5353`.
    pub fn encode_mdns_announcement(&self, ttl_secs: u32) -> Vec<u8> {
        let mut pkt = Vec::with_capacity(256);
        // DNS Header (12 bytes): ID=0, Flags=0x8400 (Response + Authoritative), ANCOUNT=4
        pkt.extend_from_slice(&0u16.to_be_bytes());
        pkt.extend_from_slice(&0x8400u16.to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes()); // QDCOUNT
        pkt.extend_from_slice(&4u16.to_be_bytes()); // ANCOUNT (PTR + SRV + TXT + A)
        pkt.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
        pkt.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT

        // 1. PTR record: _glint._tcp.local. -> <instance>._glint._tcp.local.
        let mut ptr_rdata = Vec::new();
        encode_dns_name(&self.instance_name, &mut ptr_rdata);
        write_dns_rr(
            &mut pkt,
            &self.service_type,
            12,
            0x0001,
            ttl_secs,
            &ptr_rdata,
        );

        // 2. SRV record: <instance> -> priority=0, weight=0, port, target
        let mut srv_rdata = Vec::new();
        srv_rdata.extend_from_slice(&0u16.to_be_bytes());
        srv_rdata.extend_from_slice(&0u16.to_be_bytes());
        srv_rdata.extend_from_slice(&self.port.to_be_bytes());
        encode_dns_name(&self.host_target, &mut srv_rdata);
        write_dns_rr(
            &mut pkt,
            &self.instance_name,
            33,
            0x8001,
            ttl_secs,
            &srv_rdata,
        );

        // 3. TXT record
        let txt_rdata = self.encode_txt_rdata();
        write_dns_rr(
            &mut pkt,
            &self.instance_name,
            16,
            0x8001,
            ttl_secs,
            &txt_rdata,
        );

        // 4. A record: <host>.local. -> IPv4
        write_dns_rr(
            &mut pkt,
            &self.host_target,
            1,
            0x8001,
            ttl_secs,
            &self.ipv4.octets(),
        );

        pkt
    }
}

fn encode_dns_name(name: &str, out: &mut Vec<u8>) {
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() {
            continue;
        }
        let bytes = label.as_bytes();
        let len = bytes.len().min(63);
        out.push(len as u8);
        out.extend_from_slice(&bytes[..len]);
    }
    out.push(0);
}

fn write_dns_rr(out: &mut Vec<u8>, name: &str, rtype: u16, rclass: u16, ttl: u32, rdata: &[u8]) {
    encode_dns_name(name, out);
    out.extend_from_slice(&rtype.to_be_bytes());
    out.extend_from_slice(&rclass.to_be_bytes());
    out.extend_from_slice(&ttl.to_be_bytes());
    out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
    out.extend_from_slice(rdata);
}

// ============================================================================
// Phone Bridge 2.0 Controller & Responsive Panel Layout
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirroredNotificationRecord {
    pub notification: IncomingPhoneNotification,
    pub otp: Option<OtpMatch>,
    pub dismissed: bool,
}

/// Stateful controller for #12 Phone Bridge 2.0.
#[derive(Clone, Debug)]
pub struct PhoneBridgeV2 {
    browser_status: Option<(&'static str, bool)>,
    telemetry: Option<PairedDeviceTelemetry>,
    pub clipboard: UniversalClipboardSync,
    notifications: VecDeque<MirroredNotificationRecord>,
    active_otp_pill: Option<OtpNotificationPill>,
    active_clipboard_pill: Option<LiveActivityFrame>,
    pending_camera: Option<CameraRequestFrame>,
    last_camera_result: Option<CameraResultFrame>,
    queued_file_offers: Vec<PathBuf>,
    mdns: MdnsServiceDescriptor,
    next_cam_seq: u64,
}

impl Default for PhoneBridgeV2 {
    fn default() -> Self {
        Self::new()
    }
}

impl PhoneBridgeV2 {
    pub fn new() -> Self {
        let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "glint-pc".to_owned());
        Self {
            browser_status: None,
            telemetry: None,
            clipboard: UniversalClipboardSync::new(),
            notifications: VecDeque::with_capacity(MAX_MIRRORED_NOTIFICATIONS),
            active_otp_pill: None,
            active_clipboard_pill: None,
            pending_camera: None,
            last_camera_result: None,
            queued_file_offers: Vec::new(),
            mdns: MdnsServiceDescriptor::new(&host, 47_812, Ipv4Addr::new(127, 0, 0, 1), "glintv2"),
            next_cam_seq: 1,
        }
    }

    pub fn telemetry(&self) -> Option<&PairedDeviceTelemetry> {
        self.telemetry.as_ref()
    }

    pub fn is_paired_connected(&self) -> bool {
        self.browser_status.map_or_else(
            || self.telemetry.as_ref().is_some_and(|t| t.connected),
            |(_, online)| online,
        )
    }

    /// The local browser transport does not provide battery or signal
    /// telemetry. Keep its real connection state separate from those values.
    pub(crate) fn set_browser_status(&mut self, status: &'static str, online: bool) {
        self.browser_status = Some((status, online));
    }

    pub fn mdns_descriptor(&self) -> &MdnsServiceDescriptor {
        &self.mdns
    }

    pub fn configure_mdns(&mut self, host_name: &str, port: u16, ipv4: Ipv4Addr, fp_hex: &str) {
        self.mdns = MdnsServiceDescriptor::new(host_name, port, ipv4, fp_hex);
    }

    pub fn update_telemetry(&mut self, telemetry: PairedDeviceTelemetry) {
        self.telemetry = Some(telemetry);
    }

    pub fn disconnect(&mut self) {
        if let Some(t) = &mut self.telemetry {
            t.connected = false;
        }
    }

    pub fn notifications(&self) -> &VecDeque<MirroredNotificationRecord> {
        &self.notifications
    }

    pub fn active_otp_pill(&self) -> Option<&OtpNotificationPill> {
        self.active_otp_pill.as_ref()
    }

    pub fn active_clipboard_pill(&self) -> Option<&LiveActivityFrame> {
        self.active_clipboard_pill.as_ref()
    }

    pub fn pending_camera(&self) -> Option<&CameraRequestFrame> {
        self.pending_camera.as_ref()
    }

    pub fn last_camera_result(&self) -> Option<&CameraResultFrame> {
        self.last_camera_result.as_ref()
    }

    pub fn queued_file_offers(&self) -> &[PathBuf] {
        &self.queued_file_offers
    }

    /// Queues files from Glint Pocket (#8) or Quick Look (#10) for instant LAN phone transfer.
    pub fn queue_files_for_phone(&mut self, paths: Vec<PathBuf>) -> usize {
        let count = paths.len();
        self.queued_file_offers.extend(paths);
        count
    }

    /// Processes an incoming decrypted `BridgeEnvelope` from the paired phone.
    pub fn handle_incoming_envelope(
        &mut self,
        envelope: BridgeEnvelope,
        now_ms: u64,
        execute_win32: bool,
    ) -> Option<LiveActivityFrame> {
        match envelope {
            BridgeEnvelope::Telemetry(t) => {
                self.update_telemetry(t);
                None
            }
            BridgeEnvelope::ClipboardSync(msg) => {
                let pill = self.clipboard.accept_remote(msg, now_ms, execute_win32);
                if let Some(ref frame) = pill {
                    self.active_clipboard_pill = Some(frame.clone());
                }
                pill
            }
            BridgeEnvelope::NotificationMirror(notif) => self.ingest_notification(notif, now_ms),
            BridgeEnvelope::CameraResult(res) => {
                if self
                    .pending_camera
                    .as_ref()
                    .is_some_and(|req| req.request_id == res.request_id)
                {
                    self.pending_camera = None;
                }
                let frame = LiveActivityFrame {
                    id: "phone-continuity-camera".to_owned(),
                    title: "Scan Received from Phone".to_owned(),
                    subtitle: Some(format!("{}×{} · {}", res.width, res.height, res.mime)),
                    progress: Some(1.0),
                    accent_argb: Some(ACCENT_CAMERA_AMBER),
                    priority: 74,
                    expires_in_secs: Some(4),
                };
                self.last_camera_result = Some(res);
                Some(frame)
            }
            BridgeEnvelope::Heartbeat { .. }
            | BridgeEnvelope::NotificationReply { .. }
            | BridgeEnvelope::CameraRequest(_)
            | BridgeEnvelope::FileOffer { .. } => None,
        }
    }

    /// Ingests an incoming phone SMS/notification, runs the 2FA OTP extractor, and returns a
    /// `CopyCode` Dynamic Pill `LiveActivityFrame` if an OTP was detected.
    pub fn ingest_notification(
        &mut self,
        notification: IncomingPhoneNotification,
        now_ms: u64,
    ) -> Option<LiveActivityFrame> {
        let otp = extract_otp_code(&notification.body);
        let pill = otp.as_ref().map(|m| OtpNotificationPill {
            notification_id: notification.id.clone(),
            app_name: notification.app_name.clone(),
            sender: notification.sender.clone(),
            otp: m.clone(),
            action_label: format!("Copy Code {}", m.code),
            created_at_ms: now_ms,
        });

        if self.notifications.len() >= MAX_MIRRORED_NOTIFICATIONS {
            self.notifications.pop_back();
        }
        self.notifications.push_front(MirroredNotificationRecord {
            notification,
            otp,
            dismissed: false,
        });

        if let Some(p) = pill {
            let frame = p.to_live_activity();
            self.active_otp_pill = Some(p);
            Some(frame)
        } else {
            None
        }
    }

    /// Executes the 1-click `CopyCode` action on the active OTP pill.
    pub fn copy_active_otp(&mut self, execute_win32: bool) -> Result<String, String> {
        let code = self
            .active_otp_pill
            .as_ref()
            .map(|p| p.otp.code.clone())
            .ok_or_else(|| "no active OTP code pill".to_owned())?;
        if execute_win32 {
            copy_text_to_win32_clipboard(&code)?;
        }
        Ok(code)
    }

    /// Pushes local PC clipboard content to the paired phone with deduplication and 1s feedback.
    pub fn push_local_clipboard(
        &mut self,
        text: &str,
        now_ms: u64,
    ) -> Option<(BridgeEnvelope, LiveActivityFrame)> {
        let pc_name = self.mdns.host_target.trim_end_matches(".local.");
        let target_model = self
            .telemetry
            .as_ref()
            .map(|t| t.model.as_str())
            .unwrap_or("Phone");
        let (env, pill) = self
            .clipboard
            .prepare_local_push(text, pc_name, target_model, now_ms)?;
        self.active_clipboard_pill = Some(pill.clone());
        Some((env, pill))
    }

    /// Starts a Continuity Camera / Document Scan session and produces the outbound request frame.
    pub fn start_continuity_camera(
        &mut self,
        mode: ContinuityCameraMode,
        target_surface: impl Into<String>,
        now_ms: u64,
    ) -> (BridgeEnvelope, LiveActivityFrame) {
        let seq = self.next_cam_seq;
        self.next_cam_seq = self.next_cam_seq.saturating_add(1);
        let req = CameraRequestFrame {
            request_id: format!("cam-{seq}-{now_ms}"),
            mode,
            auto_deskew: matches!(
                mode,
                ContinuityCameraMode::DocumentScan
                    | ContinuityCameraMode::Receipt
                    | ContinuityCameraMode::Whiteboard
            ),
            target_surface: target_surface.into(),
            issued_at_ms: now_ms,
        };
        let model = self
            .telemetry
            .as_ref()
            .map(|t| t.model.as_str())
            .unwrap_or("Phone");
        let pill = LiveActivityFrame {
            id: "phone-continuity-camera".to_owned(),
            title: format!("Waiting for {model} Camera…"),
            subtitle: Some(format!("{mode:?} · Local LAN")),
            progress: None,
            accent_argb: Some(ACCENT_CAMERA_AMBER),
            priority: 74,
            expires_in_secs: Some(60),
        };
        self.pending_camera = Some(req.clone());
        (BridgeEnvelope::CameraRequest(req), pill)
    }

    pub fn layout(&self, metrics: &ResponsiveMetrics) -> PhoneBridgePanelLayout {
        PhoneBridgePanelLayout::compute(metrics)
    }

    pub fn summary(&self) -> String {
        if let Some((status, _)) = self.browser_status {
            return status.into();
        }
        match &self.telemetry {
            Some(t) if t.connected => format!(
                "{} · {} · {} ({})",
                t.model,
                t.battery_badge(),
                t.lan_quality.label(),
                t.encryption_label
            ),
            Some(t) => format!("{} offline · mDNS {}", t.model, self.mdns.service_type),
            None => format!("Ready to pair · mDNS {}", self.mdns.service_type),
        }
    }
}

/// Responsive layout for the Phone Bridge 2.0 Continuity Hub card inside Quick Settings.
#[derive(Clone, Debug, PartialEq)]
pub struct PhoneBridgePanelLayout {
    pub card: Box2,
    pub device_header: Box2,
    pub clipboard_strip: Box2,
    pub notifications_list: Box2,
    pub camera_action_bar: Box2,
    pub corner_radius: f32,
}

impl PhoneBridgePanelLayout {
    pub fn compute(metrics: &ResponsiveMetrics) -> Self {
        let card = metrics.dock_anchored_panel(
            metrics.popup_card_w,
            metrics.popup_card_max_h,
            metrics.viewport_w * 0.25,
        );
        let pad = 14.0;
        let inner_x = card.x + pad;
        let inner_w = (card.w - pad * 2.0).max(120.0);
        let header_h = 64.0;
        let clip_h = 52.0;
        let cam_h = 44.0;
        let gap = 8.0;

        let device_header = b(inner_x, card.y + pad, inner_w, header_h);
        let clipboard_strip = b(inner_x, device_header.y + header_h + gap, inner_w, clip_h);
        let camera_action_bar = b(
            inner_x,
            (card.y + card.h - pad - cam_h).max(clipboard_strip.y + clip_h),
            inner_w,
            cam_h,
        );
        let notif_y = clipboard_strip.y + clip_h + gap;
        let notif_h = (camera_action_bar.y - notif_y - gap).max(36.0);
        let notifications_list = b(inner_x, notif_y, inner_w, notif_h);

        Self {
            card,
            device_header,
            clipboard_strip,
            notifications_list,
            camera_action_bar,
            corner_radius: 22.0,
        }
    }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn truncate_preview(s: &str, max_chars: usize) -> String {
    let single_line: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = single_line.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        let head: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}
