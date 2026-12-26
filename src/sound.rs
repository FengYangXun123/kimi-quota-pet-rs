use std::path::{Path, PathBuf};

use windows::Win32::Media::Multimedia::mciSendStringW;

use crate::util::{log, wide};

pub struct SoundPool {
    enabled: bool,
    volume: i32,
    opened: Vec<String>,
    next: usize,
    warn_alias: String,
    has_warn: bool,
}

fn mci(cmd: &str) -> u32 {
    let w = wide(cmd);
    unsafe { mciSendStringW(windows::core::PCWSTR(w.as_ptr()), None, None) }
}

impl SoundPool {
    pub fn new(exe_dir: &Path, enabled: bool, volume: i32) -> SoundPool {
        let mp3: PathBuf = exe_dir.join("hit.mp3");
        if !mp3.exists() {
            if let Err(e) = std::fs::write(&mp3, include_bytes!("../assets/hit.mp3")) {
                log(&format!("hit.mp3 extract failed: {}", e.kind()));
            }
        }
        let mut opened = Vec::new();
        if mp3.exists() {
            for i in 0..4 {
                let alias = format!("kprs{}", i);
                let cmd = format!("open \"{}\" type mpegvideo alias {}", mp3.display(), alias);
                if mci(&cmd) == 0 {
                    opened.push(alias);
                }
            }
        }
        let warn_alias = "kprs_warn".to_string();
        let has_warn = if mp3.exists() {
            mci(&format!("open \"{}\" type mpegvideo alias {}", mp3.display(), warn_alias)) == 0
        } else {
            false
        };
        if opened.is_empty() {
            log("sound pool: MCI failed to open hit.mp3 (sound disabled)");
        }
        SoundPool {
            enabled,
            volume: volume.clamp(0, 100),
            opened,
            next: 0,
            warn_alias,
            has_warn,
        }
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }

    pub fn set_volume(&mut self, vol: i32) {
        self.volume = vol.clamp(0, 100);
    }

    pub fn play_hit(&mut self, volume_pct: i32) {
        if !self.enabled || self.opened.is_empty() || volume_pct <= 0 {
            return;
        }
        let vol = (volume_pct.clamp(0, 100) * 10).min(1000);
        let alias = &self.opened[self.next % self.opened.len()];
        self.next += 1;
        mci(&format!("setaudio {} volume to {}", alias, vol));
        mci(&format!("seek {} to start", alias));
        mci(&format!("play {}", alias));
    }

    pub fn play_warn(&mut self) {
        if !self.enabled || !self.has_warn || self.volume <= 0 {
            return;
        }
        let vol = (self.volume * 6).min(600);
        mci(&format!("setaudio {} volume to {}", self.warn_alias, vol));
        mci(&format!("seek {} to start", self.warn_alias));
        mci(&format!("play {}", self.warn_alias));
    }
}

impl Drop for SoundPool {
    fn drop(&mut self) {
        for a in &self.opened {
            mci(&format!("close {}", a));
        }
        if self.has_warn {
            mci(&format!("close {}", self.warn_alias));
        }
    }
}
