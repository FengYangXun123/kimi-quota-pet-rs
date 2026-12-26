use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn local_hour() -> u32 {
    unsafe { windows::Win32::System::SystemInformation::GetLocalTime().wHour as u32 }
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

struct LoggerState {
    len: u64,
    last_msg: String,
    suppressed: u32,
}

struct Logger {
    path: PathBuf,
    state: Mutex<LoggerState>,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

pub fn init_log(dir: &Path) {
    let path = dir.join("kimi_pet_rs.log");
    let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let _ = LOGGER.set(Logger {
        path,
        state: Mutex::new(LoggerState { len, last_msg: String::new(), suppressed: 0 }),
    });
}

pub fn log(msg: &str) {
    let Some(l) = LOGGER.get() else { return };
    let mut st = l.state.lock().unwrap_or_else(|e| e.into_inner());
    let now_s = local_ts_string();
    if msg == st.last_msg {
        st.suppressed += 1;
        if st.suppressed % 20 != 1 {
            return;
        }
    }
    let line = if st.suppressed > 1 {
        format!("{} (repeated {}x): {}\r\n", now_s, st.suppressed, msg)
    } else {
        format!("{} {}\r\n", now_s, msg)
    };
    st.last_msg = msg.to_string();
    st.suppressed = 0;
    let bytes = line.as_bytes();
    if st.len + bytes.len() as u64 > MAX_LOG_BYTES {
        let bak = l.path.with_extension("log.1");
        let _ = std::fs::remove_file(&bak);
        let _ = std::fs::rename(&l.path, &bak);
        st.len = 0;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&l.path) {
        if f.write_all(bytes).is_ok() {
            st.len += bytes.len() as u64;
        }
    }
}

fn local_ts_string() -> String {
    unsafe {
        let t = windows::Win32::System::SystemInformation::GetLocalTime();
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        )
    }
}

pub fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp: PathBuf = {
        let mut s = path.as_os_str().to_os_string();
        s.push(format!(".tmp.{}.{}", std::process::id(), seq));
        PathBuf::from(s)
    };
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    let old_w = wide(&path.to_string_lossy());
    let tmp_w = wide(&tmp.to_string_lossy());
    let ok = unsafe {
        MoveFileExW(
            PCWSTR(tmp_w.as_ptr()),
            PCWSTR(old_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    match ok {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(io::Error::new(io::ErrorKind::Other, e.message().to_string()))
        }
    }
}

fn days_from_civil(mut y: i64, m: i64, d: i64) -> i64 {
    y -= if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

fn days_in_month(y: i64, m: i64) -> i64 {
    let next_m = if m == 12 { 1 } else { m + 1 };
    let next_y = if m == 12 { y + 1 } else { y };
    days_from_civil(next_y, next_m, 1) - days_from_civil(y, m, 1)
}

pub fn month_elapsed_frac(end_unix: f64, now_unix: f64) -> f64 {
    if !end_unix.is_finite() {
        return -1.0;
    }
    let end = end_unix.floor() as i64;
    let days = end.div_euclid(86400);
    let secs_day = end.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    let (py, pm) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
    let pd = d.min(days_in_month(py, pm));
    let start = days_from_civil(py, pm, pd) * 86400 + secs_day;
    let span = end - start;
    if span <= 0 {
        return -1.0;
    }
    ((now_unix - start as f64) / span as f64).clamp(0.0, 1.0)
}

pub fn iso8601_to_unix(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.len() < 19 {
        return None;
    }
    let b = s.as_bytes();
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: i64 = s.get(5..7)?.parse().ok()?;
    let day: i64 = s.get(8..10)?.parse().ok()?;
    let hh: i64 = s.get(11..13)?.parse().ok()?;
    let mm: i64 = s.get(14..16)?.parse().ok()?;
    let ss: i64 = s.get(17..19)?.parse().ok()?;
    if b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') {
        return None;
    }
    let mut rest = &s[19..];
    let mut frac = 0.0f64;
    if rest.starts_with('.') {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        frac = format!("0{}", &rest[..end]).parse().unwrap_or(0.0);
        rest = &rest[end..];
    }
    let mut tz_sec = 0i64;
    if rest.starts_with('+') || rest.starts_with('-') {
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let t = rest[1..].replace(':', "");
        if t.len() >= 4 {
            let th: i64 = t[0..2].parse().ok()?;
            let tm: i64 = t[2..4].parse().ok()?;
            tz_sec = sign * (th * 3600 + tm * 60);
        }
    }
    let days = days_from_civil(year, month, day);
    Some((days * 86400 + hh * 3600 + mm * 60 + ss - tz_sec) as f64 + frac)
}

pub fn value_unix(v: Option<&serde_json::Value>) -> Option<f64> {
    match v {
        Some(serde_json::Value::String(s)) => iso8601_to_unix(s),
        Some(serde_json::Value::Number(n)) => {
            let f = n.as_f64()?;
            if f > 1e12 { Some(f / 1000.0) } else { Some(f) }
        }
        _ => None,
    }
}

pub fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string())
}

pub fn base_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso8601_offsets_and_z() {
        assert_eq!(iso8601_to_unix("1970-01-01T00:00:00Z"), Some(0.0));
        assert_eq!(iso8601_to_unix("2024-01-01T00:00:00Z"), Some(1704067200.0));
        assert_eq!(iso8601_to_unix("2024-01-01T08:00:00+08:00"), Some(1704067200.0));
    }

    #[test]
    fn month_window_clamps_day() {
        // 2026-05-31T00:00:00Z minus one month -> 2026-04-30T00:00:00Z (30 days span)
        let end = iso8601_to_unix("2026-05-31T00:00:00Z").unwrap();
        let start = iso8601_to_unix("2026-04-30T00:00:00Z").unwrap();
        let mid = start + (end - start) / 2.0;
        let f = month_elapsed_frac(end, mid);
        assert!((f - 0.5).abs() < 1e-6, "f={}", f);
    }
}
