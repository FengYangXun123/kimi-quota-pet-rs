use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use base64::Engine;
use serde_json::{json, Value};

use crate::http;
use crate::util::{atomic_write, env_or, log, now_unix, url_encode};

const DEFAULT_CLIENT_ID: &str = "17e5f671-d194-4dfb-9706-5516cb48c098";

fn b64url_decode(s: &str) -> Option<Vec<u8>> {
    let mut t = s.replace('-', "+").replace('_', "/");
    while t.len() % 4 != 0 {
        t.push('=');
    }
    base64::engine::general_purpose::STANDARD.decode(t.as_bytes()).ok()
}

pub fn jwt_exp(token: &str) -> f64 {
    let Some(mid) = token.split('.').nth(1) else { return 0.0 };
    let Some(bytes) = b64url_decode(mid) else { return 0.0 };
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|v| v.get("exp").and_then(|x| x.as_f64()))
        .unwrap_or(0.0)
}

pub fn jwt_typ(token: &str) -> Option<String> {
    let mid = token.split('.').nth(1)?;
    let bytes = b64url_decode(mid)?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|v| v.get("typ").and_then(|x| x.as_str()).map(|s| s.to_string()))
}

fn kimi_home() -> PathBuf {
    if let Ok(h) = std::env::var("KIMI_CODE_HOME") {
        if !h.is_empty() {
            return PathBuf::from(h);
        }
    }
    let up = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
    PathBuf::from(up).join(".kimi-code")
}

pub fn kimi_creds_path() -> PathBuf {
    if let Ok(p) = std::env::var("DSHPET_KIMI_CODE_CREDS") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    kimi_home().join("credentials").join("kimi-code.json")
}

fn read_value(path: &PathBuf) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn field_f64(v: &Value, key: &str) -> f64 {
    v.get(key)
        .and_then(|x| x.as_f64().or_else(|| x.as_str()?.parse::<f64>().ok()))
        .unwrap_or(0.0)
}

fn oauth_token_url() -> String {
    if let Ok(u) = std::env::var("DSHPET_KIMI_OAUTH_URL") {
        if !u.is_empty() {
            return u;
        }
    }
    let host = env_or("KIMI_CODE_OAUTH_HOST", &env_or("KIMI_OAUTH_HOST", "https://auth.kimi.com"));
    format!("{}/api/oauth/token", host.trim_end_matches('/'))
}

pub fn usages_url() -> String {
    env_or("DSHPET_KIMI_USAGES_URL", "https://api.kimi.com/coding/v1/usages")
}

fn stats_url() -> String {
    env_or(
        "DSHPET_KIMI_URL",
        "https://www.kimi.com/apiv2/kimi.gateway.membership.v2.MembershipService/GetSubscriptionStats",
    )
}

fn desktop_refresh_url() -> String {
    env_or("DSHPET_KIMI_REFRESH_URL", "https://auth.kimi.com/api/account.gateway.v1.AuthService/RefreshToken")
}

fn oauth_refresh(rt: &str) -> Result<(String, String, f64, i64), (u32, String)> {
    let client = env_or("DSHPET_KIMI_OAUTH_CLIENT", DEFAULT_CLIENT_ID);
    let form = format!(
        "client_id={}&grant_type=refresh_token&refresh_token={}",
        url_encode(&client),
        url_encode(rt)
    );
    let mut headers = vec![
        ("Accept".to_string(), "application/json".to_string()),
        ("User-Agent".to_string(), "kimi-code-probe/1.0".to_string()),
        ("X-Msh-Platform".to_string(), "Windows".to_string()),
        ("X-Msh-Version".to_string(), "1.0.0".to_string()),
    ];
    let dev_path = kimi_home().join("device_id");
    if let Ok(did) = std::fs::read_to_string(dev_path) {
        let did = did.trim();
        if !did.is_empty() {
            headers.push(("X-Msh-Device-Id".to_string(), did.to_string()));
        }
    }
    let resp = http::post(&oauth_token_url(), headers, form.as_bytes(), "application/x-www-form-urlencoded")
        .map_err(|e| (0u32, e))?;
    if !(200..300).contains(&resp.status) {
        return Err((resp.status, format!("oauth refresh HTTP {}", resp.status)));
    }
    let v: Value = serde_json::from_slice(&resp.body).map_err(|_| (resp.status, "oauth bad json".into()))?;
    let at = v.get("access_token").and_then(|x| x.as_str()).unwrap_or("");
    if at.is_empty() {
        return Err((resp.status, "oauth response missing access_token".into()));
    }
    let rt_new = v.get("refresh_token").and_then(|x| x.as_str()).unwrap_or(rt).to_string();
    let exp_in = v.get("expires_in").and_then(|x| x.as_i64()).filter(|x| *x > 0).unwrap_or(900);
    let exp_new = now_unix() + exp_in as f64;
    Ok((at.to_string(), rt_new, exp_new, exp_in))
}

fn persist_kimi_creds(path: &PathBuf, rt_used: &str, at_new: &str, rt_new: &str, exp_new: f64, expires_in: i64) -> bool {
    let Some(cur) = read_value(path) else { return false };
    if cur.get("refresh_token").and_then(|x| x.as_str()).unwrap_or("") != rt_used {
        return false;
    }
    let scope = cur.get("scope").and_then(|x| x.as_str()).unwrap_or("kimi-code");
    let ttype = cur.get("token_type").and_then(|x| x.as_str()).unwrap_or("Bearer");
    let out = json!({
        "access_token": at_new,
        "refresh_token": if rt_new.is_empty() { rt_used } else { rt_new },
        "expires_at": exp_new as i64,
        "scope": scope,
        "token_type": ttype,
        "expires_in": expires_in,
    });
    if let Some(cur2) = read_value(path) {
        if cur2.get("refresh_token").and_then(|x| x.as_str()).unwrap_or("") != rt_used {
            return false;
        }
    }
    match serde_json::to_vec(&out) {
        Ok(bytes) => match atomic_write(path, &bytes) {
            Ok(()) => {
                log("kimi-code oauth token rotated and persisted atomically");
                true
            }
            Err(e) => {
                log(&format!("kimi-code oauth persist failed: {}", e.kind()));
                false
            }
        },
        Err(_) => false,
    }
}

pub fn kimi_code_access_token(force_refresh: bool) -> Result<String, String> {
    let path = kimi_creds_path();
    let cur = read_value(&path).ok_or_else(|| "kimi-code creds file not found".to_string())?;
    let now = now_unix();
    let at = cur.get("access_token").and_then(|x| x.as_str()).unwrap_or("");
    let rt = cur.get("refresh_token").and_then(|x| x.as_str()).unwrap_or("");
    let exp = field_f64(&cur, "expires_at");
    if !force_refresh && !at.is_empty() && exp > now + 60.0 {
        return Ok(at.to_string());
    }
    if rt.is_empty() {
        return Err("kimi-code creds missing refresh_token".into());
    }
    match oauth_refresh(rt) {
        Ok((at_new, rt_new, exp_new, exp_in)) => {
            persist_kimi_creds(&path, rt, &at_new, &rt_new, exp_new, exp_in);
            Ok(at_new)
        }
        Err((status, msg)) => {
            if status == 400 || status == 401 {
                std::thread::sleep(Duration::from_millis(400));
                if let Some(disk) = read_value(&path) {
                    let drt = disk.get("refresh_token").and_then(|x| x.as_str()).unwrap_or("");
                    let dat = disk.get("access_token").and_then(|x| x.as_str()).unwrap_or("");
                    let dexp = field_f64(&disk, "expires_at");
                    if !drt.is_empty() && drt != rt && !dat.is_empty() && dexp > now_unix() + 60.0 {
                        log("kimi-code oauth: concurrent refresh detected, adopting newer file token");
                        return Ok(dat.to_string());
                    }
                }
            }
            Err(msg)
        }
    }
}

pub fn kimi_code_api_key(exe_dir: &PathBuf) -> Option<String> {
    if let Ok(k) = std::env::var("DSHPET_KIMI_CODE_KEY") {
        let k = k.trim().to_string();
        if !k.is_empty() {
            return Some(k);
        }
    }
    let p = exe_dir.join("kimi_code_key.txt");
    std::fs::read_to_string(p)
        .ok()
        .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
        .filter(|s| !s.is_empty())
}

fn read_varint(b: &[u8], pos: &mut usize) -> Option<usize> {
    let mut val: usize = 0;
    let mut shift = 0u32;
    while *pos < b.len() {
        let c = b[*pos];
        *pos += 1;
        val |= ((c & 0x7F) as usize) << shift;
        if c & 0x80 == 0 {
            return Some(val);
        }
        shift += 7;
        if shift > 35 {
            return None;
        }
    }
    None
}

fn decode_ls_value(v: &[u8]) -> Option<String> {
    if v.is_empty() {
        return None;
    }
    if v[0] == 1 {
        return String::from_utf8(v[1..].to_vec()).ok();
    }
    if v[0] == 0 {
        if v.len() < 3 {
            return None;
        }
        let u16s: Vec<u16> = v[1..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16(&u16s).ok();
    }
    String::from_utf8(v.to_vec()).ok()
}

fn find_ls_values(b: &[u8], key: &str) -> Vec<String> {
    let kb = key.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + kb.len() < b.len() {
        if b[i] == kb[0] && &b[i..i + kb.len()] == kb {
            let mut p = i + kb.len();
            if let Some(len) = read_varint(b, &mut p) {
                if len > 0 && len <= 8192 && p + len <= b.len() {
                    if let Some(s) = decode_ls_value(&b[p..p + len]) {
                        if s.len() >= 40 && s.starts_with("eyJ") {
                            out.push(s);
                        }
                    }
                }
            }
            i += kb.len();
        } else {
            i += 1;
        }
    }
    out
}

fn first_jwt(seg: &[u8]) -> Option<String> {
    for i in 0..seg.len().saturating_sub(10) {
        if seg[i] == b'e' && seg[i + 1] == b'y' && seg[i + 2] == b'J' {
            let mut end = i + 3;
            while end < seg.len() {
                let c = seg[end];
                if c.is_ascii_alphanumeric() || c == b'.' || c == b'_' || c == b'-' {
                    end += 1;
                } else {
                    break;
                }
            }
            let cand = &seg[i..end];
            if cand.len() >= 60 && cand.iter().filter(|c| **c == b'.').count() >= 2 {
                return std::str::from_utf8(cand).ok().map(|s| s.to_string());
            }
        }
    }
    None
}

fn harvest_tokens(b: &[u8], key: &str) -> Vec<String> {
    let kb = key.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + kb.len() < b.len() {
        if b[i] == kb[0] && &b[i..i + kb.len()] == kb {
            let start = i + kb.len();
            let end = (start + 2000).min(b.len());
            let win = &b[start..end];
            if let Some(t) = first_jwt(win) {
                out.push(t);
            } else {
                let squeezed: Vec<u8> = win.chunks_exact(2).filter(|c| c[1] == 0).map(|c| c[0]).collect();
                if let Some(t) = first_jwt(&squeezed) {
                    out.push(t);
                }
            }
            i = start;
        } else {
            i += 1;
        }
    }
    out
}

fn desktop_ls_dir() -> PathBuf {
    if let Ok(d) = std::env::var("DSHPET_KIMI_LS") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    let ad = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(ad).join("kimi-desktop").join("Local Storage").join("leveldb")
}

fn refresh_desktop_token(rt: &str) -> Result<String, String> {
    let body = json!({ "refreshToken": rt }).to_string();
    let resp = http::post(
        &desktop_refresh_url(),
        vec![
            ("Accept".to_string(), "application/json".to_string()),
            ("Connect-Protocol-Version".to_string(), "1".to_string()),
        ],
        body.as_bytes(),
        "application/json",
    )
    .map_err(|e| e.to_string())?;
    if !(200..300).contains(&resp.status) {
        return Err(format!("RefreshToken HTTP {}", resp.status));
    }
    let v: Value = serde_json::from_slice(&resp.body).map_err(|_| "RefreshToken bad json")?;
    let at = v.get("accessToken").and_then(|x| x.as_str()).unwrap_or("");
    if at.is_empty() {
        return Err("RefreshToken missing accessToken".into());
    }
    Ok(at.to_string())
}

static DESK_TOKEN_CACHE: OnceLock<Mutex<Option<(String, f64)>>> = OnceLock::new();

pub fn read_desktop_token() -> Result<String, String> {
    if let Ok(t) = std::env::var("DSHPET_KIMI_TOKEN") {
        if !t.is_empty() {
            return Ok(t);
        }
    }
    if let Some(cache) = DESK_TOKEN_CACHE.get_or_init(|| Mutex::new(None)).lock().ok() {
        if let Some((tok, exp)) = &*cache {
            if *exp > now_unix() + 20.0 {
                return Ok(tok.clone());
            }
        }
    }

    let dir = desktop_ls_dir();
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let rd = std::fs::read_dir(&dir).map_err(|_| "desktop leveldb dir not found".to_string())?;
    for e in rd.flatten() {
        let p = e.path();
        let meta = match e.metadata() {
            Ok(m) if m.is_file() => m,
            _ => continue,
        };
        if meta.len() == 0 || meta.len() > 8 * 1024 * 1024 {
            continue;
        }
        let mt = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        files.push((mt, p));
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));

    let now = now_unix();
    let mut best_rt: Option<(String, f64)> = None;
    for (_, p) in &files {
        let Ok(b) = std::fs::read(p) else { continue };
        let mut ats = find_ls_values(&b, "access_token");
        if ats.is_empty() {
            ats = harvest_tokens(&b, "access_token");
        }
        let mut rts = find_ls_values(&b, "refresh_token");
        if rts.is_empty() {
            rts = harvest_tokens(&b, "refresh_token");
        }
        let mut file_best: Option<(String, f64)> = None;
        for t in &ats {
            if jwt_typ(t).as_deref() == Some("refresh") {
                continue;
            }
            let e = jwt_exp(t);
            if e <= now + 20.0 {
                continue;
            }
            if file_best.as_ref().map(|x| e > x.1).unwrap_or(true) {
                file_best = Some((t.clone(), e));
            }
        }
        for r in &rts {
            let e = jwt_exp(r);
            if best_rt.as_ref().map(|x| e > x.1).unwrap_or(true) {
                best_rt = Some((r.clone(), e));
            }
        }
        // First file (newest mtime) with a still-valid access token wins.
        if let Some((t, _)) = file_best {
            return Ok(t);
        }
    }

    if let Some((rt, rexp)) = best_rt {
        if rexp > now + 60.0 {
            let fresh = refresh_desktop_token(&rt)?;
            let exp = {
                let e = jwt_exp(&fresh);
                if e > now { e } else { now + 900.0 }
            };
            if let Ok(mut c) = DESK_TOKEN_CACHE.get_or_init(|| Mutex::new(None)).lock() {
                *c = Some((fresh.clone(), exp));
            }
            log("desktop token self-refreshed in memory only");
            return Ok(fresh);
        }
    }
    Err("no valid desktop access_token".into())
}

pub fn fetch_usages(bearer: &str) -> Result<Vec<u8>, String> {
    let r = http::get_json(&usages_url(), bearer, &[])?;
    if !(200..300).contains(&r.status) {
        return Err(format!("HTTP {}", r.status));
    }
    Ok(r.body)
}

pub fn fetch_desktop_stats(token: &str) -> Result<Vec<u8>, String> {
    let r = http::post(
        &stats_url(),
        vec![
            ("Authorization".to_string(), format!("Bearer {}", token)),
            ("Accept".to_string(), "application/json".to_string()),
            ("Connect-Protocol-Version".to_string(), "1".to_string()),
        ],
        b"{}",
        "application/json",
    )
    .map_err(|e| e.to_string())?;
    if !(200..300).contains(&r.status) {
        return Err(format!("HTTP {}", r.status));
    }
    Ok(r.body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wal_and_harvest_parsing() {
        let fake = "eyJhbGciOiJIUzI1NiJ9.eyJleHAiOjE3OTAwMDAwMDB9.signaturepart_extra_chars_0123456789abcdef";
        let mut buf = Vec::new();
        buf.extend_from_slice(b"\x01\x0b");
        buf.extend_from_slice(b"access_token");
        let val = format!("\x01{}", fake);
        buf.push(val.len() as u8);
        buf.extend_from_slice(val.as_bytes());
        let found = find_ls_values(&buf, "access_token");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0], fake);
        let long_fake = format!("eyJ{}.{}.zzzz", "a".repeat(30), "b".repeat(30));
        let payload = format!("xx access_token \x00\x04{} not", long_fake);
        let harv = harvest_tokens(payload.as_bytes(), "access_token");
        assert_eq!(harv.len(), 1, "harv len mismatch");
        assert_eq!(harv[0], long_fake);
    }
}
