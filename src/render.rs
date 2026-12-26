use std::path::PathBuf;
use std::ptr;

use windows::Win32::Graphics::GdiPlus::{Matrix, PointF, RectF, MatrixOrderPrepend, GdipCreateMatrix, GdipTranslateMatrix, GdipScaleMatrix, GdipSetWorldTransform, GdipDeleteMatrix};

use crate::gp::*;

pub const SPRITE_SRC: f64 = 1024.0;
pub const PANEL_QX: [f64; 4] = [376.68, 704.25, 726.08, 395.69];
pub const PANEL_QY: [f64; 4] = [669.34, 632.48, 833.27, 870.13];

pub const MOOD_NORMAL: usize = 0;
pub const MOOD_HURT: usize = 1;
pub const MOOD_WORRY: usize = 2;
pub const MOOD_OFFLINE: usize = 3;

const STD_PNGS: [&[u8]; 4] = [
    include_bytes!("../assets/std/expression_11.png"),
    include_bytes!("../assets/std/expression_22.png"),
    include_bytes!("../assets/std/expression_12.png"),
    include_bytes!("../assets/std/expression_21.png"),
];
const MICRO_PNGS: [&[u8]; 4] = [
    include_bytes!("../assets/micro/expression_11.png"),
    include_bytes!("../assets/micro/expression_22.png"),
    include_bytes!("../assets/micro/expression_12.png"),
    include_bytes!("../assets/micro/expression_21.png"),
];
const EXPR_FILES: [&str; 4] = [
    "expression_11.png",
    "expression_22.png",
    "expression_12.png",
    "expression_21.png",
];

pub struct SpriteSet {
    pub orig: Vec<Image>,
    built_px: i32,
    pub normal: Vec<Image>,
    pub red: Vec<Image>,
    pub alpha: Vec<Vec<u8>>,
}

impl SpriteSet {
    fn load(ext_dir: PathBuf, embedded: &[&[u8]; 4]) -> SpriteSet {
        let mut orig = Vec::with_capacity(4);
        for i in 0..4 {
            let ext = ext_dir.join(EXPR_FILES[i]);
            orig.push(Image::load_or_embedded(&ext, embedded[i]));
        }
        SpriteSet { orig, built_px: -1, normal: Vec::new(), red: Vec::new(), alpha: Vec::new() }
    }

    pub fn ensure(&mut self, px: i32) -> Result<(), String> {
        if self.built_px == px && self.normal.len() == 4 && self.red.len() == 4 {
            return Ok(());
        }
        let mut normal = Vec::with_capacity(4);
        let mut red = Vec::with_capacity(4);
        let mut alpha = Vec::with_capacity(4);
        for i in 0..4 {
            let sc = self.orig[i].scaled(px, px)?;
            let (r, a) = sc.red_layer_and_alpha()?;
            normal.push(sc);
            red.push(r);
            alpha.push(a);
        }
        self.normal = normal;
        self.red = red;
        self.alpha = alpha;
        self.built_px = px;
        Ok(())
    }
}

pub struct Assets {
    pub std_set: SpriteSet,
    pub micro_set: SpriteSet,
}

impl Assets {
    pub fn load(exe_dir: &PathBuf) -> Assets {
        Assets {
            std_set: SpriteSet::load(exe_dir.join("sprites"), &STD_PNGS),
            micro_set: SpriteSet::load(exe_dir.join("sprites_micro"), &MICRO_PNGS),
        }
    }
}

#[derive(Clone, Debug)]
pub struct FloaterDraw {
    pub text: String,
    pub x_center: f32,
    pub y_top: f32,
    pub alpha: f32,
    pub pop: f32,
}

pub struct FrameView {
    pub micro: bool,
    pub px: i32,
    pub mirror: bool,
    pub mood: usize,
    pub shake_x: i32,
    pub shake_y: i32,
    pub red_alphas: Vec<f32>,
    pub stale: bool,
    pub show_login_hint: bool,
    pub is_plan: bool,
    pub rem_pct: f64,
    pub extra_cny: f64,
    pub month_elapsed: f64,
    pub p5h_used_pct: Option<f64>,
    pub p5h_dim: bool,
    pub p5h_countdown_min: Option<f64>,
    pub p5h_elapsed_frac: f64,
    pub floaters: Vec<FloaterDraw>,
}

#[derive(Clone, Copy, Debug)]
pub struct LayoutBox {
    pub cw: i32,
    pub ch: i32,
    pub ml: i32,
    pub mt: i32,
}

pub fn layout_box(micro: bool, mirror: bool, px: i32) -> LayoutBox {
    let scale = px as f64 / SPRITE_SRC;
    let ring_pad = (152.0 * scale).ceil() as i32;
    let ml = if micro || mirror { 20 } else { ring_pad };
    let mr = if micro || !mirror { 20 } else { ring_pad };
    let mt = 20;
    let mb = 20;
    LayoutBox { cw: ml + px + mr, ch: mt + px + mb, ml, mt }
}

pub fn quad_points(mirror: bool, ox: f32, oy: f32, scale: f32) -> [(f32, f32); 4] {
    let mut out = [(0.0f32, 0.0f32); 4];
    for i in 0..4 {
        let x = if mirror { SPRITE_SRC - PANEL_QX[i] } else { PANEL_QX[i] };
        out[i] = (ox + (x as f32) * scale, oy + (PANEL_QY[i] as f32) * scale);
    }
    out
}

pub fn panel_indices(mirror: bool) -> (usize, usize, usize) {
    if mirror { (1, 0, 2) } else { (0, 1, 3) }
}

pub fn panel_winding_sign(mirror: bool, ox: f32, oy: f32, scale: f32) -> f32 {
    let q = quad_points(mirror, ox, oy, scale);
    let (a, b, c) = panel_indices(mirror);
    let v = (q[b].0 - q[a].0) * (q[c].1 - q[a].1) - (q[b].1 - q[a].1) * (q[c].0 - q[a].0);
    if v >= 0.0 { 1.0 } else { -1.0 }
}

fn fam(name: &str) -> FontFamily {
    let f = FontFamily::new(name);
    if !f.ptr.is_null() {
        return f;
    }
    FontFamily::new("Arial")
}

fn draw_centered_text(g: &Graphics, txt: &str, font: &Font, color: u32, cx: f32, rect_cy: f32, box_w: f32, shadow: bool) {
    let box_h = font.size * 1.8;
    let r = RectF { X: cx - box_w / 2.0, Y: rect_cy - box_h / 2.0, Width: box_w, Height: box_h };
    let fmt = StringFormat::typographic_center();
    if shadow {
        let rs = RectF { X: r.X + 1.0, Y: r.Y + 1.0, Width: r.Width, Height: r.Height };
        draw_text_in_rect(g, txt, font, argb(85, 0, 0, 0), rs, &fmt);
    }
    draw_text_in_rect(g, txt, font, color, r, &fmt);
}

fn fit_font_size(g: &Graphics, txt: &str, family: &FontFamily, base: f32, bold: bool, max_w: f32, min_size: f32) -> Font {
    let f0 = Font::new(family, base, bold);
    let fmt = StringFormat::typographic_left();
    let (w, _) = measure_text(g, txt, &f0, &fmt);
    let mut size = base;
    if w > max_w && w > 0.0 {
        size = (base * max_w / w).max(min_size);
    }
    Font::new(family, size, bold)
}

fn build_panel(view: &FrameView, lw: f32, lh: f32) -> Result<Image, String> {
    let mut pw = 520i32;
    let mut ph = ((pw as f32 * (lh / lw.max(1.0))).round()) as i32;
    if ph < 24 {
        ph = 24;
        pw = ((ph as f32) * (lw / lh.max(1.0))).round() as i32;
    }
    let panel = Image::new_canvas(pw, ph)?;
    {
        let pg = Graphics::from_image(&panel)?;
        pg.set_quality();
        let w = pw as f32;
        let h = ph as f32;
        let fam_cn = fam("Microsoft YaHei UI");
        let fam_num = fam("Arial");

        if view.is_plan && !view.stale {
            let rem = (view.rem_pct.clamp(0.0, 100.0) * 100.0).round() / 100.0;
            let used = (100.0 - rem) * 100.0 / 100.0;
            let rem_t = format!("{:.2}", rem);
            let used_t = format!("{:.2}", used);

            let label_size = h * 0.195;
            let base_num = h * 0.25;
            let nx1 = w * 0.26;
            let nx2 = w * 0.74;
            let d = nx2 - nx1;
            let min_gap = w * (34.0 / 520.0);
            let margin = w * (24.0 / 520.0);

            let fb0 = Font::new(&fam_num, base_num, true);
            let fmt = StringFormat::typographic_left();
            let (w1, _) = measure_text(&pg, &used_t, &fb0, &fmt);
            let (w2, _) = measure_text(&pg, &rem_t, &fb0, &fmt);
            let mut sc = 1.0f32;
            if w1 + w2 > 1.0 {
                sc = sc.min(2.0 * (d - min_gap) / (w1 + w2));
            }
            if w1 > 1.0 {
                sc = sc.min(2.0 * (nx1 - margin) / w1);
            }
            if w2 > 1.0 {
                sc = sc.min(2.0 * ((w - margin) - nx2) / w2);
            }
            sc = sc.clamp(0.65, 1.0);
            let num_size = base_num * sc;

            let hl = label_size * 0.92;
            let hn = num_size * 0.74;
            let bar_h = h * 0.028;
            let th = bar_h * 2.35;
            let gap1 = h * 0.040;
            let gap2 = h * 0.065;
            let total_h = hl + gap1 + hn + gap2 + th;
            let top = (h - total_h) / 2.0 - h * 0.035;
            let label_ink_y = top + hl / 2.0;
            let num_ink_y = top + hl + gap1 + hn / 2.0;
            let tick_top = top + hl + gap1 + hn + gap2;
            let label_rect_cy = label_ink_y - label_size * 0.045;
            let num_rect_cy = num_ink_y + num_size * 0.025;
            let bar_cy = tick_top + th / 2.0;

            let fl = Font::new(&fam_cn, label_size, false);
            let fb = Font::new(&fam_num, num_size, true);
            draw_centered_text(&pg, "已用 %", &fl, argb(240, 255, 184, 107), nx1, label_rect_cy, w * 0.46, true);
            draw_centered_text(&pg, "剩余 %", &fl, argb(255, 184, 196, 220), nx2, label_rect_cy, w * 0.46, true);
            draw_centered_text(&pg, &used_t, &fb, argb(255, 255, 184, 107), nx1, num_rect_cy, w * 0.44, true);
            draw_centered_text(&pg, &rem_t, &fb, argb(255, 238, 243, 252), nx2, num_rect_cy, w * 0.44, true);

            let bx0 = w * 0.105;
            let bx1 = w * 0.895;
            let bw = bx1 - bx0;
            let bh = h * 0.028;
            let by = bar_cy - bh / 2.0;
            let track = Path::pill(bx0, by, bw, bh);
            pg.fill_path(argb(62, 175, 192, 224), &track);
            let fw = (bw * (used / 100.0).clamp(0.0, 1.0) as f32).max(0.0);
            if fw > 0.5 {
                let fill = Path::pill(bx0, by, fw, bh);
                pg.fill_path(argb(255, 255, 184, 107), &fill);
            }
            if view.month_elapsed >= 0.0 {
                let ef = view.month_elapsed.clamp(0.0, 1.0) as f32;
                let tx = bx0 + bw * ef;
                let tw = w * 0.0090;
                let th2 = bh * 2.35;
                pg.fill_rect(argb(190, 15, 20, 30), tx - tw / 2.0 - 1.2, bar_cy - th2 / 2.0 - 1.0, tw + 2.4, th2 + 2.0);
                pg.fill_rect(argb(250, 247, 249, 253), tx - tw / 2.0, bar_cy - th2 / 2.0, tw, th2);
            }
        } else {
            let label = if view.stale { if view.show_login_hint { "登录 Kimi 账号".to_string() } else { "month".to_string() } } else { "额外额度".to_string() };
            let num_txt = if view.stale {
                "--".to_string()
            } else {
                format!("¥{:.2}", view.extra_cny)
            };
            let fl = fit_font_size(&pg, &label, &fam_cn, h * 0.19, true, w * 0.84, 22.0);
            draw_centered_text(&pg, &label, &fl, argb(235, 158, 182, 224), w * 0.5, h * 0.25, w * 0.96, true);
            let fb = fit_font_size(&pg, &num_txt, &fam_num, h * 0.40, true, w * 0.84, 20.0);
            draw_centered_text(&pg, &num_txt, &fb, argb(255, 240, 246, 255), w * 0.5, h * 0.60, w * 0.96, true);
        }
        pg.flush();
    }
    Ok(panel)
}

fn draw_ring(g: &Graphics, view: &FrameView, rcx: f32, rcy: f32, scale: f32) {
    with_transform(g, rcx, rcy, scale, scale, || {
        // Deep navy annular band r=111..139, hairlines, white inner disc, track.
        g.draw_ellipse(argb(255, 24, 31, 52), 28.0, -125.0, -125.0, 250.0, 250.0);
        g.draw_ellipse(argb(150, 198, 214, 236), 1.5, -138.5, -138.5, 277.0, 277.0);
        g.draw_ellipse(argb(150, 198, 214, 236), 1.2, -111.5, -111.5, 223.0, 223.0);
        g.fill_ellipse(argb(255, 247, 250, 253), -108.0, -108.0, 216.0, 216.0);
        g.draw_ellipse(argb(80, 168, 192, 226), 12.0, -125.0, -125.0, 250.0, 250.0);
        if let Some(used) = view.p5h_used_pct {
            let frac = (used / 100.0).clamp(0.0, 1.0);
            if frac > 0.001 {
                g.draw_arc(argb(255, 126, 200, 255), 12.0, -125.0, -125.0, 250.0, 250.0, -90.0, (frac * 360.0) as f32);
            }
        }
        if view.p5h_elapsed_frac >= 0.0 {
            let ang = (-90.0 + view.p5h_elapsed_frac.clamp(0.0, 1.0) * 360.0).to_radians() as f32;
            let (c, s) = (ang.cos(), ang.sin());
            g.draw_line(argb(210, 13, 18, 30), 5.0, c * 117.0, s * 117.0, c * 133.0, s * 133.0);
            g.draw_line(argb(250, 247, 250, 255), 2.6, c * 118.0, s * 118.0, c * 132.0, s * 132.0);
        }
        let center_txt = if let Some(u) = view.p5h_used_pct {
            format!("{}%", u.round().clamp(0.0, 100.0) as i32)
        } else if let Some(m) = view.p5h_countdown_min {
            let m = m.round().clamp(0.0, 99.0 * 60.0 + 59.0) as i64;
            format!("{}:{:02}", m / 60, m % 60)
        } else {
            "--".into()
        };
        let fam_num = fam("Arial");
        let font = fit_font_size(g, &center_txt, &fam_num, 84.0, true, 192.0, 28.0);
        let col = if view.p5h_dim && view.p5h_used_pct.is_some() { argb(255, 105, 118, 145) } else { argb(255, 24, 32, 52) };
        let fmt = StringFormat::typographic_center();
        let r = RectF { X: -108.0, Y: -60.0, Width: 216.0, Height: 120.0 };
        draw_text_in_rect(g, &center_txt, &font, col, r, &fmt);
    });
}

fn with_transform<F: FnOnce()>(g: &Graphics, tx: f32, ty: f32, sx: f32, sy: f32, f: F) {
    unsafe {
        let mut m: *mut Matrix = ptr::null_mut();
        if GdipCreateMatrix(&mut m).0 == 0 && !m.is_null() {
            let _ = GdipTranslateMatrix(m, tx, ty, MatrixOrderPrepend);
            let _ = GdipScaleMatrix(m, sx, sy, MatrixOrderPrepend);
            let _ = GdipSetWorldTransform(g.g, m);
            let _ = GdipDeleteMatrix(m);
            f();
            g.reset_transform();
        } else {
            f();
        }
    }
}

pub fn render_frame(g: &Graphics, assets: &Assets, view: &FrameView, lb: &LayoutBox) {
    g.clear(0);
    g.set_quality();
    let scale = view.px as f32 / SPRITE_SRC as f32;
    let ox = (lb.ml + view.shake_x) as f32;
    let oy = (lb.mt + view.shake_y) as f32;
    let w = view.px as f32;

    let set = if view.micro { &assets.micro_set } else { &assets.std_set };
    let mood = view.mood.min(3);

    if !set.normal.is_empty() {
        let sx = if view.mirror { -1.0 } else { 1.0 };
        let tx = if view.mirror { ox + w } else { ox };
        with_transform(g, tx, oy, sx, 1.0, || {
            g.draw_image_rect(&set.normal[mood], 0.0, 0.0, w, w);
            let max_tint = (0.64 - (view.px as f32 / SPRITE_SRC as f32) * 0.75).max(0.30);
            for &a in &view.red_alphas {
                if a > 0.01 {
                    g.draw_image_alpha(&set.red[mood], 0.0, 0.0, w, w, (a * max_tint).min(max_tint));
                }
            }
        });
    }

    if !view.micro {
        let q = quad_points(view.mirror, ox, oy, scale);
        let lw = ((q[1].0 - q[0].0).powi(2) + (q[1].1 - q[0].1).powi(2)).sqrt();
        let lh = ((q[3].0 - q[0].0).powi(2) + (q[3].1 - q[0].1).powi(2)).sqrt();
        if let Ok(panel) = build_panel(view, lw, lh) {
            let (ia, ib, ic) = panel_indices(view.mirror);
            g.draw_image_points(
                &panel,
                [
                    PointF { X: q[ia].0, Y: q[ia].1 },
                    PointF { X: q[ib].0, Y: q[ib].1 },
                    PointF { X: q[ic].0, Y: q[ic].1 },
                ],
            );
            if view.stale {
                let cx = (q[ia].0 + q[ib].0) / 2.0;
                let r = (view.px as f32 * 0.028).max(2.5);
                let cy = (q[ia].1 + q[ib].1) / 2.0 - r * 2.4;
                g.fill_ellipse(argb(235, 228, 62, 52), cx - r, cy - r, r * 2.0, r * 2.0);
                g.draw_ellipse(argb(210, 255, 255, 255), (r * 0.3).max(1.0), cx - r, cy - r, r * 2.0, r * 2.0);
            }
        }
        let rcx = ox + if view.mirror { (SPRITE_SRC - 13.0) as f32 * scale } else { 13.0 * scale };
        let rcy = oy + 138.0 * scale;
        draw_ring(g, view, rcx, rcy, scale);
    }

    if !view.floaters.is_empty() {
        let fam_num = fam("Arial");
        for fl in &view.floaters {
            if fl.alpha <= 0.01 {
                continue;
            }
            let em = (34.0 * scale).max(13.0);
            let font = Font::new(&fam_num, em, true);
            let fmt = StringFormat::typographic_left();
            let (tw, _) = measure_text(g, &fl.text, &font, &fmt);
            with_transform(g, fl.x_center, fl.y_top, fl.pop.max(0.1), fl.pop.max(0.1), || {
                let path = Path::new();
                path.add_string(&fl.text, &fam_num, em, RectF { X: -tw / 2.0, Y: -em * 0.4, Width: tw + em * 2.0, Height: em * 1.8 });
                let gain = fl.text.starts_with('+');
                let fill_c = if gain { argb(255, 58, 220, 90) } else { argb(255, 255, 72, 60) };
                let edge_c = if gain { argb(255, 8, 85, 28) } else { argb(255, 92, 8, 8) };
                g.draw_path(alpha_mul(edge_c, fl.alpha), em * 0.16, true, &path);
                g.fill_path(alpha_mul(fill_c, fl.alpha), &path);
            });
        }
    }
    g.flush();
}

pub fn hit_test_pixel(assets: &Assets, view: &FrameView, lb: &LayoutBox, cx: i32, cy: i32) -> bool {
    // Window-local coords -> widget sprite coords
    let lx = cx - lb.ml - view.shake_x;
    let ly = cy - lb.mt - view.shake_y;
    if lx >= 0 && ly >= 0 && lx < view.px && ly < view.px {
        let set = if view.micro { &assets.micro_set } else { &assets.std_set };
        if let Some(alpha) = set.alpha.get(view.mood.min(3)) {
            if alpha.get((ly * view.px + lx) as usize).copied().unwrap_or(0) > 16 {
                return true;
            }
        }
    }
    if !view.micro {
        let scale = view.px as f32 / SPRITE_SRC as f32;
        let rcx = (lb.ml + view.shake_x) as f32 + if view.mirror { (SPRITE_SRC - 13.0) as f32 * scale } else { 13.0 * scale };
        let rcy = (lb.mt + view.shake_y) as f32 + 138.0 * scale;
        let r = 141.0 * scale;
        let dx = cx as f32 - rcx;
        let dy = cy as f32 - rcy;
        if dx * dx + dy * dy <= r * r {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_never_draws_mirrored() {
        let s0 = panel_winding_sign(false, 40.0, 20.0, 0.33);
        let s1 = panel_winding_sign(true, 40.0, 20.0, 0.33);
        assert_eq!(s0, s1);
        assert_eq!(s0, 1.0);
    }
}
