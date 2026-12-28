use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use windows::core::PCWSTR;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER};

use crate::util::{atomic_write, log, wide};

fn default_px() -> i32 { 340 }
fn default_micro_px() -> i32 { 160 }
fn default_corner() -> String { "right".into() }
fn default_volume() -> i32 { 80 }
fn default_poll_ms() -> u64 { 10_000 }
fn default_night_in() -> u32 { 23 }
fn default_night_out() -> u32 { 6 }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub px: i32,
    pub micro_px: i32,
    pub micro: bool,
    pub corner: String,
    pub pos_x: Option<i32>,
    pub pos_y: Option<i32>,
    pub micro_pos_x: Option<i32>,
    pub micro_pos_y: Option<i32>,
    pub flip: bool,
    pub micro_flip: bool,
    pub dark: bool,
    pub sound: bool,
    pub volume: i32,
    pub poll_ms: u64,
    pub night: bool,
    pub night_in: u32,
    pub night_out: u32,
    pub ball: bool,
    pub ball_px: i32,
    pub ball_badge: bool,
    pub ball_auto_state: bool,
    pub ball_lively: bool,
    pub ball_pos_x: Option<i32>,
    pub ball_pos_y: Option<i32>,
    pub companion: bool,
    pub companion_px: i32,
    pub companion_pos_x: Option<i32>,
    pub companion_pos_y: Option<i32>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            px: default_px(),
            micro_px: default_micro_px(),
            micro: false,
            corner: default_corner(),
            pos_x: None,
            pos_y: None,
            micro_pos_x: None,
            micro_pos_y: None,
            flip: false,
            micro_flip: false,
            dark: false,
            sound: true,
            volume: default_volume(),
            poll_ms: default_poll_ms(),
            night: true,
            night_in: default_night_in(),
            night_out: default_night_out(),
            ball: false,
            ball_px: 165,
            ball_badge: true,
            ball_auto_state: true,
            ball_lively: true,
            ball_pos_x: None,
            ball_pos_y: None,
            companion: false,
            companion_px: 160,
            companion_pos_x: None,
            companion_pos_y: None,
        }
    }
}

impl Settings {
    pub fn normalize(&mut self) {
        self.px = self.px.clamp(80, 1024);
        self.micro_px = self.micro_px.clamp(80, 800);
        self.volume = self.volume.clamp(0, 100);
        self.poll_ms = self.poll_ms.clamp(2000, 120_000);
        if self.corner != "left" && self.corner != "right" && self.corner != "free" {
            self.corner = "right".into();
        }
        self.ball_px = self.ball_px.clamp(80, 360);
        self.companion_px = self.companion_px.clamp(80, 360);
    }
}

pub struct SettingsStore {
    pub path: PathBuf,
    pub settings: Settings,
    pub last_mtime: Option<SystemTime>,
}

impl SettingsStore {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("settings.json");
        let mut settings = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Settings>(&b).ok())
            .unwrap_or_default();
        settings.normalize();
        let last_mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        SettingsStore { path, settings, last_mtime }
    }

    pub fn save(&mut self) {
        self.settings.normalize();
        match serde_json::to_vec_pretty(&self.settings) {
            Ok(b) => {
                if let Err(e) = atomic_write(&self.path, &b) {
                    log(&format!("settings save failed: {}", e.kind()));
                }
            }
            Err(_) => {}
        }
        self.last_mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
    }

    pub fn reload_if_changed(&mut self) -> Option<Settings> {
        let m = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        if m.is_some() && m != self.last_mtime {
            self.last_mtime = m;
            if let Ok(b) = std::fs::read(&self.path) {
                if let Ok(mut s) = serde_json::from_slice::<Settings>(&b) {
                    s.normalize();
                    self.settings = s.clone();
                    return Some(s);
                }
            }
        }
        None
    }
}

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "KimiQuotaPetRust";

pub fn is_autostart() -> bool {
    unsafe {
        let sub = wide(RUN_SUBKEY);
        let mut hkey: HKEY = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), None, KEY_QUERY_VALUE, &mut hkey).0 != 0 {
            return false;
        }
        let name = wide(RUN_VALUE);
        let mut ty = REG_VALUE_TYPE::default();
        let mut size: u32 = 512;
        let mut buf = [0u8; 512];
        let r = RegQueryValueExW(hkey, PCWSTR(name.as_ptr()), None, Some(&mut ty), Some(buf.as_mut_ptr()), Some(&mut size));
        let _ = RegCloseKey(hkey);
        r.0 == 0
    }
}

pub fn set_autostart(enable: bool) -> Result<(), String> {
    unsafe {
        let sub = wide(RUN_SUBKEY);
        let mut hkey: HKEY = HKEY::default();
        let err = RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), None, KEY_SET_VALUE, &mut hkey);
        if err.0 != 0 {
            return Err(format!("RegOpenKeyExW error {}", err.0));
        }
        let name = wide(RUN_VALUE);
        let result = if enable {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let cmd = format!("\"{}\"", exe.to_string_lossy());
            let u16s: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes: Vec<u8> = u16s.iter().flat_map(|u| u.to_le_bytes()).collect();
            let r = RegSetValueExW(hkey, PCWSTR(name.as_ptr()), None, REG_SZ, Some(&bytes));
            if r.0 == 0 { Ok(()) } else { Err(format!("RegSetValueExW error {}", r.0)) }
        } else {
            let r = RegDeleteValueW(hkey, PCWSTR(name.as_ptr()));
            if r.0 == 0 || r.0 == 2 { Ok(()) } else { Err(format!("RegDeleteValueW error {}", r.0)) }
        };
        let _ = RegCloseKey(hkey);
        result
    }
}

pub fn update_companion_saved(dir: &Path, px: i32, x: i32, y: i32, open_flag: Option<bool>) {
    let mut st = SettingsStore::load(dir);
    st.settings.companion_px = px.clamp(80, 360);
    st.settings.companion_pos_x = Some(x);
    st.settings.companion_pos_y = Some(y);
    if let Some(f) = open_flag {
        st.settings.companion = f;
    }
    st.save();
}
