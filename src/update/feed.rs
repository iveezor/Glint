//! A synchronous WinHTTP client used only on a background thread. No cookies,
//! credentials, arbitrary URLs, redirects or TLS verification overrides.
use super::manifest::{Manifest, MAX_METADATA};
use std::{
    ffi::c_void,
    ptr,
    time::{Duration, Instant},
};
use windows::{
    core::{w, PCWSTR},
    Win32::Networking::WinHttp::*,
};

const HOST: PCWSTR = w!("raw.githubusercontent.com");
const MANIFEST: PCWSTR = w!("/iveezor/Glint/glint-updates/windows-x64.json");
const MSI: PCWSTR = w!("/iveezor/Glint/glint-updates/Glint-Windows11-x64.msi");

struct Http(*mut c_void);
impl Http {
    fn open(p: *mut c_void) -> Option<Self> {
        (!p.is_null()).then(|| Self(p))
    }
}
impl Drop for Http {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}
pub struct Feed {
    connection: Http,
    _session: Http,
}
impl Feed {
    pub fn connect() -> Option<Self> {
        unsafe {
            let session = Http::open(WinHttpOpen(
                w!("GlintUpdater/1"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            let protocols =
                WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
            if WinHttpSetOption(
                Some(session.0),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                Some(&protocols.to_ne_bytes()),
            )
            .is_err()
            {
                let tls12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
                WinHttpSetOption(
                    Some(session.0),
                    WINHTTP_OPTION_SECURE_PROTOCOLS,
                    Some(&tls12.to_ne_bytes()),
                )
                .ok()?;
            }
            WinHttpSetTimeouts(session.0, 6000, 8000, 8000, 12000).ok()?;
            let connection = Http::open(WinHttpConnect(session.0, HOST, 443, 0))?;
            Some(Self {
                connection,
                _session: session,
            })
        }
    }
    fn get(&self, path: PCWSTR, limit: usize, exact: bool) -> Option<Vec<u8>> {
        unsafe {
            let start = Instant::now();
            let req = Http::open(WinHttpOpenRequest(
                self.connection.0,
                w!("GET"),
                path,
                PCWSTR::null(),
                PCWSTR::null(),
                ptr::null(),
                WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH,
            ))?;
            let flags = WINHTTP_DISABLE_COOKIES
                | WINHTTP_DISABLE_REDIRECTS
                | WINHTTP_DISABLE_AUTHENTICATION;
            WinHttpSetOption(
                Some(req.0),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&flags.to_ne_bytes()),
            )
            .ok()?;
            WinHttpSendRequest(req.0, None, None, 0, 0, 0).ok()?;
            WinHttpReceiveResponse(req.0, ptr::null_mut()).ok()?;
            let mut status = 0u32;
            let mut length = size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(ptr::addr_of_mut!(status).cast()),
                &mut length,
                ptr::null_mut(),
            )
            .ok()?;
            if status != 200 {
                return None;
            }
            let mut content_length = 0u64;
            let mut cl_len = size_of::<u64>() as u32;
            let capacity = if WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
                PCWSTR::null(),
                Some(ptr::addr_of_mut!(content_length).cast()),
                &mut cl_len,
                ptr::null_mut(),
            )
            .is_ok()
            {
                let announced = usize::try_from(content_length).ok()?;
                if announced > limit || (exact && announced != limit) {
                    return None;
                }
                announced.min(64 * 1024)
            } else {
                limit.min(64 * 1024)
            };
            let mut bytes = Vec::with_capacity(capacity);
            let mut chunk = [0; 32768];
            loop {
                let mut read = 0u32;
                WinHttpReadData(
                    req.0,
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut read,
                )
                .ok()?;
                if read == 0 {
                    return Some(bytes);
                }
                if start.elapsed() > Duration::from_secs(120) || bytes.len() + read as usize > limit
                {
                    return None;
                }
                bytes.extend_from_slice(&chunk[..read as usize]);
            }
        }
    }
    pub fn latest(&self) -> Option<(Manifest, Vec<u8>)> {
        let bytes = self.get(MANIFEST, MAX_METADATA, false)?;
        Some((Manifest::read(&bytes)?, bytes))
    }
    pub fn package(&self, manifest: &Manifest) -> Option<Vec<u8>> {
        let body = self.get(MSI, manifest.size, true)?;
        manifest.matches(&body).then_some(body)
    }
}
