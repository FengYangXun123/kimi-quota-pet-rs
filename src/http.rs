use core::ffi::c_void;
use std::ptr;

use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::*;

use crate::util::{env_or, wide};

pub struct HttpResp {
    pub status: u32,
    pub body: Vec<u8>,
}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn split_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let (secure, rest, def_port) = if let Some(r) = url.strip_prefix("https://") {
        (true, r, 443u16)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r, 80u16)
    } else {
        return Err(format!("unsupported url scheme"));
    };
    let (host_port, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if host_port.is_empty() {
        return Err("empty host".into());
    }
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) => {
            let pn: u16 = p.parse().map_err(|_| "bad port".to_string())?;
            (h.to_string(), pn)
        }
        None => (host_port.to_string(), def_port),
    };
    Ok((secure, host, port, path.to_string()))
}

pub fn request(method: &str, url: &str, headers: &[(String, String)], body: Option<&[u8]>) -> Result<HttpResp, String> {
    let (secure, host, port, path) = split_url(url)?;
    unsafe {
        let ua = wide("KimiQuotaPet-Rust/1.0");
        let use_proxy = env_or("DSHPET_USE_PROXY", "0") == "1";
        let access = if use_proxy { WINHTTP_ACCESS_TYPE_DEFAULT_PROXY } else { WINHTTP_ACCESS_TYPE_NO_PROXY };
        let session = Handle(WinHttpOpen(PCWSTR(ua.as_ptr()), access, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return Err(format!("WinHttpOpen failed: {:?}", std::io::Error::last_os_error()));
        }
        let _ = WinHttpSetTimeouts(session.0, 5000, 5000, 8000, 10000);

        let host_w = wide(&host);
        let conn = Handle(WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0));
        if conn.0.is_null() {
            return Err(format!("WinHttpConnect failed: {:?}", std::io::Error::last_os_error()));
        }

        let verb_w = wide(method);
        let path_w = wide(&path);
        let flags = if secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let req = Handle(WinHttpOpenRequest(
            conn.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            flags,
        ));
        if req.0.is_null() {
            return Err(format!("WinHttpOpenRequest failed: {:?}", std::io::Error::last_os_error()));
        }

        let hdr_text = headers.iter().map(|(k, v)| format!("{}: {}\r\n", k, v)).collect::<String>();
        let hdr_w: Vec<u16> = hdr_text.encode_utf16().collect();
        let hdr_arg = if hdr_w.is_empty() { None } else { Some(&hdr_w[..]) };
        let body_len = body.map(|b| b.len()).unwrap_or(0);
        let lp_opt = body.filter(|b| !b.is_empty()).map(|b| b.as_ptr() as *const c_void);
        WinHttpSendRequest(req.0, hdr_arg, lp_opt, body_len as u32, body_len as u32, 0)
            .map_err(|e| format!("WinHttpSendRequest: {}", e.message()))?;

        WinHttpReceiveResponse(req.0, ptr::null_mut()).map_err(|e| format!("WinHttpReceiveResponse: {}", e.message()))?;

        let mut status: u32 = 0;
        let mut slen = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut slen,
            ptr::null_mut(),
        );

        let mut out = Vec::with_capacity(8192);
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req.0, &mut avail).is_err() {
                return Err("WinHttpQueryDataAvailable failed".into());
            }
            if avail == 0 {
                break;
            }
            let want = avail.min(65536) as usize;
            let old_len = out.len();
            out.resize(old_len + want, 0);
            let mut read = 0u32;
            if WinHttpReadData(req.0, out.as_mut_ptr().add(old_len) as *mut c_void, want as u32, &mut read).is_err() {
                return Err("WinHttpReadData failed".into());
            }
            out.truncate(old_len + read as usize);
            if read == 0 {
                break;
            }
            if out.len() > 1024 * 1024 {
                return Err("response exceeds 1MB cap".into());
            }
        }
        Ok(HttpResp { status, body: out })
    }
}

pub fn get_json(url: &str, bearer: &str, extra: &[(String, String)]) -> Result<HttpResp, String> {
    let mut h = vec![
        ("Authorization".to_string(), format!("Bearer {}", bearer)),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    h.extend_from_slice(extra);
    request("GET", url, &h, None)
}

pub fn post(url: &str, headers: Vec<(String, String)>, body: &[u8], content_type: &str) -> Result<HttpResp, String> {
    let mut h = headers;
    h.push(("Content-Type".to_string(), content_type.to_string()));
    request("POST", url, &h, Some(body))
}
