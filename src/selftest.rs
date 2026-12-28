use std::path::PathBuf;

use crate::gp::*;
use crate::render::*;
use crate::util;

fn base_view() -> FrameView {
    FrameView {
        micro: false,
        px: 340,
        mirror: false,
        mood: MOOD_NORMAL,
        shake_x: 0,
        shake_y: 0,
        red_alphas: Vec::new(),
        stale: false,
        show_login_hint: true,
        is_plan: true,
        rem_pct: 97.34,
        extra_cny: 0.0,
        month_elapsed: 0.45,
        p5h_used_pct: Some(23.1),
        p5h_dim: false,
        p5h_countdown_min: None,
        p5h_elapsed_frac: 0.62,
        floaters: Vec::new(),
    }
}

fn save_preview(img: &Image, path: &PathBuf) -> Result<(), String> {
    let bg = Image::new_canvas(img.width() + 24, img.height() + 24)?;
    {
        let g = Graphics::from_image(&bg)?;
        g.clear(argb(255, 42, 50, 68));
        g.draw_image_rect_f(img, 12.0, 12.0, img.width() as f32, img.height() as f32);
        g.flush();
    }
    bg.save_png(path)
}

pub fn run_offline_selftest(exe_dir: &PathBuf, out_dir: &PathBuf) -> (bool, String) {
    let mut lines = Vec::new();
    let fail = |s: String, lines: &mut Vec<String>| {
        lines.push(format!("FAIL: {}", s));
        false
    };

    let mut assets = Assets::load(exe_dir);
    for (name, set) in [("std", &assets.std_set), ("micro", &assets.micro_set)] {
        for (i, img) in set.orig.iter().enumerate() {
            if img.width() != 1024 || img.height() != 1024 {
                return (fail(format!("{} mood {} size {}x{} != 1024", name, i, img.width(), img.height()), &mut lines), lines.join("\n"));
            }
        }
    }
    lines.push("PASS: 8 embedded sprites decode at 1024x1024".into());

    let mut blueball_frames = 0usize;
    for key in [
        "idle", "idle_alt", "focus", "click", "double_click", "angry", "idle_red", "idle_gray",
        "wobble", "hop", "celebrate", "sleepy",
    ] {
        let Some(seq) = crate::ball_assets::find_seq(key) else {
            return (fail(format!("missing blueball sequence {key}"), &mut lines), lines.join("\n"));
        };
        if seq.frames.is_empty() || seq.ms.len() != seq.frames.len() {
            return (fail(format!("blueball sequence {key} frame/ms mismatch"), &mut lines), lines.join("\n"));
        }
        for (i, bytes) in seq.frames.iter().enumerate() {
            let Ok(img) = gp::Image::from_png_bytes(bytes) else {
                return (fail(format!("blueball sequence {key} frame {i} decode failed"), &mut lines), lines.join("\n"));
            };
            if img.width() != 192 || img.height() != 192 {
                return (fail(format!("blueball sequence {key} frame {i} size {}x{} != 192", img.width(), img.height()), &mut lines), lines.join("\n"));
            }
            blueball_frames += 1;
        }
    }
    lines.push(format!("PASS: 12 embedded blueball sequences decode at 192x192 ({blueball_frames} frames)"));

    for &mirror in &[false, true] {
        let s = panel_winding_sign(mirror, 40.0, 30.0, 0.33);
        if s != 1.0 {
            return (fail(format!("panel winding not positive (mirror={})", mirror), &mut lines), lines.join("\n"));
        }
        let lb = layout_box(false, mirror, 340);
        let scale = 340.0f32 / 1024.0;
        let rcx = lb.ml as f32 + if mirror { (1024.0 - 13.0) * scale } else { 13.0 * scale };
        let rcy = lb.mt as f32 + 138.0 * scale;
        let r = 141.0 * scale;
        if rcx - r < 0.0 || rcx + r > lb.cw as f32 || rcy + r > lb.ch as f32 || rcy - r < 0.0 {
            return (fail(format!("ring out of window bounds mirror={} rcx={} cw={}", mirror, rcx, lb.cw), &mut lines), lines.join("\n"));
        }
    }
    lines.push("PASS: quad winding upright and ring fully inside compact window".into());

    if let Err(e) = assets.std_set.ensure(340) {
        return (fail(format!("std ensure: {}", e), &mut lines), lines.join("\n"));
    }
    if let Err(e) = assets.micro_set.ensure(160) {
        return (fail(format!("micro ensure: {}", e), &mut lines), lines.join("\n"));
    }

    let _ = std::fs::create_dir_all(out_dir);

    // Inline render without closure to keep borrows simple.
    macro_rules! shot {
        ($name:expr, $view:expr) => {{
            let v = $view;
            let lb = layout_box(v.micro, v.mirror, v.px);
            let img = Image::new_canvas(lb.cw, lb.ch).unwrap();
            {
                let g = Graphics::from_image(&img).unwrap();
                render_frame(&g, &assets, &v, &lb);
                g.flush();
            }
            let p = out_dir.join(format!("{}.png", $name));
            if let Err(e) = save_preview(&img, &p) {
                return (fail(format!("save {}: {}", $name, e), &mut lines), lines.join("\n"));
            }
            lines.push(format!("shot saved: {}", p.display()));
        }};
    }

    let v1 = base_view();
    shot!("selftest_std_plan", v1);

    let mut v2 = base_view();
    v2.mood = MOOD_HURT;
    v2.shake_x = 4;
    v2.shake_y = -2;
    v2.red_alphas = vec![0.95];
    v2.rem_pct = 97.33;
    v2.floaters.push(FloaterDraw { text: "-0.01%".into(), x_center: v2.px as f32 * 0.5, y_top: v2.px as f32 * 0.22, alpha: 1.0, pop: 1.0 });
    shot!("selftest_std_hit", v2);

    let mut v3 = base_view();
    v3.mirror = true;
    v3.rem_pct = 45.50;
    v3.p5h_used_pct = Some(63.0);
    shot!("selftest_std_mirror", v3);

    let mut v4 = base_view();
    v4.micro = true;
    v4.px = 160;
    v4.mood = MOOD_NORMAL;
    shot!("selftest_micro", v4);

    let mut v5 = base_view();
    v5.stale = true;
    v5.mood = MOOD_OFFLINE;
    shot!("selftest_offline", v5);

    let mut v6 = base_view();
    v6.is_plan = false;
    v6.extra_cny = 6.25;
    v6.rem_pct = 6.25;
    shot!("selftest_extra_cny", v6);

    let _ = util::local_hour();
    lines.push("verdict: OK".into());
    (true, lines.join("\n"))
}
