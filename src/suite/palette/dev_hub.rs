//! Feature #35: Developer Command Hub & Local Port / Docker / WSL / Git Inspector.
//!
//! Pure native Rust + Win32 implementation:
//! - Live localhost TCP port scanner via Win32 `GetExtendedTcpTable(TCP_TABLE_OWNER_PID_LISTENER)`
//!   for IPv4 (`AF_INET`) and IPv6 (`AF_INET6`) mapped directly to real PIDs & process names
//!   (`QueryFullProcessImageNameW` + ToolHelp32 fallback) in `<2ms` with zero `netstat.exe` spawn.
//! - Safe `open_in_browser`, `copy_url`, `kill_pid` (protecting PID 0, PID 4 System, and self),
//!   and `kill_listening_port` helpers.
//! - Native Win32 Named Pipe HTTP/1.1 client for Docker Engine (`\\.\pipe\docker_engine`)
//!   listing/starting/stopping containers & reading multiplexed tail logs.
//! - Zero-spawn WSL2 distro probe reading `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss`
//!   plus UTF-16LE `wsl --list --verbose` parser.
//! - Pure-Rust `.git/HEAD` & `.git/worktrees` inspector.
//! - Zero-latency inline dev utilities: RFC 4122 `uuid` v4, `jwt` header/payload Base64URL
//!   decoder, `base64` encode/decode, `epoch` Unix <-> ISO-8601 UTC, and pure-Rust FIPS 180-4
//!   `sha256`.

use crate::{
    paint::{b, Box2},
    suite::palette::evaluators::{epoch_secs_to_civil, EvalAnswer, EvalKind},
    theme_studio::ResponsiveMetrics,
};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    mem::size_of,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
    ptr,
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    core::{HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::{
            CloseHandle, GlobalFree, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS,
            ERROR_PIPE_BUSY, ERROR_SUCCESS, HANDLE, HGLOBAL, INVALID_HANDLE_VALUE,
        },
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCP6TABLE_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
            TCP_TABLE_OWNER_PID_LISTENER,
        },
        Networking::WinSock::{AF_INET, AF_INET6},
        Storage::FileSystem::{
            CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL,
            FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING,
        },
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                TH32CS_SNAPPROCESS,
            },
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
            Pipes::WaitNamedPipeW,
            Registry::{
                RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY,
                HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_SZ, REG_VALUE_TYPE,
            },
            Threading::{
                OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
            },
        },
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    },
};

pub const DOCKER_ENGINE_PIPE: &str = r"\\.\pipe\docker_engine";
const CF_UNICODETEXT_FMT: u32 = 13;
const MAX_DOCKER_HTTP_BYTES: usize = 512 * 1024;

/// RAII wrapper ensuring Win32 kernel `HANDLE`s always close cleanly on drop.
struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn open(h: HANDLE) -> Option<Self> {
        if h == INVALID_HANDLE_VALUE || h.is_invalid() {
            None
        } else {
            Some(Self(h))
        }
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// RAII wrapper ensuring Win32 registry `HKEY`s always close cleanly on drop.
struct OwnedRegKey(HKEY);

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

/// RAII wrapper closing the Win32 clipboard on drop.
struct ClipboardGuard;

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

/// RAII wrapper freeing an `HGLOBAL` allocation unless ownership is transferred to Windows.
struct GlobalMemGuard(Option<HGLOBAL>);

impl GlobalMemGuard {
    fn new(h: HGLOBAL) -> Self {
        Self(Some(h))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for GlobalMemGuard {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            unsafe {
                let _ = GlobalFree(Some(h));
            }
        }
    }
}

/// RAII wrapper unlocking a locked `HGLOBAL` block on drop.
struct GlobalLockGuard(HGLOBAL);

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = GlobalUnlock(self.0);
        }
    }
}

// ============================================================================
// 1. Live Localhost TCP Port Scanner (`GetExtendedTcpTable`)
// ============================================================================

/// A live listening TCP socket mapped to its owning Windows process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListeningPort {
    pub port: u16,
    pub bind_addr: String,
    pub is_ipv6: bool,
    pub pid: u32,
    pub process_name: String,
    pub framework_hint: String,
    pub is_localhost_accessible: bool,
}

impl ListeningPort {
    pub fn url(&self) -> String {
        format!("http://localhost:{}", self.port)
    }

    pub fn display_label(&self) -> String {
        if self.framework_hint.is_empty() {
            format!(":{} {}", self.port, self.process_name)
        } else {
            format!(
                ":{} {} ({})",
                self.port, self.framework_hint, self.process_name
            )
        }
    }
}

/// Enumerates live listening TCP ports via Win32 `GetExtendedTcpTable(TCP_TABLE_OWNER_PID_LISTENER)`.
pub fn list_listening_tcp_ports() -> Vec<ListeningPort> {
    let mut raw_rows: Vec<(u16, IpAddr, u32)> = Vec::new();
    collect_tcp4_listeners(&mut raw_rows);
    collect_tcp6_listeners(&mut raw_rows);

    let fallback_names = snapshot_process_names();
    let mut pid_name_cache: HashMap<u32, String> = HashMap::new();
    let mut dedup: BTreeMap<(u16, u32), ListeningPort> = BTreeMap::new();

    for (port, ip, pid) in raw_rows {
        let is_localhost_accessible = match ip {
            IpAddr::V4(v4) => v4.is_loopback() || v4.is_unspecified(),
            IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified(),
        };
        let process_name = pid_name_cache
            .entry(pid)
            .or_insert_with(|| resolve_pid_name(pid, &fallback_names))
            .clone();
        let framework_hint = infer_dev_framework(port, &process_name).to_owned();
        let entry = ListeningPort {
            port,
            bind_addr: ip.to_string(),
            is_ipv6: ip.is_ipv6(),
            pid,
            process_name,
            framework_hint,
            is_localhost_accessible,
        };
        // Prefer IPv4 / localhost-accessible entry if dual-stack binds the same (port, pid).
        dedup
            .entry((port, pid))
            .and_modify(|existing| {
                if (!existing.is_localhost_accessible && entry.is_localhost_accessible)
                    || (existing.is_localhost_accessible == entry.is_localhost_accessible
                        && existing.is_ipv6
                        && !entry.is_ipv6)
                {
                    *existing = entry.clone();
                }
            })
            .or_insert(entry);
    }

    let mut ports: Vec<ListeningPort> = dedup.into_values().collect();
    ports.sort_by(|a, b| {
        b.is_localhost_accessible
            .cmp(&a.is_localhost_accessible)
            .then_with(|| a.port.cmp(&b.port))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    ports
}

fn collect_tcp4_listeners(out: &mut Vec<(u16, IpAddr, u32)>) {
    let mut size = 0u32;
    let first = unsafe {
        GetExtendedTcpTable(
            None,
            &mut size,
            true,
            u32::from(AF_INET.0),
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if first != ERROR_INSUFFICIENT_BUFFER.0 && first != ERROR_SUCCESS.0 {
        return;
    }
    if size < size_of::<MIB_TCPTABLE_OWNER_PID>() as u32 {
        return;
    }
    let mut buf = vec![0u8; size as usize + 1024];
    let mut actual_size = buf.len() as u32;
    let status = unsafe {
        GetExtendedTcpTable(
            Some(buf.as_mut_ptr().cast()),
            &mut actual_size,
            true,
            u32::from(AF_INET.0),
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if status != ERROR_SUCCESS.0 {
        return;
    }
    let table_ptr = buf.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>();
    let count = unsafe { ptr::addr_of!((*table_ptr).dwNumEntries).read_unaligned() } as usize;
    let rows_base = unsafe { ptr::addr_of!((*table_ptr).table) }
        .cast::<windows::Win32::NetworkManagement::IpHelper::MIB_TCPROW_OWNER_PID>();
    let max_fit = (buf.len().saturating_sub(4))
        / size_of::<windows::Win32::NetworkManagement::IpHelper::MIB_TCPROW_OWNER_PID>();
    for i in 0..count.min(max_fit) {
        let row = unsafe { ptr::read_unaligned(rows_base.add(i)) };
        let port = u16::from_be(row.dwLocalPort as u16);
        let ip = IpAddr::V4(Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes()));
        out.push((port, ip, row.dwOwningPid));
    }
}

fn collect_tcp6_listeners(out: &mut Vec<(u16, IpAddr, u32)>) {
    let mut size = 0u32;
    let first = unsafe {
        GetExtendedTcpTable(
            None,
            &mut size,
            true,
            u32::from(AF_INET6.0),
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if first != ERROR_INSUFFICIENT_BUFFER.0 && first != ERROR_SUCCESS.0 {
        return;
    }
    if size < size_of::<MIB_TCP6TABLE_OWNER_PID>() as u32 {
        return;
    }
    let mut buf = vec![0u8; size as usize + 1024];
    let mut actual_size = buf.len() as u32;
    let status = unsafe {
        GetExtendedTcpTable(
            Some(buf.as_mut_ptr().cast()),
            &mut actual_size,
            true,
            u32::from(AF_INET6.0),
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if status != ERROR_SUCCESS.0 {
        return;
    }
    let table_ptr = buf.as_ptr().cast::<MIB_TCP6TABLE_OWNER_PID>();
    let count = unsafe { ptr::addr_of!((*table_ptr).dwNumEntries).read_unaligned() } as usize;
    let rows_base = unsafe { ptr::addr_of!((*table_ptr).table) }
        .cast::<windows::Win32::NetworkManagement::IpHelper::MIB_TCP6ROW_OWNER_PID>();
    let max_fit = (buf.len().saturating_sub(4))
        / size_of::<windows::Win32::NetworkManagement::IpHelper::MIB_TCP6ROW_OWNER_PID>();
    for i in 0..count.min(max_fit) {
        let row = unsafe { ptr::read_unaligned(rows_base.add(i)) };
        let port = u16::from_be(row.dwLocalPort as u16);
        let ip = IpAddr::V6(Ipv6Addr::from(row.ucLocalAddr));
        out.push((port, ip, row.dwOwningPid));
    }
}

fn resolve_pid_name(pid: u32, fallback: &HashMap<u32, String>) -> String {
    if pid == 0 {
        return "System Idle".into();
    }
    if pid == 4 {
        return "System".into();
    }
    if let Ok(raw_handle) = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        if let Some(handle) = OwnedHandle::open(raw_handle) {
            let mut buf = [0u16; 520];
            let mut len = buf.len() as u32;
            let ok = unsafe {
                QueryFullProcessImageNameW(
                    handle.raw(),
                    PROCESS_NAME_WIN32,
                    PWSTR(buf.as_mut_ptr()),
                    &mut len,
                )
            }
            .is_ok();
            if ok && len > 0 {
                let full = String::from_utf16_lossy(&buf[..len as usize]);
                if let Some(base) = full.rsplit(['\\', '/']).next() {
                    if !base.is_empty() {
                        return base.to_owned();
                    }
                }
            }
        }
    }
    fallback
        .get(&pid)
        .cloned()
        .unwrap_or_else(|| format!("pid:{pid}"))
}

fn snapshot_process_names() -> HashMap<u32, String> {
    let mut map = HashMap::new();
    let Ok(raw_snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return map;
    };
    let Some(snap) = OwnedHandle::open(raw_snap) else {
        return map;
    };
    let mut pe = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(snap.raw(), &mut pe) }.is_ok() {
        loop {
            let end = pe
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(pe.szExeFile.len());
            let name = String::from_utf16_lossy(&pe.szExeFile[..end]);
            if !name.is_empty() {
                map.insert(pe.th32ProcessID, name);
            }
            if unsafe { Process32NextW(snap.raw(), &mut pe) }.is_err() {
                break;
            }
        }
    }
    map
}

fn infer_dev_framework(port: u16, process_name: &str) -> &'static str {
    let lower = process_name.to_ascii_lowercase();
    match port {
        3000 => {
            if lower.contains("node") || lower.contains("bun") || lower.contains("deno") {
                "next-server"
            } else {
                "dev-http"
            }
        }
        5173 | 5174 => "vite",
        4173 => "vite-preview",
        4200 => "angular",
        5432 => "postgres",
        3306 => "mysql",
        6379 => "redis",
        8000 | 8080 | 8081 => {
            if lower.contains("python") || lower.contains("uvicorn") {
                "fastapi/python"
            } else if lower.contains("cargo") || lower.contains("rust") {
                "cargo-http"
            } else {
                "http-dev"
            }
        }
        11434 => "ollama",
        27017 => "mongodb",
        9222 => "devtools-cdp",
        _ if lower.contains("ollama") => "ollama",
        _ if lower.contains("postgres") => "postgres",
        _ if lower.contains("redis") => "redis",
        _ if lower.contains("docker") => "docker",
        _ if lower.contains("node") => "node",
        _ if lower.contains("python") => "python",
        _ => "",
    }
}

/// Validates whether a PID is safe to terminate (refuses System Idle, System, and self).
pub fn validate_kill_pid(pid: u32) -> Result<(), String> {
    if pid == 0 || pid == 4 {
        return Err(format!(
            "refusing to terminate protected OS kernel PID {pid}"
        ));
    }
    if pid == std::process::id() {
        return Err("refusing to terminate Glint's own process".into());
    }
    Ok(())
}

/// Safely terminates a user process via Win32 `OpenProcess(PROCESS_TERMINATE)` + `TerminateProcess`.
pub fn kill_pid(pid: u32) -> Result<(), String> {
    validate_kill_pid(pid)?;
    let raw_handle = unsafe { OpenProcess(PROCESS_TERMINATE, false, pid) }
        .map_err(|e| format!("unable to open PID {pid} for termination: {e}"))?;
    let handle = OwnedHandle::open(raw_handle)
        .ok_or_else(|| format!("invalid process handle for PID {pid}"))?;
    unsafe { TerminateProcess(handle.raw(), 1) }
        .map_err(|e| format!("TerminateProcess failed for PID {pid}: {e}"))
}

/// Finds the owning PID listening on `port` and safely terminates it.
pub fn kill_listening_port(port: u16) -> Result<ListeningPort, String> {
    let ports = list_listening_tcp_ports();
    let target = ports
        .into_iter()
        .find(|p| p.port == port)
        .ok_or_else(|| format!("no listening TCP process found on port :{port}"))?;
    kill_pid(target.pid)?;
    Ok(target)
}

/// Opens `http://localhost:<port>` in the user's default browser via `ShellExecuteW`.
pub fn open_in_browser(port: u16) -> Result<String, String> {
    let url = format!("http://localhost:{port}");
    open_url_shell(&url)?;
    Ok(url)
}

/// Launches a URL or file path via Win32 `ShellExecuteW`.
pub fn open_url_shell(target: &str) -> Result<(), String> {
    let verb = HSTRING::from("open");
    let file = HSTRING::from(target);
    let rc = unsafe {
        ShellExecuteW(
            None,
            &verb,
            &file,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (rc.0 as isize) > 32 {
        Ok(())
    } else {
        Err(format!(
            "ShellExecuteW failed for `{target}` (code {})",
            rc.0 as isize
        ))
    }
}

/// Copies `http://localhost:<port>` to the Windows clipboard and returns the URL.
pub fn copy_url(port: u16) -> Result<String, String> {
    let url = format!("http://localhost:{port}");
    copy_text_to_clipboard(&url)?;
    Ok(url)
}

/// Writes UTF-16 text (`CF_UNICODETEXT`) to the native Windows clipboard safely.
pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    if text.is_empty() || text.contains('\0') {
        return Err("Cannot copy empty or binary text".into());
    }
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * size_of::<u16>();
    unsafe {
        let hmem =
            GlobalAlloc(GMEM_MOVEABLE, byte_len).map_err(|e| format!("GlobalAlloc failed: {e}"))?;
        let mut mem_guard = GlobalMemGuard::new(hmem);
        {
            let dst = GlobalLock(hmem);
            if dst.is_null() {
                return Err("GlobalLock failed".into());
            }
            let _lock_guard = GlobalLockGuard(hmem);
            ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), dst.cast::<u8>(), byte_len);
        }
        let owner = windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow();
        OpenClipboard((!owner.is_invalid()).then_some(owner))
            .map_err(|e| format!("OpenClipboard failed: {e}"))?;
        let _clip_guard = ClipboardGuard;
        EmptyClipboard().map_err(|e| format!("EmptyClipboard failed: {e}"))?;
        SetClipboardData(CF_UNICODETEXT_FMT, Some(HANDLE(hmem.0)))
            .map_err(|e| format!("SetClipboardData failed: {e}"))?;
        // Ownership of `hmem` transfers to the Windows clipboard once SetClipboardData succeeds.
        mem_guard.disarm();
    }
    Ok(())
}

// ============================================================================
// 2. Docker Engine Named-Pipe (`\\.\pipe\docker_engine`) HTTP Client
// ============================================================================

/// Summary of a Docker container queried over `\\.\pipe\docker_engine`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerContainer {
    pub id: String,
    pub short_id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
    pub ports: Vec<String>,
}

/// Lightweight HTTP response parsed from raw named-pipe byte stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipeHttpResponse {
    pub status_code: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

/// Sends an HTTP/1.1 request over a Win32 Named Pipe (e.g. `\\.\pipe\docker_engine`).
pub fn pipe_http_request(
    pipe_name: &str,
    method: &str,
    path: &str,
) -> Result<PipeHttpResponse, String> {
    let wide = HSTRING::from(pipe_name);
    let mut handle: Option<OwnedHandle> = None;
    let mut last_err = String::new();

    for _ in 0..4 {
        match unsafe {
            CreateFileW(
                &wide,
                FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        } {
            Ok(h) => {
                if let Some(owned) = OwnedHandle::open(h) {
                    handle = Some(owned);
                    break;
                }
                last_err = "invalid pipe handle".into();
                break;
            }
            Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                let _ = unsafe { WaitNamedPipeW(&wide, 250) };
                last_err = e.to_string();
            }
            Err(e) => {
                last_err = e.to_string();
                break;
            }
        }
    }

    let h = handle.ok_or_else(|| format!("Docker pipe `{pipe_name}` unavailable: {last_err}"))?;

    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nUser-Agent: GlintDevHub/1.0\r\nConnection: close\r\n\r\n"
    );
    let mut written = 0u32;
    unsafe {
        WriteFile(h.raw(), Some(req.as_bytes()), Some(&mut written), None)
            .map_err(|e| format!("pipe write failed: {e}"))?;
        let _ = FlushFileBuffers(h.raw());
    }
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 8192];
    loop {
        let mut read = 0u32;
        let ok = unsafe { ReadFile(h.raw(), Some(&mut chunk), Some(&mut read), None) };
        if ok.is_err() || read == 0 {
            break;
        }
        if raw.len() + read as usize > MAX_DOCKER_HTTP_BYTES {
            break;
        }
        raw.extend_from_slice(&chunk[..read as usize]);
    }
    parse_http_response(&raw)
}

/// Parses raw HTTP/1.1 response bytes (supporting `Transfer-Encoding: chunked`).
pub fn parse_http_response(raw: &[u8]) -> Result<PipeHttpResponse, String> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "incomplete HTTP response headers".to_owned())?;
    let header_text = String::from_utf8_lossy(&raw[..sep]);
    let mut lines = header_text.lines();
    let status_line = lines
        .next()
        .ok_or_else(|| "empty HTTP status line".to_owned())?;
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("invalid HTTP status line: `{status_line}`"))?;

    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    let raw_body = &raw[sep + 4..];
    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let body = if is_chunked {
        decode_chunked_body(raw_body)?
    } else {
        raw_body.to_vec()
    };

    Ok(PipeHttpResponse {
        status_code,
        headers,
        body,
    })
}

/// Decodes HTTP/1.1 chunked transfer-encoded bytes cleanly.
pub fn decode_chunked_body(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let Some(crlf) = data.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = std::str::from_utf8(&data[..crlf])
            .map_err(|_| "non-UTF8 chunk size")?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_len = usize::from_str_radix(size_line, 16)
            .map_err(|_| format!("invalid hex chunk length `{size_line}`"))?;
        data = &data[crlf + 2..];
        if chunk_len == 0 {
            break;
        }
        if data.len() < chunk_len {
            out.extend_from_slice(data);
            break;
        }
        out.extend_from_slice(&data[..chunk_len]);
        data = &data[chunk_len..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    Ok(out)
}

/// Parses Docker Engine `/containers/json?all=1` JSON payload into typed `DockerContainer`s.
pub fn parse_docker_containers_json(json_bytes: &[u8]) -> Result<Vec<DockerContainer>, String> {
    let val: Value = serde_json::from_slice(json_bytes).map_err(|e| format!("Docker JSON: {e}"))?;
    let arr = val
        .as_array()
        .ok_or_else(|| "expected JSON array from Docker Engine".to_owned())?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let id = item
            .get("Id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let short_id: String = id.chars().take(12).collect();
        let name = item
            .get("Names")
            .and_then(Value::as_array)
            .and_then(|names| names.first())
            .and_then(Value::as_str)
            .unwrap_or(&short_id)
            .trim_start_matches('/')
            .to_owned();
        let image = item
            .get("Image")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let state = item
            .get("State")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let status = item
            .get("Status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let mut ports = Vec::new();
        if let Some(port_arr) = item.get("Ports").and_then(Value::as_array) {
            for p in port_arr {
                let priv_p = p.get("PrivatePort").and_then(Value::as_u64);
                let pub_p = p.get("PublicPort").and_then(Value::as_u64);
                let proto = p.get("Type").and_then(Value::as_str).unwrap_or("tcp");
                match (pub_p, priv_p) {
                    (Some(pub_p), Some(priv_p)) => ports.push(format!("{pub_p}->{priv_p}/{proto}")),
                    (None, Some(priv_p)) => ports.push(format!("{priv_p}/{proto}")),
                    _ => {}
                }
            }
        }
        out.push(DockerContainer {
            id,
            short_id,
            name,
            image,
            state,
            status,
            ports,
        });
    }
    Ok(out)
}

/// Strips Docker Engine 8-byte multiplexed log framing headers (`[stream, 0, 0, 0, be_len: u32]`).
pub fn strip_docker_log_headers(raw: &[u8]) -> String {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0usize;
    let mut parsed_any_frame = false;
    while i + 8 <= raw.len() {
        let stream = raw[i];
        if matches!(stream, 0..=2) && raw[i + 1] == 0 && raw[i + 2] == 0 && raw[i + 3] == 0 {
            let len = u32::from_be_bytes([raw[i + 4], raw[i + 5], raw[i + 6], raw[i + 7]]) as usize;
            if i + 8 + len <= raw.len() {
                out.extend_from_slice(&raw[i + 8..i + 8 + len]);
                i += 8 + len;
                parsed_any_frame = true;
                continue;
            }
        }
        break;
    }
    if parsed_any_frame {
        String::from_utf8_lossy(&out).into_owned()
    } else {
        String::from_utf8_lossy(raw).into_owned()
    }
}

pub fn list_docker_containers() -> Result<Vec<DockerContainer>, String> {
    let resp = pipe_http_request(DOCKER_ENGINE_PIPE, "GET", "/containers/json?all=1")?;
    if resp.status_code != 200 {
        return Err(format!("Docker Engine returned HTTP {}", resp.status_code));
    }
    parse_docker_containers_json(&resp.body)
}

pub fn toggle_docker_container(container_id: &str, start: bool) -> Result<String, String> {
    let clean = container_id.trim();
    if clean.is_empty()
        || !clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(format!("invalid container id `{container_id}`"));
    }
    let op = if start { "start" } else { "stop" };
    let path = format!("/containers/{clean}/{op}");
    let resp = pipe_http_request(DOCKER_ENGINE_PIPE, "POST", &path)?;
    match resp.status_code {
        204 => Ok(format!("Container `{clean}` {op}ped")),
        304 => Ok(format!("Container `{clean}` already in target state")),
        code => Err(format!("Docker {op} failed (HTTP {code})")),
    }
}

pub fn tail_docker_logs(container_id: &str, tail_lines: usize) -> Result<String, String> {
    let clean = container_id.trim();
    if clean.is_empty()
        || !clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(format!("invalid container id `{container_id}`"));
    }
    let lines = tail_lines.clamp(1, 500);
    let path = format!("/containers/{clean}/logs?stdout=1&stderr=1&tail={lines}");
    let resp = pipe_http_request(DOCKER_ENGINE_PIPE, "GET", &path)?;
    if resp.status_code != 200 {
        return Err(format!("Docker logs failed (HTTP {})", resp.status_code));
    }
    Ok(strip_docker_log_headers(&resp.body))
}

// ============================================================================
// 3. WSL2 Distro Status Probe (Registry `HKCU\...\Lxss` + `wsl` Output Parser)
// ============================================================================

/// Installed WSL distribution metadata discovered without spawning subprocesses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WslDistroInfo {
    pub name: String,
    pub version: u32,
    pub state: String,
    pub is_default: bool,
    pub base_path: String,
}

/// Probes installed WSL1/WSL2 distributions directly from `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss`.
pub fn probe_wsl_distros() -> Vec<WslDistroInfo> {
    let mut distros = Vec::new();
    let root_path = HSTRING::from(r"Software\Microsoft\Windows\CurrentVersion\Lxss");
    let mut root_key_raw = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &root_path,
            Some(0),
            KEY_READ,
            &mut root_key_raw,
        )
    } != ERROR_SUCCESS
    {
        return distros;
    }
    let root_key = OwnedRegKey(root_key_raw);

    let default_guid = reg_read_string(root_key.0, "DefaultDistribution").unwrap_or_default();
    let mut idx = 0u32;
    loop {
        let mut name_buf = [0u16; 256];
        let mut name_len = name_buf.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                root_key.0,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
        };
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        idx += 1;
        if rc != ERROR_SUCCESS || name_len == 0 {
            continue;
        }
        let sub_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let sub_hstr = HSTRING::from(sub_name.as_str());
        let mut sub_key_raw = HKEY::default();
        if unsafe { RegOpenKeyExW(root_key.0, &sub_hstr, Some(0), KEY_READ, &mut sub_key_raw) }
            != ERROR_SUCCESS
        {
            continue;
        }
        let sub_key = OwnedRegKey(sub_key_raw);
        let distro_name = reg_read_string(sub_key.0, "DistributionName").unwrap_or_default();
        let base_path = reg_read_string(sub_key.0, "BasePath").unwrap_or_default();
        let version = reg_read_dword(sub_key.0, "Version").unwrap_or(2);
        let flags = reg_read_dword(sub_key.0, "Flags").unwrap_or(0);
        if !distro_name.is_empty() {
            let state = if (flags & 0x8) != 0 {
                "Installed (WSL2)".into()
            } else {
                "Installed".into()
            };
            distros.push(WslDistroInfo {
                name: distro_name,
                version,
                state,
                is_default: !default_guid.is_empty()
                    && sub_name.eq_ignore_ascii_case(&default_guid),
                base_path,
            });
        }
    }
    distros.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.cmp(&b.name))
    });
    distros
}

/// Parses `wsl.exe --list --verbose` output (handling UTF-16LE / NUL-interleaved Windows output).
pub fn parse_wsl_list_output(raw: &str) -> Vec<WslDistroInfo> {
    let cleaned: String = raw
        .chars()
        .filter(|&c| c != '\0' && c != '\u{feff}')
        .collect();
    let mut out = Vec::new();
    for line in cleaned.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_default = trimmed.starts_with('*');
        let rest = trimmed.trim_start_matches('*').trim();
        let cols: Vec<&str> = rest.split_whitespace().collect();
        if cols.len() >= 3 {
            let version = cols[cols.len() - 1].parse::<u32>().unwrap_or(2);
            let state = cols[cols.len() - 2].to_owned();
            let name = cols[..cols.len() - 2].join(" ");
            out.push(WslDistroInfo {
                name,
                version,
                state,
                is_default,
                base_path: String::new(),
            });
        }
    }
    out
}

fn reg_read_string(key: HKEY, value_name: &str) -> Option<String> {
    let wide_name = HSTRING::from(value_name);
    let mut reg_type = REG_VALUE_TYPE::default();
    let mut bytes_len = 0u32;
    if unsafe {
        RegQueryValueExW(
            key,
            &wide_name,
            None,
            Some(&mut reg_type),
            None,
            Some(&mut bytes_len),
        )
    } != ERROR_SUCCESS
        || reg_type != REG_SZ
        || bytes_len < 2
    {
        return None;
    }
    let mut buf = vec![0u16; (bytes_len as usize).div_ceil(2)];
    if unsafe {
        RegQueryValueExW(
            key,
            &wide_name,
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes_len),
        )
    } != ERROR_SUCCESS
    {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

fn reg_read_dword(key: HKEY, value_name: &str) -> Option<u32> {
    let wide_name = HSTRING::from(value_name);
    let mut reg_type = REG_VALUE_TYPE::default();
    let mut val = 0u32;
    let mut size = size_of::<u32>() as u32;
    if unsafe {
        RegQueryValueExW(
            key,
            &wide_name,
            None,
            Some(&mut reg_type),
            Some((&mut val as *mut u32).cast()),
            Some(&mut size),
        )
    } == ERROR_SUCCESS
        && reg_type == REG_DWORD
    {
        Some(val)
    } else {
        None
    }
}

// ============================================================================
// 4. Pure-Rust Git Worktree & Branch Inspector
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRepoSummary {
    pub root: String,
    pub branch: String,
    pub is_detached: bool,
    pub worktrees: Vec<String>,
}

/// Inspects a Git repository's current branch and linked worktrees with zero subprocess spawn.
pub fn inspect_git_repo(dir: &Path) -> Option<GitRepoSummary> {
    let dot_git = dir.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file() {
        let content = fs::read_to_string(&dot_git).ok()?;
        let rel = content.trim().strip_prefix("gitdir:")?.trim();
        let p = PathBuf::from(rel);
        if p.is_absolute() {
            p
        } else {
            dir.join(p)
        }
    } else {
        return None;
    };

    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    let (branch, is_detached) = if let Some(ref_path) = head.strip_prefix("ref: ") {
        let short = ref_path
            .strip_prefix("refs/heads/")
            .unwrap_or(ref_path)
            .to_owned();
        (short, false)
    } else {
        (head.chars().take(10).collect(), true)
    };

    let mut worktrees = vec![dir.to_string_lossy().into_owned()];
    if let Ok(entries) = fs::read_dir(git_dir.join("worktrees")) {
        for entry in entries.flatten() {
            let gitdir_file = entry.path().join("gitdir");
            if let Ok(raw) = fs::read_to_string(gitdir_file) {
                let wt = Path::new(raw.trim())
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| raw.trim().to_owned());
                if !wt.is_empty() && !worktrees.contains(&wt) {
                    worktrees.push(wt);
                }
            }
        }
    }

    Some(GitRepoSummary {
        root: dir.to_string_lossy().into_owned(),
        branch,
        is_detached,
        worktrees,
    })
}

// ============================================================================
// 5. Zero-Latency Dev Utilities (`uuid`, `jwt`, `base64`, `epoch`, `sha256`)
// ============================================================================

/// Generates a cryptographically random RFC 4122 Version 4 UUID string.
pub fn generate_uuid_v4() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| "OS CSPRNG unavailable".to_owned())?;
    b[6] = (b[6] & 0x0f) | 0x40; // version 4
    b[8] = (b[8] & 0x3f) | 0x80; // RFC 4122 variant 10xx
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    ))
}

/// Decoded JWT header & payload claims.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedJwt {
    pub algorithm: String,
    pub token_type: String,
    pub header_json: String,
    pub payload_json: String,
    pub subject: Option<String>,
    pub expires_epoch: Option<i64>,
    pub issued_at_epoch: Option<i64>,
    pub is_expired: Option<bool>,
}

/// Decodes a JWT (`header.payload.signature`) offline using Base64URL without external crates.
pub fn decode_jwt(token: &str, now_utc_secs: i64) -> Result<DecodedJwt, String> {
    let parts: Vec<&str> = token.trim().split('.').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return Err("invalid JWT structure (expected header.payload[.signature])".into());
    }
    let header_bytes = decode_base64url_lenient(parts[0])?;
    let payload_bytes = decode_base64url_lenient(parts[1])?;
    let header_val: Value = serde_json::from_slice(&header_bytes)
        .map_err(|e| format!("invalid JWT header JSON: {e}"))?;
    let payload_val: Value = serde_json::from_slice(&payload_bytes)
        .map_err(|e| format!("invalid JWT payload JSON: {e}"))?;

    let algorithm = header_val
        .get("alg")
        .and_then(Value::as_str)
        .unwrap_or("none")
        .to_owned();
    let token_type = header_val
        .get("typ")
        .and_then(Value::as_str)
        .unwrap_or("JWT")
        .to_owned();
    let subject = payload_val
        .get("sub")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let expires_epoch = payload_val.get("exp").and_then(Value::as_i64);
    let issued_at_epoch = payload_val.get("iat").and_then(Value::as_i64);
    let is_expired = expires_epoch.map(|exp| now_utc_secs >= exp);

    Ok(DecodedJwt {
        algorithm,
        token_type,
        header_json: serde_json::to_string_pretty(&header_val).unwrap_or_default(),
        payload_json: serde_json::to_string_pretty(&payload_val).unwrap_or_default(),
        subject,
        expires_epoch,
        issued_at_epoch,
        is_expired,
    })
}

fn decode_base64url_lenient(segment: &str) -> Result<Vec<u8>, String> {
    let trimmed = segment.trim().trim_end_matches('=');
    BASE64URL_NOPAD
        .decode(trimmed.as_bytes())
        .map_err(|e| format!("invalid Base64URL: {e}"))
}

pub fn base64_encode(input: &str) -> String {
    BASE64.encode(input.as_bytes())
}

pub fn base64_decode(encoded: &str) -> Result<String, String> {
    let s = encoded.trim();
    let decoded = if s.contains('-') || s.contains('_') {
        decode_base64url_lenient(s)?
    } else {
        let mut padded = s.to_owned();
        while !padded.len().is_multiple_of(4) {
            padded.push('=');
        }
        BASE64
            .decode(padded.as_bytes())
            .map_err(|e| format!("invalid Base64: {e}"))?
    };
    String::from_utf8(decoded).map_err(|_| "decoded bytes are not valid UTF-8".into())
}

/// Converts Unix epoch seconds (or milliseconds when `>= 10^12`) into ISO-8601 UTC string.
pub fn epoch_to_iso8601(raw_epoch: i64) -> String {
    let (secs, millis_suffix) = if raw_epoch.abs() >= 1_000_000_000_000 {
        let s = raw_epoch.div_euclid(1_000);
        let ms = raw_epoch.rem_euclid(1_000);
        (s, format!(".{ms:03}"))
    } else {
        (raw_epoch, String::new())
    };
    let (y, m, d, hh, mm, ss, _) = epoch_secs_to_civil(secs);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}{millis_suffix}Z")
}

/// Parses ISO-8601 UTC (`YYYY-MM-DD` or `YYYY-MM-DDTHH:MM:SSZ`) into Unix epoch seconds.
pub fn iso8601_to_epoch(input: &str) -> Option<i64> {
    let s = input.trim().trim_end_matches(['Z', 'z']);
    let (date_part, time_part) = match s.split_once(['T', 't', ' ']) {
        Some((d, t)) => (d, Some(t)),
        None => (s, None),
    };
    let mut d_it = date_part.split('-');
    let year: i64 = d_it.next()?.parse().ok()?;
    let month: u32 = d_it.next()?.parse().ok()?;
    let day: u32 = d_it.next()?.parse().ok()?;
    if d_it.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (hh, mm, ss) = if let Some(tp) = time_part {
        let tp_core = tp.split('.').next().unwrap_or(tp);
        let mut t_it = tp_core.split(':');
        let h: u32 = t_it.next()?.parse().ok()?;
        let m: u32 = t_it.next()?.parse().ok()?;
        let sec: u32 = t_it.next().unwrap_or("0").parse().ok()?;
        if h >= 24 || m >= 60 || sec >= 60 {
            return None;
        }
        (h, m, sec)
    } else {
        (0, 0, 0)
    };
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + i64::from(hh) * 3_600 + i64::from(mm) * 60 + i64::from(ss))
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Complete pure-Rust FIPS 180-4 SHA-256 digest returning 32 raw bytes.
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, &chunk) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(chunk);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut digest = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

/// Computes lowercase hex SHA-256 hash of `input`.
pub fn sha256_hex(input: &str) -> String {
    let bytes = sha256_bytes(input.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Evaluates zero-latency inline dev utilities (`uuid`, `jwt <tok>`, `base64 ...`, `epoch ...`, `sha256 ...`).
pub fn eval_dev_util(query: &str) -> Option<EvalAnswer> {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    eval_dev_util_at(query, now_secs)
}

pub fn eval_dev_util_at(query: &str, now_utc_secs: i64) -> Option<EvalAnswer> {
    let trimmed = query.trim();
    let lower = trimmed.to_ascii_lowercase();

    if matches!(lower.as_str(), "uuid" | "uuid v4" | "uuid4" | "guid") {
        let uuid = generate_uuid_v4().ok()?;
        return Some(EvalAnswer {
            kind: EvalKind::DevUtility,
            expression: "UUID v4 (RFC 4122)".into(),
            primary: uuid.clone(),
            secondary: "Cryptographic OS CSPRNG · Enter · Copy".into(),
            copy_text: uuid,
            badge: "UUID".into(),
            swatch_argb: None,
        });
    }

    if let Some(rest) = strip_prefix_ci(trimmed, "jwt ") {
        let decoded = decode_jwt(rest, now_utc_secs).ok()?;
        let exp_note = match (decoded.expires_epoch, decoded.is_expired) {
            (Some(exp), Some(true)) => format!("EXPIRED ({})", epoch_to_iso8601(exp)),
            (Some(exp), Some(false)) => format!("Valid until {}", epoch_to_iso8601(exp)),
            _ => "No exp claim".into(),
        };
        let sub = decoded.subject.as_deref().unwrap_or("—");
        return Some(EvalAnswer {
            kind: EvalKind::DevUtility,
            expression: format!("JWT {} ({})", decoded.token_type, decoded.algorithm),
            primary: format!("sub: {sub} · {exp_note}"),
            secondary: decoded.payload_json.replace('\n', " "),
            copy_text: decoded.payload_json,
            badge: "JWT".into(),
            swatch_argb: None,
        });
    }

    if let Some(rest) = strip_prefix_ci(trimmed, "base64 decode ")
        .or_else(|| strip_prefix_ci(trimmed, "b64 decode "))
        .or_else(|| strip_prefix_ci(trimmed, "b64d "))
    {
        let decoded = base64_decode(rest).ok()?;
        return Some(EvalAnswer {
            kind: EvalKind::DevUtility,
            expression: "Base64 Decode".into(),
            primary: decoded.clone(),
            secondary: "Enter · Copy decoded UTF-8".into(),
            copy_text: decoded,
            badge: "Base64".into(),
            swatch_argb: None,
        });
    }

    if let Some(rest) = strip_prefix_ci(trimmed, "base64 encode ")
        .or_else(|| strip_prefix_ci(trimmed, "b64 encode "))
        .or_else(|| strip_prefix_ci(trimmed, "base64 "))
        .or_else(|| strip_prefix_ci(trimmed, "b64 "))
    {
        let encoded = base64_encode(rest);
        return Some(EvalAnswer {
            kind: EvalKind::DevUtility,
            expression: "Base64 Encode".into(),
            primary: encoded.clone(),
            secondary: "Enter · Copy Base64".into(),
            copy_text: encoded,
            badge: "Base64".into(),
            swatch_argb: None,
        });
    }

    if lower == "epoch" || lower == "unix" || lower == "timestamp" {
        let iso = epoch_to_iso8601(now_utc_secs);
        return Some(EvalAnswer {
            kind: EvalKind::DevUtility,
            expression: "Current Unix Epoch".into(),
            primary: now_utc_secs.to_string(),
            secondary: format!("{iso} · Enter · Copy"),
            copy_text: now_utc_secs.to_string(),
            badge: "Epoch".into(),
            swatch_argb: None,
        });
    }

    if let Some(rest) =
        strip_prefix_ci(trimmed, "epoch ").or_else(|| strip_prefix_ci(trimmed, "unix "))
    {
        let arg = rest.trim();
        if let Ok(num) = arg.parse::<i64>() {
            let iso = epoch_to_iso8601(num);
            return Some(EvalAnswer {
                kind: EvalKind::DevUtility,
                expression: format!("Epoch {num} → ISO-8601 UTC"),
                primary: iso.clone(),
                secondary: "Enter · Copy ISO-8601".into(),
                copy_text: iso,
                badge: "Epoch".into(),
                swatch_argb: None,
            });
        }
        if let Some(secs) = iso8601_to_epoch(arg) {
            return Some(EvalAnswer {
                kind: EvalKind::DevUtility,
                expression: format!("{arg} → Unix Epoch"),
                primary: secs.to_string(),
                secondary: format!("{} ms · Enter · Copy", secs.saturating_mul(1_000)),
                copy_text: secs.to_string(),
                badge: "Epoch".into(),
                swatch_argb: None,
            });
        }
    }

    if let Some(rest) =
        strip_prefix_ci(trimmed, "hash sha256 ").or_else(|| strip_prefix_ci(trimmed, "sha256 "))
    {
        let digest = sha256_hex(rest);
        return Some(EvalAnswer {
            kind: EvalKind::DevUtility,
            expression: "SHA-256 Digest".into(),
            primary: digest.clone(),
            secondary: "FIPS 180-4 · Enter · Copy hex".into(),
            copy_text: digest,
            badge: "SHA-256".into(),
            swatch_argb: None,
        });
    }

    None
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .and_then(|_| text.get(prefix.len()..))
}

// ============================================================================
// 6. Developer Command Hub Controller & Responsive Nightfall Layout
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DevHubLayout {
    pub sheet: Box2,
    pub header: Box2,
    pub ports_pane: Box2,
    pub containers_pane: Box2,
    pub radius: f32,
}

impl DevHubLayout {
    pub fn compute(metrics: &ResponsiveMetrics) -> Self {
        let sheet = metrics.centered_overlay(metrics.palette_w, metrics.palette_max_h);
        let pad = 16.0;
        let header_h = 44.0;
        let header = b(
            sheet.x + pad,
            sheet.y + pad,
            (sheet.w - 2.0 * pad).max(120.0),
            header_h,
        );
        let body_y = header.y + header.h + 10.0;
        let body_h = (sheet.y + sheet.h - pad - body_y).max(60.0);
        let body_w = (sheet.w - 2.0 * pad).max(120.0);
        let (ports_pane, containers_pane) = if body_w >= 560.0 {
            let half = (body_w - 12.0) * 0.5;
            (
                b(sheet.x + pad, body_y, half, body_h),
                b(sheet.x + pad + half + 12.0, body_y, half, body_h),
            )
        } else {
            let half_h = ((body_h - 10.0) * 0.5).max(28.0);
            (
                b(sheet.x + pad, body_y, body_w, half_h),
                b(sheet.x + pad, body_y + half_h + 10.0, body_w, half_h),
            )
        };
        Self {
            sheet,
            header,
            ports_pane,
            containers_pane,
            radius: 26.0,
        }
    }
}

/// Stateful controller for Feature #35 Developer Command Hub.
#[derive(Default)]
pub struct DevHubController {
    pub open: bool,
    pub ports: Vec<ListeningPort>,
    pub containers: Vec<DockerContainer>,
    pub wsl_distros: Vec<WslDistroInfo>,
    pub docker_available: bool,
    pub last_status: String,
}

impl DevHubController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn refresh_ports(&mut self) -> &[ListeningPort] {
        self.ports = list_listening_tcp_ports();
        self.last_status = format!("{} listening TCP port(s)", self.ports.len());
        &self.ports
    }

    pub fn refresh_docker(&mut self) -> Result<&[DockerContainer], String> {
        match list_docker_containers() {
            Ok(list) => {
                self.docker_available = true;
                self.containers = list;
                self.last_status = format!("{} Docker container(s)", self.containers.len());
                Ok(&self.containers)
            }
            Err(err) => {
                self.docker_available = false;
                self.containers.clear();
                self.last_status = err.clone();
                Err(err)
            }
        }
    }

    pub fn refresh_wsl(&mut self) -> &[WslDistroInfo] {
        self.wsl_distros = probe_wsl_distros();
        &self.wsl_distros
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn live_get_extended_tcp_table_detects_bound_localhost_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral localhost port");
        let port = listener.local_addr().unwrap().port();

        let ports = list_listening_tcp_ports();
        let found = ports.iter().find(|p| p.port == port);
        assert!(
            found.is_some(),
            "GetExtendedTcpTable should find our live bound port :{port}"
        );
        let entry = found.unwrap();
        assert_eq!(entry.pid, std::process::id());
        assert!(entry.is_localhost_accessible);
        assert_eq!(entry.url(), format!("http://localhost:{port}"));
        assert!(!entry.process_name.is_empty());
        drop(listener);
    }

    #[test]
    fn dev_utils_uuid_jwt_base64_epoch_and_sha256_match_standards() {
        // RFC 4122 v4 UUID structure & uniqueness
        let u1 = generate_uuid_v4().unwrap();
        let u2 = generate_uuid_v4().unwrap();
        assert_ne!(u1, u2);
        assert_eq!(u1.len(), 36);
        assert_eq!(&u1[14..15], "4");
        assert!(matches!(&u1[19..20], "8" | "9" | "a" | "b"));

        // NIST FIPS 180-4 SHA-256 test vectors
        assert_eq!(
            sha256_hex(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        // Base64 encode/decode round-trip
        let enc = base64_encode("Glint 1.0 Nightfall");
        assert_eq!(enc, "R2xpbnQgMS4wIE5pZ2h0ZmFsbA==");
        assert_eq!(base64_decode(&enc).unwrap(), "Glint 1.0 Nightfall");

        // Epoch <-> ISO-8601 UTC round-trip
        assert_eq!(epoch_to_iso8601(1_797_573_900), "2026-12-18T06:05:00Z");
        assert_eq!(
            iso8601_to_epoch("2026-12-18T06:05:00Z"),
            Some(1_797_573_900)
        );

        // JWT decode with exp verification
        let hdr = BASE64URL_NOPAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
        let pay = BASE64URL_NOPAD.encode(br#"{"sub":"dev_42","name":"Ada","exp":1800000000}"#);
        let tok = format!("{hdr}.{pay}.signature");
        let jwt = decode_jwt(&tok, 1_797_573_900).unwrap();
        assert_eq!(jwt.algorithm, "HS256");
        assert_eq!(jwt.subject.as_deref(), Some("dev_42"));
        assert_eq!(jwt.is_expired, Some(false));
        let jwt_exp = decode_jwt(&tok, 1_800_000_001).unwrap();
        assert_eq!(jwt_exp.is_expired, Some(true));

        // Inline palette dev utility evaluator
        assert_eq!(
            eval_dev_util_at("sha256 abc", 1_797_573_900)
                .unwrap()
                .primary,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            eval_dev_util_at("epoch 1797573900", 0).unwrap().primary,
            "2026-12-18T06:05:00Z"
        );
    }

    #[test]
    fn docker_http_chunked_and_log_demux_and_wsl_parsers_work() {
        let json = r#"[{"Id":"abcdef1234567890","Names":["/glint-pg"],"Image":"postgres:16","State":"running","Status":"Up 3 hours","Ports":[{"PrivatePort":5432,"PublicPort":5432,"Type":"tcp"}]}]"#;
        let chunked = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            json.len(),
            json
        );
        let resp = parse_http_response(chunked.as_bytes()).unwrap();
        assert_eq!(resp.status_code, 200);
        let containers = parse_docker_containers_json(&resp.body).unwrap();
        assert_eq!(containers.len(), 1);
        assert_eq!(containers[0].name, "glint-pg");
        assert_eq!(containers[0].ports, vec!["5432->5432/tcp"]);

        // Docker multiplexed stdout frame
        let mut frame = vec![1, 0, 0, 0, 0, 0, 0, 5];
        frame.extend_from_slice(b"ready");
        assert_eq!(strip_docker_log_headers(&frame), "ready");

        // WSL list verbose parser
        let wsl_out = "  NAME            STATE           VERSION\n* Ubuntu-24.04    Running         2\n  Debian          Stopped         2\n";
        let distros = parse_wsl_list_output(wsl_out);
        assert_eq!(distros.len(), 2);
        assert!(distros[0].is_default);
        assert_eq!(distros[0].name, "Ubuntu-24.04");
        assert_eq!(distros[0].version, 2);

        // PID safety guard refuses OS/self PIDs
        assert!(validate_kill_pid(0).is_err());
        assert!(validate_kill_pid(4).is_err());
        assert!(validate_kill_pid(std::process::id()).is_err());
    }
}
