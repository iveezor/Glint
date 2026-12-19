//! Feature #36: Native AI Quick Ask — BYOK Local Ollama / OpenAI / Anthropic / Gemini.
//!
//! Design pillars:
//! - Strictly opt-in (`enabled: false` by default!) with zero subscription lock-in and zero
//!   background threads when disabled.
//! - API keys are stored exclusively in Windows Credential Manager (`CredWriteW` / `CredReadW` /
//!   `CredDeleteW`) under `Glint/AI/<provider>` — never persisted in plaintext JSON.
//! - Pure native WinHTTP SSE / NDJSON streaming client covering Local Ollama
//!   (`http://localhost:11434/api/chat`), OpenAI, Anthropic Claude, and Google Gemini.
//! - Built-in Selection Quick Actions (`FixGrammar`, `MakeConcise`, `ExplainError`, `AskFreeform`)
//!   + responsive Nightfall popover layout geometry.

use crate::{
    paint::{b, Box2},
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{ffi::c_void, ptr};
use windows::{
    core::{w, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::ERROR_NOT_FOUND,
        Networking::WinHttp::*,
        Security::Credentials::{
            CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_FLAGS,
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
        },
    },
};

const MAX_CRED_SECRET_BYTES: usize = 4096;

/// Supported BYOK AI providers — zero cloud markup, 100% local Ollama supported out of the box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiProvider {
    #[default]
    Ollama,
    OpenAi,
    Anthropic,
    Gemini,
}

impl AiProvider {
    pub const ALL: [Self; 4] = [Self::Ollama, Self::OpenAi, Self::Anthropic, Self::Gemini];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Ollama => "ollama",
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama (Local)",
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic Claude",
            Self::Gemini => "Google Gemini",
        }
    }

    pub const fn default_model(self) -> &'static str {
        match self {
            Self::Ollama => "llama3.2",
            Self::OpenAi => "gpt-4o-mini",
            Self::Anthropic => "claude-3-5-sonnet-latest",
            Self::Gemini => "gemini-2.5-flash",
        }
    }

    pub const fn default_base_url(self) -> &'static str {
        match self {
            Self::Ollama => "http://localhost:11434",
            Self::OpenAi => "https://api.openai.com",
            Self::Anthropic => "https://api.anthropic.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
        }
    }

    pub const fn requires_api_key(self) -> bool {
        !matches!(self, Self::Ollama)
    }

    pub fn credential_target(self) -> String {
        format!("Glint/AI/{}", self.id())
    }

    pub fn from_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ollama" | "local" | "lmstudio" => Some(Self::Ollama),
            "openai" | "gpt" => Some(Self::OpenAi),
            "anthropic" | "claude" => Some(Self::Anthropic),
            "gemini" | "google" => Some(Self::Gemini),
            _ => None,
        }
    }
}

/// Built-in Selection Quick Actions triggered via hotkey or Command Palette Tab-to-Ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiQuickAction {
    FixGrammar,
    MakeConcise,
    ExplainError,
    AskFreeform,
}

impl AiQuickAction {
    pub const ALL: [Self; 4] = [
        Self::FixGrammar,
        Self::MakeConcise,
        Self::ExplainError,
        Self::AskFreeform,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::FixGrammar => "Fix Grammar",
            Self::MakeConcise => "Make Concise",
            Self::ExplainError => "Explain Error",
            Self::AskFreeform => "Ask AI",
        }
    }

    pub const fn system_prompt(self) -> &'static str {
        match self {
            Self::FixGrammar => {
                "Fix spelling, punctuation, and grammar while preserving tone and meaning. Return only the corrected text."
            }
            Self::MakeConcise => {
                "Rewrite the provided text to be crisp, clear, and concise without losing key facts. Return only the revised text."
            }
            Self::ExplainError => {
                "Explain the error or stack trace clearly in plain language and provide the most likely fix in short bullet points."
            }
            Self::AskFreeform => {
                "You are Glint Quick Ask, a concise, accurate native desktop assistant. Answer clearly in clean Markdown."
            }
        }
    }

    pub fn build_user_prompt(self, prompt: &str, selection: Option<&str>) -> String {
        match (self, selection.map(str::trim).filter(|s| !s.is_empty())) {
            (Self::FixGrammar, Some(sel)) => format!("Fix grammar:\n\n{sel}"),
            (Self::MakeConcise, Some(sel)) => format!("Make concise:\n\n{sel}"),
            (Self::ExplainError, Some(sel)) => {
                if prompt.trim().is_empty() {
                    format!("Explain this error and how to fix it:\n\n{sel}")
                } else {
                    format!("{}\n\nError:\n{sel}", prompt.trim())
                }
            }
            (_, Some(sel)) if !prompt.trim().is_empty() => {
                format!("{}\n\nContext:\n{sel}", prompt.trim())
            }
            (_, Some(sel)) => sel.to_owned(),
            (_, None) => prompt.trim().to_owned(),
        }
    }
}

// ============================================================================
// 1. Windows Credential Manager Secure Secret Store (`CredWriteW`/`CredReadW`)
// ============================================================================

/// Abstract secret storage allowing deterministic testing alongside real Windows Credential Manager.
pub trait SecretStore {
    fn write_secret(&self, target: &str, secret: &str) -> Result<(), String>;
    fn read_secret(&self, target: &str) -> Result<Option<String>, String>;
    fn delete_secret(&self, target: &str) -> Result<bool, String>;
}

/// RAII guard ensuring buffers allocated by `CredReadW` are always freed via `CredFree`.
struct CredGuard(*mut CREDENTIALW);

impl Drop for CredGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CredFree(self.0.cast()) };
        }
    }
}

/// Real Windows Credential Manager backend (`CredWriteW` / `CredReadW` / `CredDeleteW`).
#[derive(Clone, Copy, Debug, Default)]
pub struct WinCredSecretStore;

// Generic credentials entered via Credential Manager use UTF-16LE. Glint's
// own CredWriteW backend uses UTF-8. Reject embedded controls in either form.
fn decode_secret(bytes: &[u8]) -> Result<String, String> {
    let key = if bytes.contains(&0) && bytes.len().is_multiple_of(2) {
        let units: Vec<_> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        String::from_utf16(&units).map_err(|_| "Invalid credential encoding")?
    } else {
        String::from_utf8(bytes.to_vec()).map_err(|_| "Invalid credential encoding")?
    };
    let key = key.trim_end_matches('\0');
    if key.chars().any(char::is_control) {
        return Err("Invalid control character in API key".into());
    }
    Ok(key.to_owned())
}

impl SecretStore for WinCredSecretStore {
    fn write_secret(&self, target: &str, secret: &str) -> Result<(), String> {
        let clean_target = target.trim();
        if clean_target.is_empty() {
            return Err("credential target cannot be empty".into());
        }
        let secret_bytes = secret.as_bytes();
        if secret_bytes.len() > MAX_CRED_SECRET_BYTES {
            return Err("credential secret exceeds 4096-byte safety limit".into());
        }
        let mut target_wide: Vec<u16> = clean_target
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut user_wide: Vec<u16> = "GlintBYOK"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut blob = secret_bytes.to_vec();

        let cred = CREDENTIALW {
            Flags: CRED_FLAGS(0),
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target_wide.as_mut_ptr()),
            Comment: PWSTR::null(),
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
            UserName: PWSTR(user_wide.as_mut_ptr()),
        };

        let res = unsafe { CredWriteW(&cred, 0) };
        // Scrub local secret buffer before returning.
        for b in &mut blob {
            unsafe { ptr::write_volatile(b, 0) };
        }
        res.map_err(|e| format!("CredWriteW failed for `{clean_target}`: {e}"))
    }

    fn read_secret(&self, target: &str) -> Result<Option<String>, String> {
        let wide = HSTRING::from(target.trim());
        let mut last_err = None;
        for attempt in 0..3 {
            let mut cred_ptr: *mut CREDENTIALW = ptr::null_mut();
            match unsafe { CredReadW(&wide, CRED_TYPE_GENERIC, Some(0), &mut cred_ptr) } {
                Ok(()) => {
                    if cred_ptr.is_null() {
                        return Ok(None);
                    }
                    let guard = CredGuard(cred_ptr);
                    return unsafe {
                        let cred = &*guard.0;
                        if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
                            Ok(Some(String::new()))
                        } else {
                            let slice = std::slice::from_raw_parts(
                                cred.CredentialBlob,
                                cred.CredentialBlobSize as usize,
                            );
                            decode_secret(slice).map(Some)
                        }
                    };
                }
                Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => return Ok(None),
                Err(e) => {
                    last_err = Some(e);
                    if attempt < 2 {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
            }
        }
        Err(format!(
            "CredReadW failed for `{}`: {}",
            target.trim(),
            last_err
                .map(|e| e.to_string())
                .unwrap_or_else(|| "unknown error".into())
        ))
    }

    fn delete_secret(&self, target: &str) -> Result<bool, String> {
        let wide = HSTRING::from(target.trim());
        match unsafe { CredDeleteW(&wide, CRED_TYPE_GENERIC, Some(0)) } {
            Ok(()) => Ok(true),
            Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(false),
            Err(e) => Err(format!("CredDeleteW failed for `{}`: {e}", target.trim())),
        }
    }
}

// ============================================================================
// 2. Endpoint Builder & Incremental SSE / NDJSON Streaming Parser
// ============================================================================

/// Parsed HTTP target components prepared for WinHTTP transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
}

pub fn parse_http_url(url: &str) -> Result<ParsedUrl, String> {
    let trimmed = url.trim();
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("unsupported URL scheme: `{trimmed}`"));
    };
    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_owned()),
        None => (rest, "/".to_owned()),
    };
    if authority.is_empty() {
        return Err("URL missing host".into());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.contains(']') => {
            let port = p
                .parse::<u16>()
                .map_err(|_| format!("invalid URL port `{p}`"))?;
            (h.to_owned(), port)
        }
        _ => (authority.to_owned(), if https { 443 } else { 80 }),
    };
    Ok(ParsedUrl {
        https,
        host,
        port,
        path_and_query,
    })
}

/// Complete provider-specific HTTP request specification (headers + JSON body).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiRequestSpec {
    pub provider: AiProvider,
    pub url: ParsedUrl,
    pub headers: Vec<(String, String)>,
    pub body_json: String,
}

/// Builds the exact streaming HTTP request for Ollama, OpenAI, Anthropic, or Gemini.
pub fn build_request_spec(
    provider: AiProvider,
    base_url: &str,
    model: &str,
    api_key: Option<&str>,
    action: AiQuickAction,
    prompt: &str,
    selection: Option<&str>,
) -> Result<AiRequestSpec, String> {
    let clean_base = base_url.trim().trim_end_matches('/');
    let clean_model = if model.trim().is_empty() {
        provider.default_model()
    } else {
        model.trim()
    };
    if provider.requires_api_key() && api_key.map(str::trim).unwrap_or("").is_empty() {
        return Err(format!(
            "missing BYOK API key for {} in Windows Credential Manager (`{}`)",
            provider.display_name(),
            provider.credential_target()
        ));
    }

    let system_prompt = action.system_prompt();
    let user_prompt = action.build_user_prompt(prompt, selection);
    if user_prompt.is_empty() {
        return Err("prompt and selection cannot both be empty".into());
    }

    let mut headers = vec![
        ("Content-Type".to_owned(), "application/json".to_owned()),
        (
            "Accept".to_owned(),
            "text/event-stream, application/x-ndjson, application/json".to_owned(),
        ),
    ];

    let (full_url, body) = match provider {
        AiProvider::Ollama => (
            format!("{clean_base}/api/chat"),
            json!({
                "model": clean_model,
                "stream": true,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_prompt }
                ]
            }),
        ),
        AiProvider::OpenAi => {
            headers.push((
                "Authorization".to_owned(),
                format!("Bearer {}", api_key.unwrap_or("").trim()),
            ));
            (
                format!("{clean_base}/v1/chat/completions"),
                json!({
                    "model": clean_model,
                    "stream": true,
                    "messages": [
                        { "role": "system", "content": system_prompt },
                        { "role": "user", "content": user_prompt }
                    ]
                }),
            )
        }
        AiProvider::Anthropic => {
            headers.push((
                "x-api-key".to_owned(),
                api_key.unwrap_or("").trim().to_owned(),
            ));
            headers.push(("anthropic-version".to_owned(), "2023-06-01".to_owned()));
            (
                format!("{clean_base}/v1/messages"),
                json!({
                    "model": clean_model,
                    "max_tokens": 1024,
                    "stream": true,
                    "system": system_prompt,
                    "messages": [
                        { "role": "user", "content": user_prompt }
                    ]
                }),
            )
        }
        AiProvider::Gemini => {
            headers.push((
                "x-goog-api-key".to_owned(),
                api_key.unwrap_or("").trim().to_owned(),
            ));
            (
                format!("{clean_base}/v1beta/models/{clean_model}:streamGenerateContent?alt=sse"),
                json!({
                    "systemInstruction": { "parts": [{ "text": system_prompt }] },
                    "contents": [
                        { "role": "user", "parts": [{ "text": user_prompt }] }
                    ]
                }),
            )
        }
    };

    Ok(AiRequestSpec {
        provider,
        url: parse_http_url(&full_url)?,
        headers,
        body_json: body.to_string(),
    })
}

/// Incremental SSE / NDJSON token delta emitted during streaming.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamEvent {
    Delta(String),
    Done,
}

/// Stateful incremental SSE (`data: ...`) & Ollama NDJSON line parser handling split TCP reads.
pub struct SseStreamParser {
    provider: AiProvider,
    pending: Vec<u8>,
    finished: bool,
}

impl SseStreamParser {
    pub fn new(provider: AiProvider) -> Self {
        Self {
            provider,
            pending: Vec::new(),
            finished: false,
        }
    }

    pub fn push_bytes(&mut self, bytes: &[u8]) -> Vec<StreamEvent> {
        if self.finished {
            return Vec::new();
        }
        // A TCP boundary can split a UTF-8 scalar. Decode complete lines only.
        self.pending.extend_from_slice(bytes);
        let mut events = Vec::new();
        let mut offset = 0;
        while let Some(nl) = self.pending[offset..].iter().position(|&c| c == b'\n') {
            let line = String::from_utf8_lossy(&self.pending[offset..offset + nl]);
            offset += nl + 1;
            if let Some(ev) = self.parse_line(&line) {
                let is_done = matches!(ev, StreamEvent::Done);
                events.push(ev);
                if is_done {
                    self.finished = true;
                    break;
                }
            }
        }
        self.pending.drain(..offset);
        events
    }

    pub fn finish(&mut self) -> Vec<StreamEvent> {
        if self.finished {
            return Vec::new();
        }
        let mut events = Vec::new();
        let rem = String::from_utf8_lossy(&std::mem::take(&mut self.pending)).into_owned();
        if !rem.is_empty() {
            if let Some(ev) = self.parse_line(&rem) {
                events.push(ev);
            }
        }
        if !events.iter().any(|e| matches!(e, StreamEvent::Done)) {
            events.push(StreamEvent::Done);
        }
        self.finished = true;
        events
    }

    fn parse_line(&self, line: &str) -> Option<StreamEvent> {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') || trimmed.starts_with("event:") {
            return None;
        }
        let payload = trimmed
            .strip_prefix("data:")
            .map(str::trim)
            .unwrap_or(trimmed);
        if payload == "[DONE]" {
            return Some(StreamEvent::Done);
        }
        let val: Value = serde_json::from_str(payload).ok()?;
        match self.provider {
            AiProvider::Ollama => {
                if let Some(text) = val
                    .pointer("/message/content")
                    .or_else(|| val.get("response"))
                    .and_then(Value::as_str)
                {
                    if !text.is_empty() {
                        return Some(StreamEvent::Delta(text.to_owned()));
                    }
                }
                if val.get("done").and_then(Value::as_bool) == Some(true) {
                    return Some(StreamEvent::Done);
                }
                None
            }
            AiProvider::OpenAi => {
                if let Some(text) = val
                    .pointer("/choices/0/delta/content")
                    .or_else(|| val.pointer("/choices/0/message/content"))
                    .and_then(Value::as_str)
                {
                    if !text.is_empty() {
                        return Some(StreamEvent::Delta(text.to_owned()));
                    }
                }
                if val
                    .pointer("/choices/0/finish_reason")
                    .and_then(Value::as_str)
                    .is_some()
                {
                    return Some(StreamEvent::Done);
                }
                None
            }
            AiProvider::Anthropic => {
                let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
                if kind == "content_block_delta" {
                    if let Some(text) = val.pointer("/delta/text").and_then(Value::as_str) {
                        if !text.is_empty() {
                            return Some(StreamEvent::Delta(text.to_owned()));
                        }
                    }
                } else if kind == "message_stop" {
                    return Some(StreamEvent::Done);
                }
                None
            }
            AiProvider::Gemini => {
                if let Some(text) = val
                    .pointer("/candidates/0/content/parts/0/text")
                    .and_then(Value::as_str)
                {
                    if !text.is_empty() {
                        return Some(StreamEvent::Delta(text.to_owned()));
                    }
                }
                None
            }
        }
    }
}

struct HttpHandle(*mut c_void);

impl HttpHandle {
    fn open(p: *mut c_void) -> Option<Self> {
        (!p.is_null()).then_some(Self(p))
    }
}

impl Drop for HttpHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

/// Native WinHTTP SSE streaming client delivering token deltas to `on_event`.
/// Return `false` from `on_event` to cancel the stream immediately.
pub fn stream_chat_winhttp<F>(spec: &AiRequestSpec, on_event: F) -> Result<String, String>
where
    F: FnMut(&StreamEvent) -> bool,
{
    stream_cancellable(spec, || false, on_event)
}

pub(crate) fn stream_cancellable(
    spec: &AiRequestSpec,
    stopped: impl Fn() -> bool,
    mut on_event: impl FnMut(&StreamEvent) -> bool,
) -> Result<String, String> {
    if stopped() {
        return Err("Cancelled".into());
    }
    unsafe {
        let session = HttpHandle::open(WinHttpOpen(
            w!("GlintAiAsk/1.0"),
            if spec.provider == AiProvider::Ollama {
                WINHTTP_ACCESS_TYPE_NO_PROXY
            } else {
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
            },
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))
        .ok_or_else(|| "WinHttpOpen failed".to_owned())?;

        if spec.url.https {
            let tls = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
            let _ = WinHttpSetOption(
                Some(session.0),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                Some(&tls.to_ne_bytes()),
            );
        }
        WinHttpSetTimeouts(session.0, 5000, 8000, 15000, 60000)
            .map_err(|e| format!("WinHttpSetTimeouts: {e}"))?;

        let host_w = HSTRING::from(spec.url.host.as_str());
        let conn = HttpHandle::open(WinHttpConnect(session.0, &host_w, spec.url.port, 0))
            .ok_or_else(|| format!("WinHttpConnect failed for {}", spec.url.host))?;

        let path_w = HSTRING::from(spec.url.path_and_query.as_str());
        let flags = if spec.url.https {
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH
        } else {
            WINHTTP_FLAG_REFRESH
        };
        let req = HttpHandle::open(WinHttpOpenRequest(
            conn.0,
            w!("POST"),
            &path_w,
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            flags,
        ))
        .ok_or_else(|| "WinHttpOpenRequest failed".to_owned())?;

        let disable =
            WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION | WINHTTP_DISABLE_REDIRECTS;
        WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&disable.to_ne_bytes()),
        )
        .map_err(|e| format!("WinHttpSetOption: {e}"))?;

        let mut header_block = String::new();
        for (k, v) in &spec.headers {
            header_block.push_str(k);
            header_block.push_str(": ");
            header_block.push_str(v);
            header_block.push_str("\r\n");
        }
        if !header_block.is_empty() {
            let hdr_slice: Vec<u16> = header_block.encode_utf16().collect();
            WinHttpAddRequestHeaders(
                req.0,
                &hdr_slice,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            )
            .map_err(|e| format!("WinHttpAddRequestHeaders: {e}"))?;
        }

        let body_bytes = spec.body_json.as_bytes();
        if stopped() {
            return Err("Cancelled".into());
        }
        WinHttpSendRequest(
            req.0,
            None,
            Some(body_bytes.as_ptr().cast()),
            body_bytes.len() as u32,
            body_bytes.len() as u32,
            0,
        )
        .map_err(|e| format!("WinHttpSendRequest: {e}"))?;
        WinHttpReceiveResponse(req.0, ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse: {e}"))?;

        let mut status = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(ptr::addr_of_mut!(status).cast()),
            &mut len,
            ptr::null_mut(),
        )
        .map_err(|e| format!("WinHttpQueryHeaders: {e}"))?;
        if !(200..300).contains(&status) {
            return Err(format!(
                "{} returned HTTP status {status}",
                spec.provider.display_name()
            ));
        }

        let mut parser = SseStreamParser::new(spec.provider);
        let mut full_text = String::new();
        let mut chunk = [0u8; 4096];
        let mut received = 0usize;
        loop {
            if stopped() {
                return Err("Cancelled".into());
            }
            let mut read = 0u32;
            WinHttpReadData(
                req.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            )
            .map_err(|e| format!("WinHttpReadData: {e}"))?;
            if read == 0 {
                break;
            }
            received += read as usize;
            if received > 4 * 1024 * 1024 {
                return Err("Response exceeds the stream limit".into());
            }
            for ev in parser.push_bytes(&chunk[..read as usize]) {
                if let StreamEvent::Delta(d) = &ev {
                    full_text.push_str(d);
                }
                if stopped() || !on_event(&ev) {
                    return Err("Stream stopped".into());
                }
            }
            if parser.finished {
                break;
            }
        }
        for ev in parser.finish() {
            if let StreamEvent::Delta(d) = &ev {
                full_text.push_str(d);
            }
            if stopped() || !on_event(&ev) {
                return Err("Stream stopped".into());
            }
        }
        if full_text.trim().is_empty() {
            return Err("The provider returned no answer".into());
        }
        Ok(full_text)
    }
}

// ============================================================================
// 3. Opt-In Configuration, Controller & Responsive Nightfall Popover Layout
// ============================================================================

/// Opt-in configuration (NEVER contains API keys; secrets live solely in Windows Credential Manager).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiAskConfig {
    /// Strictly `false` by default — zero AI overhead or UI presence unless user opts in.
    pub enabled: bool,
    pub provider: AiProvider,
    pub model: String,
    pub base_url: String,
}

impl Default for AiAskConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: AiProvider::Ollama,
            model: AiProvider::Ollama.default_model().to_owned(),
            base_url: AiProvider::Ollama.default_base_url().to_owned(),
        }
    }
}

/// Nightfall AI Quick Ask popover layout strictly clamped inside viewport and disjoint from dock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AiPopoverLayout {
    pub card: Box2,
    pub header: Box2,
    pub response_body: Box2,
    pub action_replace: Box2,
    pub action_copy: Box2,
    pub action_dismiss: Box2,
    pub radius: f32,
}

impl AiPopoverLayout {
    pub fn compute(metrics: &ResponsiveMetrics) -> Self {
        let card = metrics.centered_overlay(560.0, 380.0);
        let pad = 16.0;
        let inner_w = (card.w - 2.0 * pad).max(120.0);
        let header_h = 36.0;
        let footer_h = 34.0;
        let header = b(card.x + pad, card.y + pad, inner_w, header_h);
        let footer_y = (card.y + card.h - pad - footer_h).max(header.y + header.h + 8.0);
        let body_y = header.y + header.h + 10.0;
        let body_h = (footer_y - body_y - 10.0).max(40.0);
        let response_body = b(card.x + pad, body_y, inner_w, body_h);

        let gap = 8.0;
        let btn_w = ((inner_w - 2.0 * gap) / 3.0).max(48.0);
        let action_replace = b(card.x + pad, footer_y, btn_w, footer_h);
        let action_copy = b(action_replace.x + btn_w + gap, footer_y, btn_w, footer_h);
        let action_dismiss = b(action_copy.x + btn_w + gap, footer_y, btn_w, footer_h);

        Self {
            card,
            header,
            response_body,
            action_replace,
            action_copy,
            action_dismiss,
            radius: 22.0,
        }
    }
}

/// Stateful controller for Feature #36 Native AI Quick Ask.
#[derive(Default)]
pub struct AiAskController {
    pub config: AiAskConfig,
    pub popover_open: bool,
    pub active_action: Option<AiQuickAction>,
    pub last_prompt: String,
    pub last_selection: Option<String>,
    pub streamed_response: String,
    pub streaming: bool,
    pub last_error: Option<String>,
}

impl AiAskController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.config.enabled = enabled;
        if !enabled {
            self.popover_open = false;
            self.streaming = false;
            self.last_prompt.clear();
            self.last_selection = None;
            self.streamed_response.clear();
            self.last_error = None;
        }
    }

    pub fn select_provider(
        &mut self,
        provider: AiProvider,
        model: Option<String>,
        base_url: Option<String>,
    ) {
        self.config.provider = provider;
        self.config.model = model
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| provider.default_model().to_owned());
        self.config.base_url = base_url
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| provider.default_base_url().to_owned());
    }

    pub fn save_api_key(
        &self,
        store: &dyn SecretStore,
        provider: AiProvider,
        key: &str,
    ) -> Result<(), String> {
        store.write_secret(&provider.credential_target(), key)
    }

    pub fn has_api_key(&self, store: &dyn SecretStore, provider: AiProvider) -> bool {
        if !provider.requires_api_key() {
            return true;
        }
        store
            .read_secret(&provider.credential_target())
            .ok()
            .flatten()
            .is_some_and(|s| !s.trim().is_empty())
    }

    pub fn delete_api_key(
        &self,
        store: &dyn SecretStore,
        provider: AiProvider,
    ) -> Result<bool, String> {
        store.delete_secret(&provider.credential_target())
    }

    /// Prepares a validated request spec; strictly rejects if AI Quick Ask has not been opted in.
    pub fn prepare_ask(
        &mut self,
        store: &dyn SecretStore,
        action: AiQuickAction,
        prompt: &str,
        selection: Option<&str>,
    ) -> Result<AiRequestSpec, String> {
        if !self.config.enabled {
            return Err(
                "AI Quick Ask (#36) is disabled by default; opt in via Settings first".into(),
            );
        }
        let api_key = if self.config.provider.requires_api_key() {
            store.read_secret(&self.config.provider.credential_target())?
        } else {
            None
        };
        let spec = build_request_spec(
            self.config.provider,
            &self.config.base_url,
            &self.config.model,
            api_key.as_deref(),
            action,
            prompt,
            selection,
        )?;
        self.popover_open = true;
        self.active_action = Some(action);
        self.last_prompt = prompt.to_owned();
        self.last_selection = selection.map(str::to_owned);
        self.streamed_response.clear();
        self.last_error = None;
        Ok(spec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn credential_formats_and_fragmented_unicode() {
        let bytes: Vec<u8> = "sk-test"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(decode_secret(&bytes).unwrap(), "sk-test");
        assert_eq!(decode_secret(b"sk-test").unwrap(), "sk-test");
        assert!(decode_secret(b"key\r\nHeader").is_err());
        let mut p = SseStreamParser::new(AiProvider::Ollama);
        let events: Vec<_> = "{\"message\":{\"content\":\"☕🥐\"}}\n"
            .as_bytes()
            .chunks(1)
            .flat_map(|b| p.push_bytes(b))
            .collect();
        assert_eq!(events, vec![StreamEvent::Delta("☕🥐".into())]);
    }

    #[derive(Default)]
    struct MockSecretStore {
        entries: Mutex<std::collections::HashMap<String, String>>,
    }

    impl SecretStore for MockSecretStore {
        fn write_secret(&self, target: &str, secret: &str) -> Result<(), String> {
            self.entries
                .lock()
                .unwrap()
                .insert(target.to_owned(), secret.to_owned());
            Ok(())
        }
        fn read_secret(&self, target: &str) -> Result<Option<String>, String> {
            Ok(self.entries.lock().unwrap().get(target).cloned())
        }
        fn delete_secret(&self, target: &str) -> Result<bool, String> {
            Ok(self.entries.lock().unwrap().remove(target).is_some())
        }
    }

    #[test]
    fn cancelled_mock_request_stops_before_transport() {
        let store = MockSecretStore::default();
        let mut ctrl = AiAskController::new();
        ctrl.set_enabled(true);
        let spec = ctrl
            .prepare_ask(
                &store,
                AiQuickAction::AskFreeform,
                "summarize",
                Some("pasted selection"),
            )
            .unwrap();
        assert!(spec.body_json.contains("pasted selection"));
        assert_eq!(
            stream_cancellable(&spec, || true, |_| panic!("unexpected event")),
            Err("Cancelled".into())
        );
        ctrl.set_enabled(false);
        assert!(ctrl.last_selection.is_none() && ctrl.last_prompt.is_empty());
    }

    #[test]
    fn ai_quick_ask_is_strictly_opt_in_and_builds_all_four_provider_requests() {
        let store = MockSecretStore::default();
        let mut ctrl = AiAskController::new();
        assert!(!ctrl.is_enabled(), "AI Quick Ask must default to disabled");
        assert!(ctrl
            .prepare_ask(&store, AiQuickAction::FixGrammar, "", Some("helo wrld"))
            .is_err());

        ctrl.set_enabled(true);
        // Ollama works with zero API key on localhost:11434
        let ollama = ctrl
            .prepare_ask(&store, AiQuickAction::FixGrammar, "", Some("helo wrld"))
            .unwrap();
        assert_eq!(ollama.url.host, "localhost");
        assert_eq!(ollama.url.port, 11434);
        assert_eq!(ollama.url.path_and_query, "/api/chat");

        // OpenAI requires BYOK key stored via SecretStore
        ctrl.select_provider(AiProvider::OpenAi, None, None);
        assert!(ctrl
            .prepare_ask(
                &store,
                AiQuickAction::MakeConcise,
                "",
                Some("very long text")
            )
            .is_err());
        ctrl.save_api_key(&store, AiProvider::OpenAi, "sk-test-key")
            .unwrap();
        let openai = ctrl
            .prepare_ask(
                &store,
                AiQuickAction::MakeConcise,
                "",
                Some("very long text"),
            )
            .unwrap();
        assert!(openai.url.https);
        assert!(openai
            .headers
            .iter()
            .any(|(k, v)| k == "Authorization" && v == "Bearer sk-test-key"));

        // Anthropic & Gemini
        ctrl.select_provider(AiProvider::Anthropic, None, None);
        ctrl.save_api_key(&store, AiProvider::Anthropic, "ant-key")
            .unwrap();
        let claude = ctrl
            .prepare_ask(
                &store,
                AiQuickAction::ExplainError,
                "",
                Some("E0382 borrow after move"),
            )
            .unwrap();
        assert_eq!(claude.url.path_and_query, "/v1/messages");
        assert!(claude
            .headers
            .iter()
            .any(|(k, v)| k == "x-api-key" && v == "ant-key"));

        ctrl.select_provider(AiProvider::Gemini, None, None);
        ctrl.save_api_key(&store, AiProvider::Gemini, "gem-key")
            .unwrap();
        let gemini = ctrl
            .prepare_ask(
                &store,
                AiQuickAction::AskFreeform,
                "Summarize Rust traits",
                None,
            )
            .unwrap();
        assert!(gemini
            .url
            .path_and_query
            .contains(":streamGenerateContent?alt=sse"));
        assert!(gemini
            .headers
            .iter()
            .any(|(k, v)| k == "x-goog-api-key" && v == "gem-key"));
    }

    #[test]
    fn sse_and_ndjson_parsers_handle_split_chunks_across_all_providers() {
        // OpenAI SSE split across chunks
        let mut p = SseStreamParser::new(AiProvider::OpenAi);
        let e1 = p.push_bytes(b"data: {\"choices\":[{\"delta\":{\"content\":\"Hel");
        assert!(e1.is_empty());
        let e2 = p.push_bytes(b"lo \"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"world\"}}]}\n\ndata: [DONE]\n");
        assert_eq!(
            e2,
            vec![
                StreamEvent::Delta("Hello ".into()),
                StreamEvent::Delta("world".into()),
                StreamEvent::Done,
            ]
        );

        // Ollama NDJSON
        let mut po = SseStreamParser::new(AiProvider::Ollama);
        let eo = po.push_bytes(
            b"{\"message\":{\"content\":\"Local \"},\"done\":false}\n{\"message\":{\"content\":\"AI\"},\"done\":false}\n{\"done\":true}\n",
        );
        assert_eq!(
            eo,
            vec![
                StreamEvent::Delta("Local ".into()),
                StreamEvent::Delta("AI".into()),
                StreamEvent::Done,
            ]
        );

        // Anthropic SSE
        let mut pa = SseStreamParser::new(AiProvider::Anthropic);
        let ea = pa.push_bytes(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Crisp\"}}\n\ndata: {\"type\":\"message_stop\"}\n",
        );
        assert_eq!(
            ea,
            vec![StreamEvent::Delta("Crisp".into()), StreamEvent::Done]
        );

        // Gemini SSE
        let mut pg = SseStreamParser::new(AiProvider::Gemini);
        let eg = pg.push_bytes(
            b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Glint\"}]}}]}\n",
        );
        assert_eq!(eg, vec![StreamEvent::Delta("Glint".into())]);
    }

    #[test]
    fn windows_credential_manager_ephemeral_round_trip() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let target = format!(
            "Glint/Test/AiAsk/{}/{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        );
        let store = WinCredSecretStore;
        store
            .write_secret(&target, "ephemeral-byok-secret-123")
            .unwrap();
        let read_back = store.read_secret(&target).unwrap();
        let deleted = store.delete_secret(&target).unwrap();
        assert_eq!(read_back.as_deref(), Some("ephemeral-byok-secret-123"));
        assert!(deleted);
        assert_eq!(store.read_secret(&target).unwrap(), None);
    }
}
