use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Once;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::GdiPlus::{PointF, RectF};

use crate::ball_assets;
use crate::gp::{self, Font, FontFamily, Graphics, Path as GpPath, StringFormat, draw_text_in_rect, measure_text, argb};
use crate::quota::Reading;
use crate::render::LayoutBox;
use crate::util;

pub struct BallCache {
    pub key: String,
    pub images: Vec<gp::Image>,
    pub ms: Vec<u32>,
}

impl BallCache {
    pub fn new() -> Self {
        Self { key: String::new(), images: Vec::new(), ms: Vec::new() }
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
                self.ms = if seq.ms.len() == seq.frames.len() {
                    seq.ms.to_vec()
                } else {
                    vec![1000 / 24; seq.frames.len()]
                };
            }
        }
    }

    pub fn len(&self) -> usize {
        self.images.len()
    }

    pub fn frame_ms(&self, frame: usize) -> f64 {
        if self.ms.is_empty() {
            return 1000.0 / 24.0;
        }
        self.ms[frame % self.ms.len()] as f64
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct StepResult {
    pub changed: bool,
    pub finished: bool,
}

/// Advances a frame cursor using per-frame millisecond durations.
/// When `loop_mode` is true, wraps modulo `total_frames`. Otherwise stops at `total_frames - 1`
/// and sets `finished = true` once `total_frames` frames have elapsed.
pub fn step_frames_ms(
    frame: &mut usize,
    acc_ms: &mut f64,
    dt_s: f64,
    ms: &[u32],
    total_frames: usize,
    loop_mode: bool,
) -> StepResult {
    let len = ms.len().max(1);
    if total_frames == 0 {
        *frame = 0;
        *acc_ms = 0.0;
        return StepResult { changed: false, finished: true };
    }
    if *frame >= total_frames {
        *frame = if loop_mode { 0 } else { total_frames - 1 };
    }
    if ms.is_empty() {
        *acc_ms = 0.0;
        return StepResult { changed: false, finished: !loop_mode };
    }
    *acc_ms += dt_s.clamp(0.0, 0.25) * 1000.0;
    let mut res = StepResult::default();
    let mut guard = 0;
    loop {
        let cur_ms = ms[(*frame % len).min(len - 1)].max(8) as f64;
        if *acc_ms + 1e-6 < cur_ms || guard >= 24 {
            break;
        }
        *acc_ms = (*acc_ms - cur_ms).max(0.0);
        *frame += 1;
        res.changed = true;
        guard += 1;
        if *frame >= total_frames {
            if loop_mode {
                *frame %= total_frames;
            } else {
                *frame = total_frames - 1;
                *acc_ms = 0.0;
                res.finished = true;
                break;
            }
        }
    }
    res
}

#[derive(Debug, Clone, Copy)]
pub struct JellySpring {
    pub sx: f32,
    pub sy: f32,
    pub vx: f32,
    pub vy: f32,
    pub lean: f32,
    pub vlean: f32,
}

impl Default for JellySpring {
    fn default() -> Self {
        Self { sx: 1.0, sy: 1.0, vx: 0.0, vy: 0.0, lean: 0.0, vlean: 0.0 }
    }
}

impl JellySpring {
    pub fn impulse(&mut self, vy_imp: f32, lean_imp: f32) {
        self.vy += vy_imp;
        // Counter-stretch horizontally so an impulse preserves apparent area.
        self.vx -= vy_imp;
        self.vlean += lean_imp;
    }

    pub fn update(&mut self, dt: f64, target_sx: f32, target_sy: f32, target_lean: f32) {
        let dt = dt.clamp(0.0, 0.08);
        if dt <= 0.0 {
            return;
        }
        let steps = ((dt / (1.0 / 240.0)).ceil() as usize).clamp(1, 32);
        let h = (dt / steps as f64) as f32;
        let w = 25.0f32;
        let z = 0.44f32;
        let wl = 20.0f32;
        let zl = 0.52f32;
        for _ in 0..steps {
            let ax = w * w * (target_sx - self.sx) - 2.0 * z * w * self.vx;
            let ay = w * w * (target_sy - self.sy) - 2.0 * z * w * self.vy;
            self.vx += ax * h;
            self.vy += ay * h;
            self.sx += self.vx * h;
            self.sy += self.vy * h;
            let al = wl * wl * (target_lean - self.lean) - 2.0 * zl * wl * self.vlean;
            self.vlean += al * h;
            self.lean += self.vlean * h;
        }
        let clamped_sx = self.sx.clamp(0.68, 1.38);
        let clamped_sy = self.sy.clamp(0.68, 1.38);
        if clamped_sx != self.sx {
            self.vx = 0.0;
        }
        if clamped_sy != self.sy {
            self.vy = 0.0;
        }
        self.sx = clamped_sx;
        self.sy = clamped_sy;
        self.lean = self.lean.clamp(-0.30, 0.30);
        if !self.sx.is_finite() || !self.sy.is_finite() {
            self.sx = 1.0;
            self.sy = 1.0;
            self.vx = 0.0;
            self.vy = 0.0;
        }
        if !self.lean.is_finite() {
            self.lean = 0.0;
            self.vlean = 0.0;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoAction {
    Wobble,
    Hop,
    Sleepy,
    Sparkle,
    Nod,
}

pub fn next_rand_u64(seed: &mut u64) -> u64 {
    if *seed == 0 {
        *seed = 0x9E3779B97F4A7C15;
    }
    let mut x = *seed;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *seed = x;
    x
}

pub fn pick_auto(seed: &mut u64, busy: bool) -> AutoAction {
    let r = (next_rand_u64(seed) % 100) as u32;
    if busy {
        return match r {
            0..=44 => AutoAction::Nod,
            45..=69 => AutoAction::Wobble,
            70..=94 => AutoAction::Sparkle,
            _ => AutoAction::Sleepy,
        };
    }
    match r {
        0..=27 => AutoAction::Wobble,
        28..=52 => AutoAction::Hop,
        53..=70 => AutoAction::Sparkle,
        71..=87 => AutoAction::Sleepy,
        _ => AutoAction::Nod,
    }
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

/// Transparent margins around the nominal `px × px` sprite box.
/// Returns `(ml, mt, cw, ch)`; the nominal sprite origin stays at `(lb.ml, lb.mt)`.
pub fn ball_layout(px: i32, show_badge: bool) -> (i32, i32, i32, i32) {
    let ml = (px as f32 * 0.24).round() as i32 + 10;
    let mt = (px as f32 * 0.36).round() as i32 + 10;
    let bh = ball_badge_height(px, show_badge);
    (ml, mt, ml * 2 + px, mt + px + bh + 8)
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

pub struct BallFx {
    pub sx: f32,
    pub sy: f32,
    pub lean: f32,
    pub lift_y: f32,
    pub stars_t: f64,
    pub bubble: Option<(String, f32)>,
}

impl Default for BallFx {
    fn default() -> Self {
        Self { sx: 1.0, sy: 1.0, lean: 0.0, lift_y: 0.0, stars_t: -1.0, bubble: None }
    }
}

fn draw_sparkle(g: &Graphics, cx: f32, cy: f32, r: f32, alpha: f32) {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    if a == 0 || r < 1.0 {
        return;
    }
    g.fill_ellipse(argb(a / 3, 255, 214, 90), cx - r * 1.35, cy - r * 1.35, r * 2.7, r * 2.7);
    g.fill_ellipse(argb(a, 255, 206, 56), cx - r, cy - r * 0.24, r * 2.0, r * 0.48);
    g.fill_ellipse(argb(a, 255, 206, 56), cx - r * 0.24, cy - r, r * 0.48, r * 2.0);
    g.fill_ellipse(argb(a, 255, 252, 228), cx - r * 0.34, cy - r * 0.34, r * 0.68, r * 0.68);
}

fn draw_bubble(g: &Graphics, lb: &LayoutBox, px: i32, text: &str, alpha: f32, ball_top: f32) {
    let a = alpha.clamp(0.0, 1.0);
    if a < 0.02 || text.is_empty() {
        return;
    }
    let fam = FontFamily::new("Microsoft YaHei");
    let fmt = StringFormat::typographic_center();
    let scale = (px as f32 / 150.0).clamp(0.75, 1.25);
    let bh = (px as f32 * 0.155).clamp(21.0, 28.0);
    let mut em = (12.0 * scale).max(9.5);
    let max_pw = (lb.cw as f32 - 8.0).max(90.0);
    let mut probe = Font::new(&fam, em, true);
    let mut tw = measure_text(g, text, &probe, &fmt).0;
    while em > 8.0 && tw + 18.0 > max_pw {
        em -= 0.6;
        probe = Font::new(&fam, em, true);
        tw = measure_text(g, text, &probe, &fmt).0;
    }
    let font = Font::new(&fam, em, true);
    let pw = (tw + 20.0).clamp(bh, max_pw);
    let x = (lb.cw as f32 - pw) / 2.0;
    let y_b = (ball_top - 9.0).max(1.0);
    let y = (y_b - bh).max(1.0);
    let pill = GpPath::pill(x, y, pw, bh);
    g.fill_path(argb((232.0 * a) as u8, 24, 52, 96), &pill);
    g.draw_path(argb((205.0 * a) as u8, 130, 200, 255), 1.2, true, &pill);
    let cx = lb.cw as f32 * 0.5;
    g.fill_ellipse(argb((215.0 * a) as u8, 45, 95, 150), cx - 3.2, y_b + 2.2, 6.4, 6.4);
    g.fill_ellipse(argb((170.0 * a) as u8, 75, 135, 195), cx - 1.8, y_b + 9.5, 3.6, 3.6);
    draw_text_in_rect(
        g,
        text,
        &font,
        argb((255.0 * a) as u8, 245, 252, 255),
        RectF { X: x, Y: y - 1.0, Width: pw, Height: bh + 2.0 },
        &fmt,
    );
}

pub fn render_ball_scene(
    g: &Graphics,
    cur: &[gp::Image],
    frame: usize,
    prev: Option<&[gp::Image]>,
    prev_frame: usize,
    fade_k: f32,
    lb: &LayoutBox,
    px: i32,
    badge_text: Option<&str>,
    fx: &BallFx,
) {
    g.clear(0);
    g.set_quality();
    let cx = lb.ml as f32 + px as f32 * 0.5;
    let bottom = lb.mt as f32 + px as f32 + fx.lift_y;
    let dw = px as f32 * fx.sx;
    let dh = px as f32 * fx.sy;
    let x0 = cx - dw * 0.5;
    let y_top = bottom - dh;
    let lean_px = fx.lean * px as f32;
    let pts = [
        PointF { X: x0 + lean_px, Y: y_top },
        PointF { X: x0 + dw + lean_px, Y: y_top },
        PointF { X: x0, Y: bottom },
    ];
    if fade_k < 0.995 {
        if let Some(pimgs) = prev.filter(|p| !p.is_empty()) {
            if !cur.is_empty() {
                let pim = &pimgs[prev_frame % pimgs.len()];
                let im = &cur[frame % cur.len()];
                // Blend premultiplied pixels once; two SourceOver draws would
                // make opaque overlap areas translucent halfway through.
                if let Ok(mixed) = pim.blend_premultiplied(im, fade_k) {
                    g.draw_image_points(&mixed, pts);
                } else {
                    g.draw_image_points(im, pts);
                }
            } else {
                let pim = &pimgs[prev_frame % pimgs.len()];
                g.draw_image_points(pim, pts);
            }
        } else if !cur.is_empty() {
            let im = &cur[frame % cur.len()];
            g.draw_image_points(im, pts);
        }
    } else if !cur.is_empty() {
        let im = &cur[frame % cur.len()];
        g.draw_image_points(im, pts);
    }

    if fx.stars_t >= 0.0 && fx.stars_t < 1.0 {
        let env = (std::f64::consts::PI * fx.stars_t).sin() as f32;
        let center_y = bottom - dh * 0.62;
        let angles = [-162.0f32, -132.0, -104.0, -76.0, -48.0, -18.0];
        for (i, deg) in angles.iter().enumerate() {
            let rad = deg.to_radians();
            let spread = 1.0 + 0.22 * fx.stars_t as f32;
            let sx = cx + rad.cos() * px as f32 * 0.56 * spread;
            let sy = center_y + rad.sin() * px as f32 * 0.48 * spread;
            let tw = (((fx.stars_t * 9.0 + i as f64 * 1.7).sin()).abs() as f32 * 0.45 + 0.55).max(0.25);
            let r = px as f32 * (0.048 + 0.012 * (i % 3) as f32) * env * tw;
            draw_sparkle(g, sx, sy, r, env * tw);
        }
    }

    if let Some((text, a)) = &fx.bubble {
        draw_bubble(g, lb, px, text, *a, y_top);
    }

    if let Some(text) = badge_text {
        let bh = ball_badge_height(px, true).max(16) as f32;
        let max_pw = (lb.cw as f32 - 6.0).max(64.0);
        let fam = FontFamily::new("Microsoft YaHei");
        let fmt = StringFormat::typographic_center();
        let scale = (px as f32 / 150.0).clamp(0.75, 1.3);
        let mut em = (11.5 * scale).max(8.5);
        let mut probe_font = Font::new(&fam, em, false);
        let mut tw = measure_text(g, text, &probe_font, &fmt).0;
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
    fn non_uniform_ms_cursor_advances_by_table() {
        let ms = [20u32, 20, 100, 300];
        let mut f = 0usize;
        let mut acc = 0.0;
        let r1 = step_frames_ms(&mut f, &mut acc, 0.025, &ms, 4, true);
        assert!(r1.changed);
        assert_eq!(f, 1);
        let r2 = step_frames_ms(&mut f, &mut acc, 0.025, &ms, 4, true);
        assert!(r2.changed);
        assert_eq!(f, 2);
        // Frame 2 needs 100ms, 25ms more not enough yet
        let r3 = step_frames_ms(&mut f, &mut acc, 0.025, &ms, 4, true);
        assert!(!r3.changed);
        assert_eq!(f, 2);
        // add 60ms -> total acc ~70ms <100ms still stays, then +40ms crosses
        let r4 = step_frames_ms(&mut f, &mut acc, 0.06, &ms, 4, true);
        assert!(!r4.changed);
        let r5 = step_frames_ms(&mut f, &mut acc, 0.04, &ms, 4, true);
        assert!(r5.changed);
        assert_eq!(f, 3);
    }

    #[test]
    fn empty_ms_table_does_not_panic() {
        let mut f = 0usize;
        let mut acc = 0.0;
        let looping = step_frames_ms(&mut f, &mut acc, 0.025, &[], 4, true);
        assert!(!looping.changed);
        assert!(!looping.finished);
        let once = step_frames_ms(&mut f, &mut acc, 0.025, &[], 4, false);
        assert!(!once.changed);
        assert!(once.finished);
    }

    #[test]
    fn oneshot_stops_at_last_and_reports_finished() {
        let ms = [50u32, 50, 50];
        let mut f = 0usize;
        let mut acc = 0.0;
        let mut done = false;
        for _ in 0..20 {
            let r = step_frames_ms(&mut f, &mut acc, 0.05, &ms, 3, false);
            if r.finished {
                done = true;
                break;
            }
        }
        assert!(done);
        assert_eq!(f, 2);
    }

    #[test]
    fn jelly_spring_impulse_rebounds_and_settles() {
        let mut j = JellySpring::default();
        j.impulse(-3.5, 2.0);
        j.update(1.0 / 60.0, 1.0, 1.0, 0.0);
        assert!(j.sy < 0.99 || j.sx != 1.0);
        for _ in 0..360 {
            j.update(1.0 / 120.0, 1.0, 1.0, 0.0);
        }
        assert!((j.sx - 1.0).abs() < 0.01, "sx={}", j.sx);
        assert!((j.sy - 1.0).abs() < 0.01, "sy={}", j.sy);
        assert!(j.lean.abs() < 0.01);
        j.impulse(100.0, 50.0);
        for _ in 0..120 {
            j.update(1.0 / 60.0, 1.0, 1.0, 0.0);
        }
        assert!(j.sx >= 0.68 && j.sx <= 1.38);
        assert!(j.sy >= 0.68 && j.sy <= 1.38);
    }

    #[test]
    fn jelly_impulse_preserves_apparent_area() {
        let mut j = JellySpring::default();
        j.impulse(-8.0, 0.0);
        for _ in 0..24 {
            j.update(1.0 / 120.0, 1.0, 1.0, 0.0);
            let area = j.sx * j.sy;
            assert!((0.90..=1.10).contains(&area), "area={area}");
        }
    }

    #[test]
    fn auto_picker_is_varied_and_bounded() {
        let mut seed = 12345u64;
        let mut seen = [false; 5];
        for _ in 0..200 {
            match pick_auto(&mut seed, false) {
                AutoAction::Wobble => seen[0] = true,
                AutoAction::Hop => seen[1] = true,
                AutoAction::Sleepy => seen[2] = true,
                AutoAction::Sparkle => seen[3] = true,
                AutoAction::Nod => seen[4] = true,
            }
        }
        assert!(seen.iter().all(|v| *v));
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
    fn embedded_sequences_exist_and_ms_match() {
        for key in [
            "idle", "idle_alt", "focus", "click", "double_click", "angry", "idle_red", "idle_gray",
            "wobble", "hop", "celebrate", "sleepy",
        ] {
            let s = ball_assets::find_seq(key).expect("sequence must exist");
            assert!(!s.frames.is_empty());
            assert_eq!(s.ms.len(), s.frames.len(), "ms length mismatch for {key}");
            assert!(s.ms.iter().all(|m| *m >= 10));
        }
    }
}
