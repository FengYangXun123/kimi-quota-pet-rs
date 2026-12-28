use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Once;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::GdiPlus::RectF;

use crate::ball_assets;
use crate::gp::{self, Font, FontFamily, Graphics, Path as GpPath, StringFormat, draw_text_in_rect, measure_text, argb};
use crate::quota::Reading;
use crate::render::LayoutBox;
use crate::util;

pub struct BallCache {
    pub key: String,
    pub fps: f32,
    pub images: Vec<gp::Image>,
}

impl BallCache {
    pub fn new() -> Self {
        Self { key: String::new(), fps: 24.0, images: Vec::new() }
    }

    pub fn ensure(&mut self, key: &str) {
        if self.key == key && !self.images.is_empty() {
            return;
        }
        if let Some(seq) = ball_assets::find_seq(key) {
            let mut imgs = Vec::with_capacity(seq.frames.len());
            for bytes in seq.frames {
                if let Ok(im) = gp::Image::from_png_bytes(bytes) {
                    imgs.push(im);
                }
            }
            if !imgs.is_empty() {
                self.images = imgs;
                self.key = key.to_string();
                self.fps = seq.fps.max(1.0);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.images.len()
    }
}

pub fn step_loop(frame: &mut usize, acc: &mut f64, dt: f64, fps: f32, len: usize) -> bool {
    if len == 0 {
        *frame = 0;
        *acc = 0.0;
        return false;
    }
    if *frame >= len {
        *frame = 0;
    }
    let step_dur = 1.0 / fps.max(1.0) as f64;
    *acc += dt.max(0.0).min(0.25);
    let mut changed = false;
    let mut guard = 0;
    while *acc + 1e-9 >= step_dur && guard < 16 {
        *acc = (*acc - step_dur).max(0.0);
        *frame = (*frame + 1) % len;
        changed = true;
        guard += 1;
    }
    changed
}

pub fn step_once(frame: &mut usize, acc: &mut f64, dt: f64, fps: f32, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let step_dur = 1.0 / fps.max(1.0) as f64;
    *acc += dt.max(0.0).min(0.25);
    let mut finished = false;
    let mut guard = 0;
    while *acc + 1e-9 >= step_dur && guard < 16 {
        *acc = (*acc - step_dur).max(0.0);
        *frame += 1;
        guard += 1;
        if *frame >= len {
            *frame = len - 1;
            finished = true;
            *acc = 0.0;
            break;
        }
    }
    finished
}

pub fn base_anim_key(stale: bool, low_quota: bool, busy: bool, auto_state: bool) -> &'static str {
    if stale {
        "idle_gray"
    } else if low_quota {
        "idle_red"
    } else if busy && auto_state {
        "focus"
    } else {
        "idle"
    }
}

pub fn ball_badge_height(px: i32, show_badge: bool) -> i32 {
    if show_badge {
        (26.0 * (px as f32 / 150.0).clamp(0.75, 1.3)).round() as i32
    } else {
        0
    }
}

pub fn ball_badge_text(reading: Option<&Reading>, stale: bool) -> String {
    if stale {
        return "离线".into();
    }
    match reading {
        Some(r) => {
            let s5 = r.p5h_rem_pct
                .map(|rem| format!("{:.0}", (100.0 - rem).clamp(0.0, 100.0)))
                .unwrap_or_else(|| "--".into());
            format!("5h {}% · 月剩 {:.1}%", s5, r.remaining)
        }
        None => "读取中".into(),
    }
}

pub fn render_ball_frame(
    g: &Graphics,
    images: &[gp::Image],
    frame: usize,
    lb: &LayoutBox,
    px: i32,
    badge_text: Option<&str>,
    bob_y: f32,
) {
    g.clear(0);
    g.set_quality();
    if !images.is_empty() {
        let im = &images[frame.min(images.len() - 1)];
        g.draw_image_rect_f(im, lb.ml as f32, lb.mt as f32 + bob_y, px as f32, px as f32);
    }
    if let Some(text) = badge_text {
        let bh = ball_badge_height(px, true).max(16) as f32;
        let max_pw = (lb.cw as f32 - 6.0).max(64.0);
        let fam = FontFamily::new("Microsoft YaHei");
        let fmt = StringFormat::typographic_center();
        let scale = (px as f32 / 150.0).clamp(0.75, 1.3);
        let mut em = (11.5 * scale).max(8.5);
        let mut tw = 0.0;
        let mut probe_font = Font::new(&fam, em, false);
        tw = measure_text(g, text, &probe_font, &fmt).0;
        while em > 8.0 && tw + 16.0 > max_pw {
            em -= 0.8;
            probe_font = Font::new(&fam, em, false);
            tw = measure_text(g, text, &probe_font, &fmt).0;
        }
        let font = Font::new(&fam, em, false);
        let pw = ((tw + 16.0).min(max_pw)).max(bh);
        let x = (lb.cw as f32 - pw) / 2.0;
        let y = lb.mt as f32 + px as f32 + 3.0;
        let pill = GpPath::pill(x, y, pw, bh);
        g.fill_path(argb(224, 20, 32, 58), &pill);
        g.draw_path(argb(80, 210, 228, 255), 1.0, true, &pill);
        draw_text_in_rect(
            g,
            text,
            &font,
            argb(255, 240, 247, 255),
            RectF { X: x, Y: y - 1.0, Width: pw, Height: bh + 2.0 },
            &fmt,
        );
    }
    g.flush();
}

static ACT_BUSY: AtomicBool = AtomicBool::new(false);
static ACT_DONE_PULSE: AtomicU64 = AtomicU64::new(0);
static ACT_STARTED: Once = Once::new();

pub fn start_activity_monitor() {
    ACT_STARTED.call_once(|| {
        std::thread::spawn(|| {
            let mut prev_busy = false;
            let mut busy_since: Option<Instant> = None;
            loop {
                match fetch_local_busy() {
                    Some(busy) => {
                        ACT_BUSY.store(busy, Ordering::Relaxed);
                        if busy && !prev_busy {
                            busy_since = Some(Instant::now());
                        } else if !busy && prev_busy {
                            if let Some(bs) = busy_since {
                                if bs.elapsed().as_secs_f64() >= 1.5 {
                                    ACT_DONE_PULSE.fetch_add(1, Ordering::Relaxed);
                                    util::log("activity: kimi code turn finished -> ball celebrate");
                                }
                            }
                            busy_since = None;
                        }
                        prev_busy = busy;
                    }
                    None => {
                        ACT_BUSY.store(false, Ordering::Relaxed);
                        prev_busy = false;
                        busy_since = None;
                    }
                }
                std::thread::sleep(Duration::from_millis(1200));
            }
        });
    });
}

pub fn kimi_busy() -> bool {
    ACT_BUSY.load(Ordering::Relaxed)
}

pub fn done_pulse() -> u64 {
    ACT_DONE_PULSE.load(Ordering::Relaxed)
}

fn kimi_home_dir() -> PathBuf {
    if let Ok(h) = std::env::var("KIMI_CODE_HOME") {
        if !h.is_empty() {
            return PathBuf::from(h);
        }
    }
    let up = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
    PathBuf::from(up).join(".kimi-code")
}

fn fetch_local_busy() -> Option<bool> {
    let home = kimi_home_dir();
    let token = std::fs::read_to_string(home.join("server.token")).ok()?;
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    let inst_dir = home.join("server").join("instances");
    let mut metas: Vec<(std::time::SystemTime, i64)> = Vec::new();
    let rd = std::fs::read_dir(&inst_dir).ok()?;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(bytes) = std::fs::read(&p) else { continue };
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else { continue };
        let Some(port) = v.get("port").and_then(|x| x.as_i64()) else { continue };
        if port <= 0 || port > 65535 {
            continue;
        }
        let mt = entry.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        metas.push((mt, port));
    }
    metas.sort_by(|a, b| b.0.cmp(&a.0));
    metas.dedup_by_key(|x| x.1);

    for (_, port) in metas.into_iter().take(3) {
        let url = format!("http://127.0.0.1:{}/api/v1/sessions", port);
        if let Ok(resp) = crate::http::get_json(&url, token, &[]) {
            if !(200..300).contains(&resp.status) {
                continue;
            }
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(&resp.body) else { continue };
            let Some(items) = v.get("data").and_then(|d| d.get("items")).and_then(|x| x.as_array()) else { continue };
            let mut busy = false;
            for it in items {
                if it.get("archived").and_then(|a| a.as_bool()).unwrap_or(false) {
                    continue;
                }
                if let Some(act) = it.get("activity").and_then(|a| a.as_str()) {
                    if act != "idle" {
                        busy = true;
                        break;
                    }
                }
            }
            return Some(busy);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_cursor_wraps_and_keeps_phase() {
        let mut f = 0usize;
        let mut acc = 0.0;
        // 24fps -> step is 1/24s; advance by 3/24s at once
        let changed = step_loop(&mut f, &mut acc, 3.0 / 24.0, 24.0, 5);
        assert!(changed);
        assert_eq!(f, 3);
        step_loop(&mut f, &mut acc, 3.0 / 24.0, 24.0, 5);
        assert_eq!(f, 1);
        assert!(acc.abs() < 1e-6);
    }

    #[test]
    fn oneshot_cursor_stops_at_last_frame() {
        let mut f = 0usize;
        let mut acc = 0.0;
        let mut done = false;
        for _ in 0..10 {
            done = step_once(&mut f, &mut acc, 1.0 / 10.0, 10.0, 4);
            if done { break; }
        }
        assert!(done);
        assert_eq!(f, 3);
    }

    #[test]
    fn base_state_priority() {
        assert_eq!(base_anim_key(true, true, true, true), "idle_gray");
        assert_eq!(base_anim_key(false, true, true, true), "idle_red");
        assert_eq!(base_anim_key(false, false, true, true), "focus");
        assert_eq!(base_anim_key(false, false, true, false), "idle");
        assert_eq!(base_anim_key(false, false, false, true), "idle");
    }

    #[test]
    fn badge_text_format() {
        assert_eq!(ball_badge_text(None, true), "离线");
        assert_eq!(ball_badge_text(None, false), "读取中");
        let r = Reading { remaining: 19.23, is_plan: true, month_reset_at: None, p5h_rem_pct: Some(82.3), reset5h_at: None, source: "t".into() };
        assert_eq!(ball_badge_text(Some(&r), false), "5h 18% · 月剩 19.2%");
    }

    #[test]
    fn embedded_sequences_exist() {
        for key in ["idle", "idle_alt", "focus", "click", "double_click", "angry", "idle_red", "idle_gray"] {
            let s = ball_assets::find_seq(key).expect("sequence must exist");
            assert!(!s.frames.is_empty());
            assert!(s.fps >= 1.0);
        }
    }
}
