use core::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, ReleaseCapture, SetCapture, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::quota::{round4, FetchFailure, Reading};
use crate::render::*;
use crate::sound::SoundPool;
use crate::state::{is_autostart, set_autostart, update_companion_saved, Settings, SettingsStore};
use crate::ball::BallCache;
use crate::{ball, gp, quota, util};

pub const WM_TRAY_MSG: u32 = WM_APP + 20;
pub const WM_POLL_MSG: u32 = WM_APP + 21;
const TIMER_ID: usize = 1;
const STEP_YUAN: f64 = 0.01;

const STD_PRESETS: [i32; 3] = [340, 454, 624];
const MICRO_PRESETS: [i32; 3] = [160, 240, 320];

const CMD_REFRESH: u32 = 1001;
const CMD_TEST_ONE: u32 = 1002;
const CMD_DEMO_CUSTOM: u32 = 1003;
const CMD_DEMO_BASE: u32 = 1010;
const CMD_MODE_STD: u32 = 2001;
const CMD_MODE_MICRO: u32 = 2002;
const CMD_SIZE_BASE: u32 = 2101;
const CMD_SIZE_CUSTOM: u32 = 2104;
const CMD_CORNER_LEFT: u32 = 2201;
const CMD_CORNER_RIGHT: u32 = 2202;
const CMD_CORNER_FREE: u32 = 2203;
const CMD_FLIP: u32 = 2204;
const CMD_DARK: u32 = 2301;
const CMD_LIGHT: u32 = 2302;
const CMD_SOUND_TOGGLE: u32 = 2401;
const CMD_VOL_BASE: u32 = 2410;
const CMD_AUTOSTART: u32 = 2501;
const CMD_QUIT: u32 = 2999;
const CMD_ROLE_BALL: u32 = 2003;
const CMD_COMPANION_TOGGLE: u32 = 2004;
const CMD_BALL_BADGE: u32 = 2005;
const CMD_BALL_AUTO: u32 = 2006;
const CMD_BALL_PLAY: u32 = 2007;
const CMD_HIDE_COMPANION: u32 = 2008;
const CMD_BALL_LIVELY: u32 = 2009;

const BALL_PRESETS: [i32; 3] = [120, 150, 190];
const WM_COMPANION_CLOSE: u32 = WM_APP + 30;
const WM_BALL_TRIGGER: u32 = WM_APP + 31;

static COMPANION_HWND: AtomicUsize = AtomicUsize::new(0);
static SHARED_QUOTA_SEQ: AtomicU64 = AtomicU64::new(0);
static SHARED_QUOTA: std::sync::OnceLock<Mutex<Option<(Reading, bool)>>> = std::sync::OnceLock::new();

fn shared_quota_cell() -> &'static Mutex<Option<(Reading, bool)>> {
    SHARED_QUOTA.get_or_init(|| Mutex::new(None))
}

pub fn is_companion_open() -> bool {
    COMPANION_HWND.load(Ordering::Relaxed) != 0
}

fn companion_hwnd_opt() -> Option<HWND> {
    let h = COMPANION_HWND.load(Ordering::Relaxed);
    if h == 0 { None } else { Some(HWND(h as *mut c_void)) }
}

pub struct HitFx {
    t: f64,
}

impl HitFx {
    fn pulse(&self) -> f64 {
        if self.t < 0.20 {
            1.0
        } else {
            let e = (1.0 - (self.t - 0.20) / (0.55 - 0.20)).max(0.0);
            ((self.t - 0.20) * 26.0).sin() * 0.55 * e * e
        }
    }
}

pub struct FloaterFx {
    t: f64,
    dur: f64,
    jitter: f64,
    text: String,
}

pub struct ReadingEvent {
    res: Result<Reading, FetchFailure>,
    snap: bool,
}

pub struct PollControl {
    pub stop: AtomicBool,
    pub kick: AtomicBool,
    pub want_snap: AtomicBool,
    pub poll_ms: AtomicU64,
}

pub fn apply_app_theme(dark: bool) {
    unsafe {
        let name = util::wide("uxtheme.dll");
        let hm = match GetModuleHandleW(PCWSTR(name.as_ptr())) {
            Ok(h) => h,
            Err(_) => match LoadLibraryW(PCWSTR(name.as_ptr())) {
                Ok(h) => h,
                Err(_) => return,
            },
        };
        if let Some(f) = GetProcAddress(hm, PCSTR(135usize as *const u8)) {
            let fun: unsafe extern "system" fn(i32) -> i32 =
                std::mem::transmute(f as unsafe extern "system" fn() -> isize);
            let _ = fun(if dark { 2 } else { 3 });
        }
        if let Some(f) = GetProcAddress(hm, PCSTR(136usize as *const u8)) {
            let fun: unsafe extern "system" fn() = std::mem::transmute(f as unsafe extern "system" fn() -> isize);
            fun();
        }
    }
}

pub struct Pet {
    pub hwnd: HWND,
    pub exe_dir: PathBuf,
    pub store: SettingsStore,
    pub assets: Assets,
    pub sound: SoundPool,
    pub lb: LayoutBox,
    pub dib_w: i32,
    pub dib_h: i32,
    pub hdc_mem: HDC,
    pub hbmp_mem: HBITMAP,
    pub last_win_rect: (i32, i32, i32, i32),

    pub sprite_x: i32,
    pub sprite_y: i32,
    pub mirror_side_right: bool,

    pub reading: Option<Reading>,
    pub stale: bool,
    pub ever_failed: bool,
    pub last_real: f64,
    pub base_drawn: f64,
    pub pending: f64,
    pub demo_offset: f64,
    pub demo_left: u32,
    pub month_reset_cached: Option<f64>,
    pub p5h_rem_cached: Option<f64>,
    pub p5h_last_ok: f64,
    pub reset5h_cached: Option<f64>,

    pub hits: Vec<HitFx>,
    pub floaters: Vec<FloaterFx>,
    pub seq: u64,
    pub cue_gap: f64,
    pub hurt_hold: f64,
    pub shake_energy: f64,
    pub shake_clock: f64,
    pub snapping: bool,
    pub snap_t: f64,
    pub snap_from: (i32, i32),
    pub snap_to: (i32, i32),

    pub rx: mpsc::Receiver<ReadingEvent>,
    pub tx: Option<mpsc::Sender<ReadingEvent>>,
    pub ctrl: Arc<PollControl>,
    pub worker_started: bool,

    pub last_tick: Instant,
    pub last_cfg_check: Instant,
    pub last_key: String,
    pub last_mood: usize,
    pub timer_ms: u32,

    pub drag: bool,
    pub drag_moved: bool,
    pub drag_cursor0: (i32, i32),
    pub drag_pos0: (i32, i32),

    pub tray_icon: HICON,
    pub tray_added: bool,
    pub cleaned: bool,

    pub is_companion: bool,
    pub ball_cache: BallCache,
    pub ball_prev_cache: BallCache,
    pub ball_prev_frame: usize,
    pub ball_fade_ms: f64,
    pub ball_fade_total_ms: f64,
    pub ball_total_frames: usize,
    pub jelly: ball::JellySpring,
    pub ball_hop_t: f64,
    pub ball_stars_t: f64,
    pub ball_bubble_text: String,
    pub ball_bubble_t: f64,
    pub ball_bubble_dur: f64,
    pub next_auto_clock: f64,
    pub ball_rng: u64,
    pub drag_prev_tick: (i32, i32),
    pub drag_vel: (f32, f32),
    pub ball_cur_key: String,
    pub ball_frame: usize,
    pub ball_acc: f64,
    pub ball_oneshot: bool,
    pub ball_bob_clock: f64,
    pub last_dbl_at: f64,
    pub pending_click_at: Option<Instant>,
    pub click_times: Vec<Instant>,
    pub last_shared_seq: u64,
    pub last_done_pulse: u64,
    pub work_bubble_cd: f64,
}

impl Pet {
    pub fn allocate(exe_dir: PathBuf) -> Box<Pet> {
        Self::allocate_with(exe_dir, false)
    }

    pub fn allocate_companion(exe_dir: PathBuf) -> Box<Pet> {
        Self::allocate_with(exe_dir, true)
    }

    fn allocate_with(exe_dir: PathBuf, is_companion: bool) -> Box<Pet> {
        let mut store = SettingsStore::load(&exe_dir);
        store.settings.normalize();
        let assets = Assets::load(&exe_dir);
        let sound = SoundPool::new(&exe_dir, store.settings.sound, store.settings.volume);

        let ico_path = exe_dir.join("pet.ico");
        if !ico_path.exists() {
            let _ = std::fs::write(&ico_path, include_bytes!("../assets/pet.ico"));
        }
        let mut tray_icon = HICON::default();
        unsafe {
            let iw = util::wide(&ico_path.to_string_lossy());
            if let Ok(h) = LoadImageW(None, PCWSTR(iw.as_ptr()), IMAGE_ICON, 0, 0, LR_LOADFROMFILE) {
                tray_icon = HICON(h.0);
            }
        }

        let primary_work = unsafe {
            let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            mi.rcWork
        };
        let is_ball_init = is_companion || store.settings.ball;
        let start_px = if is_companion {
            store.settings.companion_px
        } else if store.settings.ball {
            store.settings.ball_px
        } else if store.settings.micro {
            store.settings.micro_px
        } else {
            store.settings.px
        };
        let is_micro_init = !is_ball_init && store.settings.micro;
        let corner = if is_ball_init { "free" } else { store.settings.corner.as_str() };
        let init_flip = if is_micro_init { store.settings.micro_flip } else { store.settings.flip };
        let (mut sx, mut sy, mut msr) = if corner == "left" || corner == "right" {
            let msr_c = corner == "right";
            let mirror_c = msr_c ^ init_flip;
            let lb_c = layout_box(is_micro_init, mirror_c, start_px);
            let wx = if corner == "left" { primary_work.left + 8 } else { primary_work.right - lb_c.cw - 8 };
            let wy = primary_work.bottom - lb_c.ch;
            (wx + lb_c.ml, wy + lb_c.mt, msr_c)
        } else {
            let saved_pair = if is_micro_init {
                match (store.settings.micro_pos_x, store.settings.micro_pos_y) {
                    (Some(x), Some(y)) => (Some(x), Some(y)),
                    _ => (store.settings.pos_x, store.settings.pos_y),
                }
            } else {
                (store.settings.pos_x, store.settings.pos_y)
            };
            let (mut x, mut y) = match saved_pair {
                (Some(x), Some(y)) => (x, y),
                _ => (primary_work.right - start_px - 24, primary_work.bottom - start_px),
            };
            let mon = unsafe { MonitorFromPoint(POINT { x: x + start_px / 2, y: y + start_px / 2 }, MONITOR_DEFAULTTONEAREST) };
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            unsafe { let _ = GetMonitorInfoW(mon, &mut mi); }
            let wa = mi.rcWork;
            x = x.clamp(wa.left - start_px / 3, wa.right - start_px / 2);
            y = y.clamp(wa.top - start_px / 3, wa.bottom - start_px / 2);
            let mid = (mi.rcMonitor.left + mi.rcMonitor.right) / 2;
            (x, y, (x + start_px / 2) > mid)
        };

        if is_companion {
            let pair = match (store.settings.companion_pos_x, store.settings.companion_pos_y) {
                (Some(x), Some(y)) => (x, y),
                _ => {
                    let default_pair = (primary_work.right - start_px - 320, primary_work.bottom - start_px - 20);
                    let cn = util::wide("KimiQuotaPetRsMain");
                    let ct = util::wide("Kimi Quota Pet (Rust)");
                    let mut found_pair = None;
                    unsafe {
                        if let Ok(mh) = FindWindowW(PCWSTR(cn.as_ptr()), PCWSTR(ct.as_ptr())) {
                            let mut mr = RECT::default();
                            if GetWindowRect(mh, &mut mr).is_ok() {
                                let cw = start_px + 16;
                                let bh = ball::ball_badge_height(start_px, store.settings.ball_badge);
                                let ch = 8 + start_px + bh + 6;
                                let wx = mr.left - cw - 20;
                                let wy = mr.bottom - ch;
                                found_pair = Some((wx + 8, wy + 8));
                            }
                        }
                    }
                    found_pair.unwrap_or(default_pair)
                }
            };
            sx = pair.0;
            sy = pair.1;
            msr = true;
        } else if store.settings.ball {
            let pair = match (store.settings.ball_pos_x, store.settings.ball_pos_y) {
                (Some(x), Some(y)) => (x, y),
                _ => (primary_work.right - start_px - 260, primary_work.bottom - start_px - 40),
            };
            sx = pair.0;
            sy = pair.1;
            msr = true;
        }

        let (tx, rx) = mpsc::channel::<ReadingEvent>();
        let ctrl = Arc::new(PollControl {
            stop: AtomicBool::new(false),
            kick: AtomicBool::new(false),
            want_snap: AtomicBool::new(false),
            poll_ms: AtomicU64::new(store.settings.poll_ms),
        });
        // Sender is kept on the struct until setup_after_create spawns the worker thread.

        Box::new(Pet {
            hwnd: HWND::default(),
            exe_dir,
            sound,
            store,
            assets,
            lb: layout_box(false, false, start_px),
            dib_w: 0,
            dib_h: 0,
            hdc_mem: HDC::default(),
            hbmp_mem: HBITMAP::default(),
            last_win_rect: (i32::MIN, 0, 0, 0),
            sprite_x: sx,
            sprite_y: sy,
            mirror_side_right: msr,
            reading: None,
            stale: true,
            ever_failed: false,
            last_real: f64::NAN,
            base_drawn: f64::NAN,
            pending: 0.0,
            demo_offset: 0.0,
            demo_left: 0,
            month_reset_cached: None,
            p5h_rem_cached: None,
            p5h_last_ok: 0.0,
            reset5h_cached: None,
            hits: Vec::new(),
            floaters: Vec::new(),
            seq: 0,
            cue_gap: 0.0,
            hurt_hold: 0.0,
            shake_energy: 0.0,
            shake_clock: 0.0,
            snapping: false,
            snap_t: 0.0,
            snap_from: (0, 0),
            snap_to: (0, 0),
            rx,
            tx: Some(tx),
            ctrl,
            worker_started: false,
            last_tick: Instant::now(),
            last_cfg_check: Instant::now(),
            last_key: String::new(),
            last_mood: usize::MAX,
            timer_ms: 16,
            drag: false,
            drag_moved: false,
            drag_cursor0: (0, 0),
            drag_pos0: (0, 0),
            tray_icon,
            tray_added: false,
            cleaned: false,
            is_companion,
            ball_cache: BallCache::new(),
            ball_prev_cache: BallCache::new(),
            ball_prev_frame: 0,
            ball_fade_ms: 0.0,
            ball_fade_total_ms: 150.0,
            ball_total_frames: 1,
            jelly: ball::JellySpring::default(),
            ball_hop_t: 0.0,
            ball_stars_t: -1.0,
            ball_bubble_text: String::new(),
            ball_bubble_t: 0.0,
            ball_bubble_dur: 2.4,
            next_auto_clock: 3.5,
            ball_rng: (util::now_unix() as u64) ^ (std::process::id() as u64).wrapping_mul(0x9E3779B97F4A7C15),
            drag_prev_tick: (sx, sy),
            drag_vel: (0.0, 0.0),
            ball_cur_key: "idle".to_string(),
            ball_frame: 0,
            ball_acc: 0.0,
            ball_oneshot: false,
            ball_bob_clock: 0.0,
            last_dbl_at: 0.0,
            pending_click_at: None,
            click_times: Vec::new(),
            last_shared_seq: 0,
            last_done_pulse: ball::done_pulse(),
            work_bubble_cd: 20.0,
        })
    }

    fn is_ball(&self) -> bool {
        self.is_companion || self.store.settings.ball
    }

    fn cur_px(&self) -> i32 {
        if self.is_companion {
            self.store.settings.companion_px
        } else if self.store.settings.ball {
            self.store.settings.ball_px
        } else if self.store.settings.micro {
            self.store.settings.micro_px
        } else {
            self.store.settings.px
        }
    }

    fn flip_extra(&self) -> bool {
        if self.store.settings.micro { self.store.settings.micro_flip } else { self.store.settings.flip }
    }

    fn compute_mirror(&self) -> bool {
        if self.store.settings.corner == "free" {
            self.flip_extra()
        } else {
            self.mirror_side_right ^ self.flip_extra()
        }
    }

    pub fn setup_after_create(&mut self) {
        self.recompute_lb();
        self.ensure_surface();
        self.position_window(true);
        if !self.is_companion {
            self.add_tray();
            apply_app_theme(self.store.settings.dark);
            self.start_worker();
        }
        ball::start_activity_monitor();
        self.render_and_push();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            SetTimer(Some(self.hwnd), TIMER_ID, 16, None);
        }
        // Do not persist on startup: it rewrites settings.json (including new
        // default fields) even when the user did not move or configure anything.
    }

    fn start_worker(&mut self) {
        if self.worker_started {
            return;
        }
        self.worker_started = true;
        let Some(tx) = self.tx.take() else { return };
        let exe_dir = self.exe_dir.clone();
        let ctrl = self.ctrl.clone();
        let hwnd_val = self.hwnd.0 as usize;
        std::thread::spawn(move || {
            loop {
                if ctrl.stop.load(Ordering::Relaxed) {
                    break;
                }
                let snap = ctrl.want_snap.swap(false, Ordering::Relaxed);
                let res = quota::fetch_reading(&exe_dir);
                if tx.send(ReadingEvent { res, snap }).is_err() {
                    break;
                }
                unsafe {
                    let h = HWND(hwnd_val as *mut c_void);
                    let _ = PostMessageW(Some(h), WM_POLL_MSG, WPARAM(0), LPARAM(0));
                }
                let target_ms = ctrl.poll_ms.load(Ordering::Relaxed).max(2000);
                let mut waited = 0u64;
                while waited < target_ms {
                    if ctrl.stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if ctrl.kick.swap(false, Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                    waited += 100;
                }
            }
        });
    }

    fn recompute_lb(&mut self) {
        if self.is_ball() {
            let px = self.cur_px();
            let (ml, mt, cw, ch) = ball::ball_layout(px, self.store.settings.ball_badge);
            self.lb = LayoutBox { ml, mt, cw, ch };
        } else {
            let mirror = self.compute_mirror();
            self.lb = layout_box(self.store.settings.micro, mirror, self.cur_px());
        }
    }

    fn ensure_surface(&mut self) {
        self.recompute_lb();
        let (cw, ch) = (self.lb.cw, self.lb.ch);
        if self.hdc_mem.0.is_null() || self.dib_w != cw || self.dib_h != ch {
            unsafe {
                if self.hdc_mem.0 as usize != 0 {
                    let _ = DeleteDC(self.hdc_mem);
                    self.hdc_mem = HDC::default();
                }
                if self.hbmp_mem.0 as usize != 0 {
                    let _ = DeleteObject(HGDIOBJ(self.hbmp_mem.0));
                    self.hbmp_mem = HBITMAP::default();
                }
                let hdc = CreateCompatibleDC(None);
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: cw,
                        biHeight: -ch,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits: *mut c_void = ptr::null_mut();
                let hbmp = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap_or_default();
                SelectObject(hdc, HGDIOBJ(hbmp.0));
                self.hdc_mem = hdc;
                self.hbmp_mem = hbmp;
                self.dib_w = cw;
                self.dib_h = ch;
            }
            self.last_win_rect = (i32::MIN, 0, 0, 0);
        }
    }

    fn position_window(&mut self, force: bool) {
        let wx = self.sprite_x - self.lb.ml;
        let wy = self.sprite_y - self.lb.mt;
        let target = (wx, wy, self.lb.cw, self.lb.ch);
        let mut actual_diff = true;
        unsafe {
            let mut r = RECT::default();
            if GetWindowRect(self.hwnd, &mut r).is_ok() {
                actual_diff = (r.left, r.top, r.right - r.left, r.bottom - r.top) != target;
            }
        }
        if force || actual_diff || self.last_win_rect != target {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    wx,
                    wy,
                    self.lb.cw,
                    self.lb.ch,
                    SWP_NOACTIVATE,
                );
            }
            self.last_win_rect = target;
        }
    }

    fn clamp_pos_visible(&mut self) {
        let px = self.cur_px();
        let wa = Self::monitor_work_at(self.sprite_x + px / 2, self.sprite_y + px / 2);
        let min_x = wa.left - px / 3;
        let max_x = (wa.right - px / 3).max(min_x + 1);
        let min_y = wa.top - px / 3;
        let max_y = (wa.bottom - px / 3).max(min_y + 1);
        self.sprite_x = self.sprite_x.clamp(min_x, max_x);
        self.sprite_y = self.sprite_y.clamp(min_y, max_y);
    }

    fn end_drag_no_snap(&mut self) {
        if self.drag {
            self.drag = false;
            unsafe {
                if windows::Win32::UI::Input::KeyboardAndMouse::GetCapture() == self.hwnd {
                    let _ = ReleaseCapture();
                }
            }
            self.clamp_pos_visible();
            self.persist_pos();
            self.recompute_lb();
            self.position_window(true);
            self.render_and_push();
        }
    }

    pub fn render_and_push(&mut self) {
        if self.is_ball() {
            self.render_ball();
            return;
        }
        let px = self.cur_px();
        let ensure_res = if self.store.settings.micro {
            self.assets.micro_set.ensure(px)
        } else {
            self.assets.std_set.ensure(px)
        };
        if ensure_res.is_err() {
            return;
        }
        self.ensure_surface();
        let view = self.build_view();
        if let Ok(g) = gp::Graphics::from_hdc(self.hdc_mem) {
            render_frame(&g, &self.assets, &view, &self.lb);
            g.flush();
        }
        self.present_dib();
    }

    fn present_dib(&mut self) {
        unsafe {
            let dst = POINT { x: self.sprite_x - self.lb.ml, y: self.sprite_y - self.lb.mt };
            let sz = SIZE { cx: self.lb.cw, cy: self.lb.ch };
            let src = POINT { x: 0, y: 0 };
            let bf = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            self.position_window(false);
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&dst),
                Some(&sz),
                Some(self.hdc_mem),
                Some(&src),
                COLORREF(0),
                Some(&bf),
                ULW_ALPHA,
            );
        }
    }

    fn ball_base_key(&self) -> &'static str {
        let low = self.reading.as_ref().map(|r| r.low_quota()).unwrap_or(false);
        let auto = self.store.settings.ball_auto_state;
        ball::base_anim_key(self.stale, low, ball::kimi_busy(), auto)
    }

    fn switch_ball_seq(&mut self, key: &str, oneshot: bool, reps: u32) {
        if self.ball_cache.key != key || self.ball_cache.images.is_empty() {
            std::mem::swap(&mut self.ball_cache, &mut self.ball_prev_cache);
            self.ball_prev_frame = self.ball_frame;
            self.ball_cache.ensure(key);
            self.ball_fade_total_ms = if oneshot { 85.0 } else { 160.0 };
            self.ball_fade_ms = if self.ball_prev_cache.images.is_empty() { 0.0 } else { self.ball_fade_total_ms };
        } else {
            self.ball_fade_ms = 0.0;
        }
        self.ball_cur_key = key.to_string();
        self.ball_frame = 0;
        self.ball_acc = 0.0;
        self.ball_oneshot = oneshot;
        self.ball_total_frames = self.ball_cache.len().max(1) * reps.max(1) as usize;
        self.last_key.clear();
    }

    fn ensure_ball_playback(&mut self) {
        if self.ball_oneshot {
            self.ball_cache.ensure(&self.ball_cur_key);
            return;
        }
        let target = self.ball_base_key();
        if self.ball_cur_key != target || self.ball_cache.key != target {
            self.switch_ball_seq(target, false, 1);
        }
    }

    fn ball_trigger(&mut self, key: &str) {
        self.ball_trigger_reps(key, 1);
    }

    fn set_ball_bubble(&mut self, text: &str, dur: f64) {
        self.ball_bubble_text = text.to_string();
        self.ball_bubble_dur = dur.max(0.4);
        self.ball_bubble_t = self.ball_bubble_dur;
    }

    fn random_bubble(&mut self, choices: &[&str], dur: f64) {
        let r = ball::next_rand_u64(&mut self.ball_rng) as usize % choices.len();
        self.set_ball_bubble(choices[r], dur);
    }

    fn ball_trigger_reps(&mut self, key: &str, reps: u32) {
        self.switch_ball_seq(key, true, reps);
        self.set_timer_interval(16);
        match key {
            "wobble" => {
                self.jelly.impulse(2.4, 11.0);
            }
            "click" => {
                self.jelly.impulse(-2.8, 3.5);
                if self.store.settings.ball_lively {
                    let r = ball::next_rand_u64(&mut self.ball_rng) % 100;
                    if r < 45 {
                        self.random_bubble(&["嘿嘿", "在呢", "痒～", "戳我干嘛"], 1.5);
                    }
                }
            }
            "double_click" => {
                self.jelly.impulse(3.2, -4.5);
                self.ball_stars_t = 0.0;
            }
            "angry" => {
                self.jelly.impulse(-3.0, -11.0);
                if self.store.settings.ball_lively {
                    self.set_ball_bubble("哼！", 1.7);
                }
            }
            "celebrate" => {
                self.ball_stars_t = 0.0;
                self.ball_hop_t = 0.62;
                self.jelly.impulse(2.8, 2.0);
            }
            "hop" => {
                self.ball_hop_t = 0.62;
                self.jelly.impulse(2.8, 2.0);
            }
            "sleepy" => {
                if self.store.settings.ball_lively {
                    self.set_ball_bubble("z Z", reps as f64 * 1.3);
                }
            }
            _ => {}
        }
    }

    fn ball_fx_state(&self) -> ball::BallFx {
        let px = self.cur_px() as f32;
        let mut lift_y = 0.0f32;
        if self.ball_cur_key == "focus" && !self.ball_oneshot {
            lift_y += (self.ball_bob_clock * 3.2).sin() as f32 * (px * 0.012).max(1.0);
        }
        if self.ball_hop_t > 0.0 {
            let dur = 0.62f32;
            let u = (1.0 - self.ball_hop_t as f32 / dur).clamp(0.0, 1.0);
            lift_y -= 4.0 * u * (1.0 - u) * px * 0.22;
        }
        if self.drag && self.drag_moved {
            lift_y -= px * 0.05;
        }
        let bubble = if self.ball_bubble_t > 0.0 && !self.ball_bubble_text.is_empty() {
            let age = (self.ball_bubble_dur - self.ball_bubble_t).max(0.0) as f32;
            let a_in = (age / 0.16).clamp(0.0, 1.0);
            let a_out = (self.ball_bubble_t as f32 / 0.32).clamp(0.0, 1.0);
            Some((self.ball_bubble_text.clone(), a_in.min(a_out)))
        } else {
            None
        };
        ball::BallFx {
            sx: self.jelly.sx,
            sy: self.jelly.sy,
            lean: self.jelly.lean,
            lift_y,
            stars_t: self.ball_stars_t,
            bubble,
        }
    }

    fn ball_hit_test(&self, cx: i32, cy: i32) -> bool {
        let px = self.cur_px();
        let rx = self.lb.ml + px / 2;
        let ry = self.lb.mt + px / 2;
        let r = (px as f32 * 0.46) as i32;
        let dx = cx - rx;
        let dy = cy - ry;
        if dx * dx + dy * dy <= r * r {
            return true;
        }
        if self.store.settings.ball_badge && cy >= self.lb.mt + px && cy <= self.lb.ch {
            let pad = 10;
            if cx >= self.lb.ml - pad && cx <= self.lb.cw - self.lb.ml + pad {
                return true;
            }
        }
        false
    }

    fn render_ball(&mut self) {
        self.ensure_ball_playback();
        self.ensure_surface();
        let px = self.cur_px();
        let show_badge = self.store.settings.ball_badge;
        let badge_txt = if show_badge {
            Some(ball::ball_badge_text(self.reading.as_ref(), self.stale))
        } else {
            None
        };
        let fx = self.ball_fx_state();
        let fade_k = if self.ball_fade_ms > 0.0 && self.ball_fade_total_ms > 0.0 {
            (1.0 - self.ball_fade_ms / self.ball_fade_total_ms).clamp(0.0, 1.0) as f32
        } else {
            1.0
        };
        let lb = LayoutBox { cw: self.lb.cw, ch: self.lb.ch, ml: self.lb.ml, mt: self.lb.mt };
        let prev = if fade_k < 0.995 { Some(self.ball_prev_cache.images.as_slice()) } else { None };
        if let Ok(g) = gp::Graphics::from_hdc(self.hdc_mem) {
            ball::render_ball_scene(
                &g,
                &self.ball_cache.images,
                self.ball_frame,
                prev,
                self.ball_prev_frame,
                fade_k,
                &lb,
                px,
                badge_txt.as_deref(),
                &fx,
            );
            g.flush();
        }
        self.present_dib();
    }

    fn current_mood(&self) -> usize {
        if !self.hits.is_empty() || self.hurt_hold > 0.0 {
            MOOD_HURT
        } else if self.stale {
            MOOD_OFFLINE
        } else if let Some(r) = &self.reading {
            if r.low_quota() {
                MOOD_WORRY
            } else if self.is_night() {
                MOOD_WORRY
            } else {
                MOOD_NORMAL
            }
        } else {
            MOOD_NORMAL
        }
    }

    fn is_night(&self) -> bool {
        let s = &self.store.settings;
        if !s.night {
            return false;
        }
        let h = util::local_hour();
        if s.night_in > s.night_out {
            h >= s.night_in || h < s.night_out
        } else if s.night_in < s.night_out {
            h >= s.night_in && h < s.night_out
        } else {
            false
        }
    }

    fn build_view(&self) -> FrameView {
        let now = util::now_unix();
        let px = self.cur_px();
        let mirror = self.compute_mirror();
        let scale = px as f32 / SPRITE_SRC as f32;
        let shake_max = 12.0f32.min(px as f32 * 0.06);
        let amp = self.shake_energy.clamp(0.0, 1.0) as f32 * shake_max;
        let shake_x = if amp > 0.3 { (amp as f64 * (self.shake_clock * 73.0).sin()).round() as i32 } else { 0 };
        let shake_y = if amp > 0.3 { (amp as f64 * 0.8 * (self.shake_clock * 61.0).cos()).round() as i32 } else { 0 };

        let disp = (self.base_drawn - self.demo_offset).max(0.0);
        let is_plan = self.reading.as_ref().map(|r| r.is_plan).unwrap_or(true);
        let extra_cny = if is_plan { 0.0 } else { disp };

        let p5h_used_pct = self.p5h_rem_cached.map(|rem| (100.0 - rem).clamp(0.0, 100.0));
        let age = now - self.p5h_last_ok;
        let (use_pct, dim, cd_min) = if p5h_used_pct.is_some() && self.p5h_last_ok > 0.0 && age < 1800.0 {
            (p5h_used_pct, age >= 600.0, None)
        } else {
            (None, true, self.reset5h_cached.map(|t| (t - now) / 60.0).filter(|m| *m >= 0.0))
        };

        let p5h_elapsed_frac = match self.reset5h_cached {
            Some(t) => {
                let min_left = (t - now) / 60.0;
                if min_left >= 0.0 { (1.0 - min_left / 300.0).clamp(0.0, 1.0) } else { -1.0 }
            }
            None => -1.0,
        };
        let month_elapsed = self.month_reset_cached.map(|t| util::month_elapsed_frac(t, now)).unwrap_or(-1.0);

        let head_x = (self.lb.ml + shake_x) as f32 + if mirror { 0.49 * px as f32 } else { 0.51 * px as f32 };
        let head_y = (self.lb.mt + shake_y) as f32 + 0.33 * px as f32;
        let em = (34.0 * scale).max(13.0);
        let mut floaters = Vec::with_capacity(self.floaters.len());
        for fl in &self.floaters {
            let t = (fl.t / fl.dur).clamp(0.0, 1.0);
            let alpha = if t < 0.55 { 1.0 } else { (1.0 - (t - 0.55) / 0.45).max(0.0) as f32 };
            let pop = if t < 0.18 { (0.62 + 0.38 * (t / 0.18)) as f32 } else { 1.0 };
            floaters.push(FloaterDraw {
                text: fl.text.clone(),
                x_center: head_x + (fl.jitter * (t * 9.0).sin()) as f32,
                y_top: head_y - (t * em as f64 * 2.7) as f32 - em as f32,
                alpha,
                pop,
            });
        }

        FrameView {
            micro: self.store.settings.micro,
            px,
            mirror,
            mood: self.current_mood(),
            shake_x,
            shake_y,
            red_alphas: self.hits.iter().map(|h| h.pulse() as f32).collect(),
            stale: self.stale,
            show_login_hint: self.ever_failed,
            is_plan,
            rem_pct: disp,
            extra_cny,
            month_elapsed,
            p5h_used_pct: use_pct,
            p5h_dim: dim,
            p5h_countdown_min: cd_min,
            p5h_elapsed_frac,
            floaters,
        }
    }

    fn is_animating(&self) -> bool {
        self.is_ball()
            || !self.hits.is_empty()
            || !self.floaters.is_empty()
            || self.demo_left > 0
            || self.pending > 1e-6
            || self.cue_gap > 0.0
            || self.hurt_hold > 0.0
            || self.shake_energy > 0.01
            || self.snapping
    }

    fn set_timer_interval(&mut self, ms: u32) {
        if self.timer_ms != ms {
            self.timer_ms = ms;
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_ID, ms, None);
            }
        }
    }

    pub fn tick(&mut self) {
        let now_inst = Instant::now();
        let dt = (now_inst - self.last_tick).as_secs_f64().clamp(0.0, 0.25);
        self.last_tick = now_inst;

        let events: Vec<ReadingEvent> = self.rx.try_iter().collect();
        let had_events = !events.is_empty();
        for ev in events {
            match ev.res {
                Ok(r) => self.apply_reading(r, ev.snap),
                Err(f) => {
                    let was_ok = !self.stale;
                    self.stale = true;
                    self.ever_failed = true;
                    self.last_key.clear();
                    if was_ok {
                        self.sound.play_warn();
                    }
                    if f.no_cred {
                        self.util_log_fail("no credential on either source");
                    } else {
                        self.util_log_fail(&format!("poll failed: {}", f.why));
                    }
                }
            }
        }

        if !self.is_companion {
            if had_events || (self.reading.is_some() && SHARED_QUOTA_SEQ.load(Ordering::Relaxed) == 0) {
                if let Ok(mut g) = shared_quota_cell().lock() {
                    *g = self.reading.clone().map(|r| (r, self.stale));
                }
                SHARED_QUOTA_SEQ.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            let seq = SHARED_QUOTA_SEQ.load(Ordering::Relaxed);
            if seq != self.last_shared_seq {
                self.last_shared_seq = seq;
                if let Ok(g) = shared_quota_cell().lock() {
                    if let Some((r, st)) = g.as_ref() {
                        self.reading = Some(r.clone());
                        self.p5h_rem_cached = r.p5h_rem_pct;
                        self.stale = *st;
                        self.last_key.clear();
                    }
                }
            }
        }

        if self.last_cfg_check.elapsed().as_secs_f64() >= 1.0 {
            self.last_cfg_check = Instant::now();
            let prev = self.store.settings.clone();
            if self.store.reload_if_changed().is_some() {
                self.apply_settings_change(&prev, false);
            }
            if !self.is_companion {
                self.sync_companion_setting();
            }
        }

        if self.is_ball() {
            self.ball_bob_clock += dt;
            self.ensure_ball_playback();

            self.ball_fade_ms = (self.ball_fade_ms - dt * 1000.0).max(0.0);
            if self.ball_fade_ms <= 0.0 && !self.ball_prev_cache.images.is_empty() {
                self.ball_prev_cache.images.clear();
                self.ball_prev_cache.ms.clear();
                self.ball_prev_cache.key.clear();
            }

            let total = self.ball_total_frames.max(self.ball_cache.len()).max(1);
            let res = ball::step_frames_ms(
                &mut self.ball_frame,
                &mut self.ball_acc,
                dt,
                &self.ball_cache.ms,
                total,
                !self.ball_oneshot,
            );
            if self.ball_oneshot && res.finished {
                self.ball_oneshot = false;
                self.ball_total_frames = 0;
                self.ensure_ball_playback();
            }

            if self.drag && self.drag_moved {
                let vx = (self.sprite_x - self.drag_prev_tick.0) as f32 / dt.max(0.008) as f32;
                let vy = (self.sprite_y - self.drag_prev_tick.1) as f32 / dt.max(0.008) as f32;
                self.drag_vel.0 = self.drag_vel.0 * 0.65 + vx * 0.35;
                self.drag_vel.1 = self.drag_vel.1 * 0.65 + vy * 0.35;
            } else {
                self.drag_vel.0 *= 0.8;
                self.drag_vel.1 *= 0.8;
            }
            self.drag_prev_tick = (self.sprite_x, self.sprite_y);

            let busy_now = ball::kimi_busy() && self.store.settings.ball_auto_state;
            let (mut tsx, mut tsy, mut tlean) = if self.ball_oneshot {
                (1.0f32, 1.0f32, 0.0f32)
            } else {
                let breath_amp = if busy_now { 0.018 } else { 0.026 };
                let rate = if busy_now { 4.4 } else { 2.3 };
                let b = (self.ball_bob_clock * rate).sin() as f32 * breath_amp;
                let sy = 1.0 + b;
                (sy.recip(), sy, 0.0)
            };
            if self.drag && self.drag_moved {
                tlean = (self.drag_vel.0 / 1900.0).clamp(-0.24, 0.24) as f32;
                let st = 1.0 + ((self.drag_vel.1.abs() / 3200.0).clamp(0.0, 0.22) as f32);
                tsy = tsy * st;
                tsx = tsx / st;
            }
            self.jelly.update(dt, tsx, tsy, tlean);

            if self.ball_hop_t > 0.0 {
                self.ball_hop_t = (self.ball_hop_t - dt).max(0.0);
                if self.ball_hop_t == 0.0 {
                    self.jelly.impulse(-2.8, 0.0);
                }
            }
            if self.ball_stars_t >= 0.0 {
                self.ball_stars_t += dt / 1.35;
                if self.ball_stars_t >= 1.0 {
                    self.ball_stars_t = -1.0;
                }
            }
            if self.ball_bubble_t > 0.0 {
                self.ball_bubble_t = (self.ball_bubble_t - dt).max(0.0);
            }
            self.work_bubble_cd = (self.work_bubble_cd - dt).max(0.0);

            let pulse = ball::done_pulse();
            if pulse != self.last_done_pulse {
                self.last_done_pulse = pulse;
                if self.store.settings.ball_auto_state
                    && !self.ball_oneshot
                    && !self.drag
                    && self.pending_click_at.is_none()
                {
                    self.ball_trigger("celebrate");
                    if self.store.settings.ball_lively {
                        self.random_bubble(&["搞定！", "完成啦", "好耶"], 2.2);
                    }
                }
            }

            if busy_now && self.work_bubble_cd <= 0.0 && !self.ball_oneshot && !self.drag && self.pending_click_at.is_none() && self.store.settings.ball_lively {
                self.work_bubble_cd = 22.0 + (ball::next_rand_u64(&mut self.ball_rng) % 15) as f64;
                let r = ball::next_rand_u64(&mut self.ball_rng) % 100;
                if r < 40 {
                    self.random_bubble(&["专注干活中", "思考ing", "认真工作中"], 2.4);
                }
            }

            if let Some(at) = self.pending_click_at {
                if at.elapsed().as_secs_f64() >= 0.22 {
                    self.pending_click_at = None;
                    let now_i = Instant::now();
                    self.click_times.retain(|t| now_i.duration_since(*t).as_secs_f64() < 0.85);
                    if self.click_times.len() >= 3 {
                        self.click_times.clear();
                        self.ball_trigger("angry");
                    } else {
                        self.ball_trigger("click");
                    }
                }
            }

            if self.store.settings.ball_lively && !self.ball_oneshot && !self.drag && self.pending_click_at.is_none() {
                if self.next_auto_clock <= self.ball_bob_clock - 30.0 {
                    self.next_auto_clock = self.ball_bob_clock + 2.5;
                }
                if self.ball_bob_clock >= self.next_auto_clock {
                    self.next_auto_clock = self.ball_bob_clock + 7.0 + (ball::next_rand_u64(&mut self.ball_rng) % 70) as f64 / 10.0;
                    match ball::pick_auto(&mut self.ball_rng, busy_now) {
                        ball::AutoAction::Wobble => {
                            self.ball_trigger("wobble");
                            if !busy_now && ball::next_rand_u64(&mut self.ball_rng) % 100 < 35 {
                                self.random_bubble(&["摇一摇", "舒展一下", "扭一扭"], 2.0);
                            }
                        }
                        ball::AutoAction::Hop => {
                            self.ball_trigger("hop");
                        }
                        ball::AutoAction::Sparkle => {
                            self.ball_trigger("celebrate");
                            self.random_bubble(&["好耶", "闪亮一下", "给你小星星"], 2.2);
                        }
                        ball::AutoAction::Sleepy => {
                            self.ball_trigger_reps("sleepy", 2);
                        }
                        ball::AutoAction::Nod => {
                            self.ball_trigger_reps("idle_alt", 1);
                            self.random_bubble(&["发个呆", "看看风景", "冒个泡"], 2.0);
                        }
                    }
                }
            }
        }

        self.cue_gap = (self.cue_gap - dt).max(0.0);
        self.hurt_hold = (self.hurt_hold - dt).max(0.0);
        if self.shake_energy > 0.0 {
            self.shake_clock += dt;
            self.shake_energy = (self.shake_energy - dt * 2.6).max(0.0);
        }

        for i in (0..self.hits.len()).rev() {
            self.hits[i].t += dt;
            if self.hits[i].t >= 0.55 {
                self.hits.remove(i);
            }
        }
        for i in (0..self.floaters.len()).rev() {
            self.floaters[i].t += dt;
            if self.floaters[i].t >= self.floaters[i].dur {
                self.floaters.remove(i);
            }
        }

        if self.cue_gap <= 0.0 {
            if self.pending >= STEP_YUAN - 1e-9 || self.pending > 1e-6 {
                let take = if self.pending >= STEP_YUAN - 1e-9 { STEP_YUAN } else { round4(self.pending) };
                self.pending = round4((self.pending - take).max(0.0));
                self.base_drawn = round4(self.base_drawn - take);
                self.fire_cue(take);
            } else if self.demo_left > 0 {
                self.demo_left -= 1;
                self.demo_offset = round4(self.demo_offset + STEP_YUAN);
                self.fire_cue(STEP_YUAN);
            }
        }
        if self.pending <= 1e-6 && self.last_real.is_finite() {
            self.pending = 0.0;
            self.base_drawn = self.last_real;
        }

        if self.snapping {
            self.snap_t += dt / 0.16;
            if self.snap_t >= 1.0 {
                self.sprite_x = self.snap_to.0;
                self.sprite_y = self.snap_to.1;
                self.snapping = false;
                self.persist_pos();
            } else {
                let e = 1.0 - (1.0 - self.snap_t).powi(3);
                self.sprite_x = (self.snap_from.0 as f64 + (self.snap_to.0 - self.snap_from.0) as f64 * e).round() as i32;
                self.sprite_y = (self.snap_from.1 as f64 + (self.snap_to.1 - self.snap_from.1) as f64 * e).round() as i32;
            }
        }

        let mood = if self.is_ball() { 99 } else { self.current_mood() };
        let key = if self.is_ball() {
            format!(
                "ball|{}|{}|{}|{}|{}|{}|{}",
                self.ball_cur_key,
                self.ball_frame,
                self.cur_px(),
                if self.store.settings.ball_badge { 1 } else { 0 },
                self.stale as u8,
                (self.jelly.sy * 10000.0).round() as i32,
                ball::ball_badge_text(self.reading.as_ref(), self.stale)
            )
        } else {
            format!(
                "{}|{}|{}|{}|{:.2}|{:.1}|{}|{}",
                mood,
                self.stale,
                if self.store.settings.micro { 1 } else { 0 },
                if self.compute_mirror() { 1 } else { 0 },
                self.base_drawn - self.demo_offset,
                self.p5h_used_pct_view_key(),
                (util::now_unix() / 60.0).floor() as i64,
                (self.reset5h_cached.map(|t| ((t - util::now_unix()) / 60.0).round() as i64).unwrap_or(-1))
            )
        };
        let mut dirty = key != self.last_key || mood != self.last_mood;
        self.last_key = key;
        self.last_mood = mood;

        if self.is_animating() {
            dirty = true;
            self.set_timer_interval(16);
        } else {
            self.set_timer_interval(500);
        }
        if dirty {
            self.render_and_push();
        }
    }

    fn p5h_used_pct_view_key(&self) -> f64 {
        self.p5h_rem_cached.map(|r| 100.0 - r).unwrap_or(-1.0)
    }

    fn util_log_fail(&mut self, msg: &str) {
        util::log(msg);
    }

    fn fire_cue(&mut self, amount: f64) {
        self.seq += 1;
        self.hits.push(HitFx { t: 0.0 });
        if self.hits.len() > 12 {
            self.hits.remove(0);
        }
        let unit = if self.reading.as_ref().map(|r| r.is_plan).unwrap_or(true) { "%" } else { "" };
        let text = format!("-{:.2}{}", amount, unit);
        let jitter = ((self.seq.wrapping_mul(2654435761) % 17) as f64 - 8.0) * 0.75;
        self.floaters.push(FloaterFx { t: 0.0, dur: 1.05, jitter, text });
        self.hurt_hold = 1.0;
        self.cue_gap = 0.2;
        self.shake_energy = 1.0;
        self.sound.play_hit(self.store.settings.volume);
        if self.is_ball() && !self.ball_oneshot {
            self.ball_trigger("angry");
            if self.store.settings.ball_lively {
                self.set_ball_bubble("又扣额度…", 1.8);
            }
        }
    }

    fn apply_reading(&mut self, r: Reading, mut snap: bool) {
        if r.month_reset_at.is_some() {
            self.month_reset_cached = r.month_reset_at;
        }
        if let Some(p5) = r.p5h_rem_pct {
            self.p5h_rem_cached = Some(p5);
            self.p5h_last_ok = util::now_unix();
        }
        if r.reset5h_at.is_some() {
            self.reset5h_cached = r.reset5h_at;
        }
        let old_is_plan = self.reading.as_ref().map(|x| x.is_plan);
        if let Some(old) = old_is_plan {
            if old != r.is_plan {
                snap = true;
            }
        }
        if snap || !self.last_real.is_finite() || r.remaining >= self.last_real {
            self.pending = 0.0;
            self.base_drawn = r.remaining;
            self.demo_offset = 0.0;
            self.demo_left = 0;
        } else {
            let drop_amt = self.last_real - r.remaining;
            self.pending = (self.pending + drop_amt).min(10.0);
        }
        self.last_real = r.remaining;
        self.stale = false;
        self.reading = Some(r);
        self.last_key.clear();
        self.render_and_push();
    }

    pub fn demo_steps(&mut self, steps: u32) {
        self.demo_left = (self.demo_left + steps).min(400);
    }

    fn persist_pos(&mut self) {
        if self.is_companion {
            self.store.settings.companion_pos_x = Some(self.sprite_x);
            self.store.settings.companion_pos_y = Some(self.sprite_y);
            update_companion_saved(&self.exe_dir, self.store.settings.companion_px, self.sprite_x, self.sprite_y, None);
            return;
        }
        if self.store.settings.ball {
            self.store.settings.ball_pos_x = Some(self.sprite_x);
            self.store.settings.ball_pos_y = Some(self.sprite_y);
            self.store.save();
            return;
        }
        if self.store.settings.micro {
            self.store.settings.micro_pos_x = Some(self.sprite_x);
            self.store.settings.micro_pos_y = Some(self.sprite_y);
        } else {
            self.store.settings.pos_x = Some(self.sprite_x);
            self.store.settings.pos_y = Some(self.sprite_y);
        }
        self.store.save();
    }

    fn primary_work_area() -> RECT {
        unsafe {
            let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            mi.rcWork
        }
    }

    fn monitor_work_at(x: i32, y: i32) -> RECT {
        unsafe {
            let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            mi.rcWork
        }
    }

    fn snap_to_corner_now(&mut self) {
        let corner = self.store.settings.corner.clone();
        if corner != "left" && corner != "right" {
            return;
        }
        let wa = Self::primary_work_area();
        self.mirror_side_right = corner == "right";
        self.recompute_lb();
        let wx = if corner == "left" { wa.left + 8 } else { wa.right - self.lb.cw - 8 };
        let wy = wa.bottom - self.lb.ch;
        self.snap_from = (self.sprite_x, self.sprite_y);
        self.snap_to = (wx + self.lb.ml, wy + self.lb.mt);
        self.snap_t = 0.0;
        self.snapping = true;
        self.position_window(false);
        self.render_and_push();
    }

    fn set_main_role(&mut self, role: u8) {
        if self.is_companion {
            return;
        }
        let new_ball = role == 2;
        let new_micro = role == 1;
        if self.store.settings.ball == new_ball && self.store.settings.micro == new_micro {
            return;
        }
        let old_px = self.cur_px();
        let old_cx = self.sprite_x + old_px / 2;
        let old_bottom = self.sprite_y + old_px;
        self.persist_pos();
        self.store.settings.ball = new_ball;
        self.store.settings.micro = new_micro;
        self.ball_oneshot = false;
        self.snapping = false;
        self.recompute_lb();
        if new_ball {
            let pair = match (self.store.settings.ball_pos_x, self.store.settings.ball_pos_y) {
                (Some(x), Some(y)) => (x, y),
                _ => {
                    let px = self.cur_px();
                    (old_cx - px / 2, old_bottom - px)
                }
            };
            self.sprite_x = pair.0;
            self.sprite_y = pair.1;
        } else if self.store.settings.corner == "left" || self.store.settings.corner == "right" {
            self.snap_to_corner_now();
            self.store.save();
            return;
        } else {
            let saved = if new_micro {
                (self.store.settings.micro_pos_x, self.store.settings.micro_pos_y)
            } else {
                (self.store.settings.pos_x, self.store.settings.pos_y)
            };
            if let (Some(x), Some(y)) = saved {
                self.sprite_x = x;
                self.sprite_y = y;
            }
        }
        self.recompute_lb();
        self.ensure_surface();
        self.position_window(true);
        self.last_key.clear();
        self.render_and_push();
        self.store.save();
    }


    fn set_size_px(&mut self, px: i32) {
        let old_px = self.cur_px();
        let bottom = self.sprite_y + old_px;
        let cx = self.sprite_x + old_px / 2;
        if self.is_companion {
            self.store.settings.companion_px = px.clamp(80, 360);
        } else if self.store.settings.ball {
            self.store.settings.ball_px = px.clamp(80, 360);
        } else if self.store.settings.micro {
            self.store.settings.micro_px = px.clamp(60, 800);
        } else {
            self.store.settings.px = px.clamp(80, 1024);
        }
        self.recompute_lb();
        let npx = self.cur_px();
        self.sprite_x = cx - npx / 2;
        self.sprite_y = bottom - npx;
        self.ensure_surface();
        self.position_window(true);
        self.render_and_push();
        self.persist_pos();
    }

    fn apply_settings_change(&mut self, prev: &Settings, from_menu: bool) {
        let s = self.store.settings.clone();
        if s.sound != prev.sound {
            self.sound.set_enabled(s.sound);
        }
        if s.volume != prev.volume {
            self.sound.set_volume(s.volume);
        }
        if s.dark != prev.dark {
            apply_app_theme(s.dark);
        }
        if self.is_companion {
            self.store.settings.companion_px = s.companion_px;
            self.store.settings.ball_badge = s.ball_badge;
            self.store.settings.ball_auto_state = s.ball_auto_state;
            self.recompute_lb();
            self.ensure_surface();
            self.position_window(true);
            self.render_and_push();
            return;
        }
        self.ctrl.poll_ms.store(s.poll_ms, Ordering::Relaxed);
        if s.ball != prev.ball {
            self.set_main_role(if s.ball { 2 } else if s.micro { 1 } else { 0 });
            return;
        }
        if s.ball {
            if s.ball_px != prev.ball_px || s.ball_badge != prev.ball_badge {
                self.recompute_lb();
                self.ensure_surface();
                self.position_window(true);
            }
            self.render_and_push();
            return;
        }
        let pos_changed = s.px != prev.px
            || s.micro_px != prev.micro_px
            || s.micro != prev.micro
            || s.flip != prev.flip
            || s.micro_flip != prev.micro_flip
            || s.corner != prev.corner;
        if pos_changed && from_menu {
            // Menu handlers already handle geometry transitions individually.
            return;
        }
        if pos_changed {
            let bottom = self.sprite_y + prev.px.min(800).max(80);
            let cx = self.sprite_x + self.cur_px() / 2;
            self.recompute_lb();
            if s.corner != prev.corner && (s.corner == "left" || s.corner == "right") {
                self.snap_to_corner_now();
            } else {
                if s.px != prev.px || s.micro_px != prev.micro_px || s.micro != prev.micro {
                    let npx = self.cur_px();
                    self.sprite_x = cx - npx / 2;
                    let _ = bottom;
                    self.sprite_y = self.sprite_y + prev.px - npx;
                }
                self.ensure_surface();
                self.position_window(true);
            }
        }
        self.render_and_push();
    }

    fn set_corner(&mut self, corner: &str) {
        self.store.settings.corner = corner.to_string();
        if corner == "left" || corner == "right" {
            self.snap_to_corner_now();
        } else {
            self.recompute_lb();
            self.persist_pos();
            self.render_and_push();
        }
        self.store.save();
    }

    fn toggle_flip(&mut self) {
        if self.store.settings.micro {
            self.store.settings.micro_flip = !self.store.settings.micro_flip;
        } else {
            self.store.settings.flip = !self.store.settings.flip;
        }
        self.recompute_lb();
        self.position_window(true);
        self.render_and_push();
        self.store.save();
    }

    fn show_menu(&mut self) {
        if self.is_companion {
            self.show_companion_menu();
            return;
        }
        unsafe {
            let root = CreatePopupMenu().unwrap_or_default();
            let s = &self.store.settings;

            self.menu_item(root, CMD_REFRESH, "立即刷新额度", false, true);
            self.menu_item(root, CMD_TEST_ONE, "测试一次扣费效果", false, true);

            let demo = CreatePopupMenu().unwrap_or_default();
            let unit = if self.reading.as_ref().map(|r| r.is_plan).unwrap_or(true) { "%" } else { " 元" };
            for (i, steps) in [5u32, 10, 20, 50].iter().enumerate() {
                let amt = *steps as f64 * STEP_YUAN;
                let label = if unit == "%" {
                    format!("-{:.2}%  ({} 次)", amt, steps)
                } else {
                    format!("-{:.2} 元  ({} 次)", amt, steps)
                };
                self.menu_item(demo, CMD_DEMO_BASE + i as u32, &label, false, true);
            }
            self.menu_item(demo, CMD_DEMO_CUSTOM, "自定义金额…", false, true);
            self.menu_popup(root, demo, "演示连续扣费", true);
            self.sep(root);

            let mode = CreatePopupMenu().unwrap_or_default();
            let is_b = self.is_ball();
            self.menu_item(mode, CMD_MODE_STD, "Standard（立绘举牌读数）", !is_b && !s.micro, true);
            self.menu_item(mode, CMD_MODE_MICRO, "Micro（坐姿笔记本立绘）", !is_b && s.micro, true);
            self.menu_item(mode, CMD_ROLE_BALL, "Kimi 蓝球（官方帧动画）", is_b, true);
            self.menu_popup(root, mode, "角色 / 模式", true);

            let bp = CreatePopupMenu().unwrap_or_default();
            self.menu_item(bp, CMD_COMPANION_TOGGLE, "同屏陪伴蓝球（立绘 + 蓝球同框）", is_companion_open(), true);
            self.menu_item(bp, CMD_BALL_BADGE, "蓝球下方显示额度小标签", s.ball_badge, true);
            self.menu_item(bp, CMD_BALL_AUTO, "联动 Kimi Code（干活眯眼 / 完成小动作）", s.ball_auto_state, true);
            self.menu_item(bp, CMD_BALL_LIVELY, "蓝球自主小动作、果冻回弹与碎碎念气泡", s.ball_lively, true);
            self.sep(bp);
            self.menu_item(bp, CMD_BALL_PLAY, "让蓝球表演一个动作", false, is_companion_open() || is_b);
            self.menu_popup(root, bp, "蓝球与陪伴", true);

            let sz = CreatePopupMenu().unwrap_or_default();
            let is_b = self.is_ball();
            let presets: &[i32] = if is_b { &BALL_PRESETS } else if s.micro { &MICRO_PRESETS } else { &STD_PRESETS };
            let cur_px = self.cur_px();
            for (i, p) in presets.iter().enumerate() {
                let label = if is_b {
                    format!("{} px", p)
                } else {
                    format!("{}  ({} px)", ["Piccolo", "Medio", "Grande"][i], p)
                };
                self.menu_item(sz, CMD_SIZE_BASE + i as u32, &label, cur_px == *p, true);
            }
            self.sep(sz);
            self.menu_item(sz, CMD_SIZE_CUSTOM, "自定义尺寸（像素）…", false, true);
            self.menu_popup(root, sz, "尺寸", true);

            let pos = CreatePopupMenu().unwrap_or_default();
            self.menu_item(pos, CMD_CORNER_LEFT, "左下角（停靠主显示器）", s.corner == "left", true);
            self.menu_item(pos, CMD_CORNER_RIGHT, "右下角（停靠主显示器）", s.corner == "right", true);
            self.menu_item(pos, CMD_CORNER_FREE, "不吸附（自由位置，重启保持）", s.corner == "free", true);
            self.sep(pos);
            self.menu_item(pos, CMD_FLIP, "翻转立绘", self.flip_extra() && !self.is_ball(), !self.is_ball());
            self.menu_popup(root, pos, "位置", true);

            let app = CreatePopupMenu().unwrap_or_default();
            self.menu_item(app, CMD_DARK, "月之暗面", s.dark, true);
            self.menu_item(app, CMD_LIGHT, "月之亮面", !s.dark, true);
            self.menu_popup(root, app, "外观", true);

            let snd = CreatePopupMenu().unwrap_or_default();
            self.menu_item(snd, CMD_SOUND_TOGGLE, "开启音效", s.sound, true);
            self.sep(snd);
            for (i, v) in [20, 40, 60, 80, 100].iter().enumerate() {
                let label = if *v == 0 { "静音".to_string() } else { format!("{}%", v) };
                self.menu_item(snd, CMD_VOL_BASE + i as u32, &label, s.volume == *v, true);
            }
            self.menu_popup(root, snd, "声音", true);

            self.menu_item(root, CMD_AUTOSTART, "开机自启", is_autostart(), true);
            self.sep(root);
            self.menu_item(root, CMD_QUIT, "退出", false, true);

            let mut pt = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenu(
                root,
                TRACK_POPUP_MENU_FLAGS(TPM_RIGHTBUTTON.0 | TPM_RETURNCMD.0 | TPM_NOANIMATION.0),
                pt.x,
                pt.y,
                None,
                self.hwnd,
                None,
            );
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(root);
            let id = cmd.0 as u32;
            if id != 0 {
                self.on_menu_command(id);
            }
        }
    }

    fn sep(&self, hmenu: HMENU) {
        unsafe {
            let _ = AppendMenuW(hmenu, MENU_ITEM_FLAGS(MF_SEPARATOR.0), 0, PCWSTR::null());
        }
    }

    fn menu_item(&self, hmenu: HMENU, id: u32, text: &str, checked: bool, enabled: bool) {
        unsafe {
            let mut flags = MF_STRING.0;
            if checked {
                flags |= MF_CHECKED.0;
            }
            if !enabled {
                flags |= MF_GRAYED.0 | MF_DISABLED.0;
            }
            let w = util::wide(text);
            let _ = AppendMenuW(hmenu, MENU_ITEM_FLAGS(flags), id as usize, PCWSTR(w.as_ptr()));
        }
    }

    fn menu_popup(&self, parent: HMENU, sub: HMENU, text: &str, enabled: bool) {
        unsafe {
            let mut flags = MF_POPUP.0;
            if !enabled {
                flags |= MF_GRAYED.0;
            }
            let w = util::wide(text);
            let _ = AppendMenuW(parent, MENU_ITEM_FLAGS(flags), sub.0 as usize, PCWSTR(w.as_ptr()));
        }
    }

    fn on_menu_command(&mut self, id: u32) {
        let prev = self.store.settings.clone();
        match id {
            CMD_REFRESH => {
                self.demo_offset = 0.0;
                self.demo_left = 0;
                self.ctrl.want_snap.store(true, Ordering::Relaxed);
                self.ctrl.kick.store(true, Ordering::Relaxed);
            }
            CMD_TEST_ONE => {
                if self.is_ball() { self.ball_trigger("angry"); } else { self.demo_steps(1); }
            }
            1010..=1013 => {
                let steps = [5u32, 10, 20, 50][(id - CMD_DEMO_BASE) as usize];
                self.demo_steps(steps);
            }
            CMD_DEMO_CUSTOM => {
                let unit = if self.reading.as_ref().map(|r| r.is_plan).unwrap_or(true) { "%" } else { " 元" };
                if let Some(s) = ask_input(self.hwnd, "自定义演示扣费", &format!("扣减金额{}（按 0.01 步进，最多 200 次）", unit), "0.05") {
                    if let Ok(v) = s.trim().parse::<f64>() {
                        if v.is_finite() && v > 0.0 {
                            let steps = ((v / STEP_YUAN).round() as i64).clamp(1, 200) as u32;
                            self.demo_steps(steps);
                        }
                    }
                }
            }
            CMD_MODE_STD => self.set_main_role(0),
            CMD_MODE_MICRO => self.set_main_role(1),
            CMD_ROLE_BALL => self.set_main_role(2),
            CMD_COMPANION_TOGGLE => {
                let next = !is_companion_open();
                self.store.settings.companion = next;
                self.store.save();
                self.sync_companion_setting();
            }
            CMD_BALL_BADGE => {
                self.store.settings.ball_badge = !self.store.settings.ball_badge;
                self.recompute_lb();
                self.ensure_surface();
                self.position_window(true);
                self.render_and_push();
                self.store.save();
            }
            CMD_BALL_AUTO => {
                self.store.settings.ball_auto_state = !self.store.settings.ball_auto_state;
                self.last_key.clear();
                self.store.save();
            }
            CMD_BALL_LIVELY => {
                self.store.settings.ball_lively = !self.store.settings.ball_lively;
                self.next_auto_clock = self.ball_bob_clock + 2.0;
                self.last_key.clear();
                self.store.save();
            }
            CMD_BALL_PLAY => {
                if self.is_ball() {
                    self.trigger_showcase();
                } else if let Some(h) = companion_hwnd_opt() {
                    unsafe { let _ = PostMessageW(Some(h), WM_BALL_TRIGGER, WPARAM(0), LPARAM(0)); }
                }
            }
            CMD_HIDE_COMPANION => {
                if self.is_companion {
                    self.close_companion_only();
                    return;
                }
            }
            2101..=2103 => {
                let i = (id - CMD_SIZE_BASE) as usize;
                let presets: &[i32] = if self.is_ball() { &BALL_PRESETS } else if self.store.settings.micro { &MICRO_PRESETS } else { &STD_PRESETS };
                self.set_size_px(presets[i]);
            }
            CMD_SIZE_CUSTOM => {
                let cur = self.cur_px().to_string();
                let prompt_txt = if self.is_ball() { "蓝球边长（像素，80–360）" } else { "立绘边长（像素，80–1024）" };
                if let Some(s) = ask_input(self.hwnd, "自定义尺寸", prompt_txt, &cur) {
                    if let Ok(v) = s.trim().parse::<i32>() {
                        self.set_size_px(v);
                    }
                }
            }
            CMD_CORNER_LEFT => self.set_corner("left"),
            CMD_CORNER_RIGHT => self.set_corner("right"),
            CMD_CORNER_FREE => self.set_corner("free"),
            CMD_FLIP => self.toggle_flip(),
            CMD_DARK => {
                self.store.settings.dark = true;
                apply_app_theme(true);
                self.store.save();
            }
            CMD_LIGHT => {
                self.store.settings.dark = false;
                apply_app_theme(false);
                self.store.save();
            }
            CMD_SOUND_TOGGLE => {
                self.store.settings.sound = !self.store.settings.sound;
                self.sound.set_enabled(self.store.settings.sound);
                self.store.save();
            }
            2410..=2414 => {
                let v = [20, 40, 60, 80, 100][(id - CMD_VOL_BASE) as usize];
                self.store.settings.volume = v;
                self.sound.set_volume(v);
                if !self.store.settings.sound {
                    self.store.settings.sound = true;
                    self.sound.set_enabled(true);
                }
                self.store.save();
            }
            CMD_AUTOSTART => {
                let on = !is_autostart();
                match set_autostart(on) {
                    Ok(()) => util::log(&format!("autostart set to {}", on)),
                    Err(e) => util::log(&format!("autostart failed: {}", e)),
                }
            }
            CMD_QUIT => self.shutdown(),
            _ => {}
        }
        let _ = prev;
        if self.worker_started {
            self.set_timer_interval(16);
            self.tick();
        }
    }

    fn sync_companion_setting(&mut self) {
        if self.is_companion {
            return;
        }
        let want = self.store.settings.companion;
        let open = is_companion_open();
        if want && !open {
            let _ = create_companion_window(self.exe_dir.clone());
        } else if !want && open {
            if let Some(h) = companion_hwnd_opt() {
                unsafe { let _ = PostMessageW(Some(h), WM_COMPANION_CLOSE, WPARAM(0), LPARAM(0)); }
            }
        }
    }

    fn trigger_showcase(&mut self) {
        let pick = ball::next_rand_u64(&mut self.ball_rng) % 4;
        match pick {
            0 => self.ball_trigger("wobble"),
            1 => self.ball_trigger("hop"),
            2 => self.ball_trigger("celebrate"),
            _ => self.ball_trigger("double_click"),
        }
        self.render_and_push();
    }

    fn show_companion_menu(&mut self) {
        unsafe {
            let root = CreatePopupMenu().unwrap_or_default();
            self.menu_item(root, CMD_BALL_PLAY, "让蓝球表演一个动作", false, true);
            self.menu_item(root, CMD_BALL_LIVELY, "蓝球自主小动作与气泡", self.store.settings.ball_lively, true);
            self.menu_item(root, CMD_BALL_BADGE, "显示蓝球额度小标签", self.store.settings.ball_badge, true);
            self.sep(root);
            let sz = CreatePopupMenu().unwrap_or_default();
            let cur = self.cur_px();
            for (i, p) in BALL_PRESETS.iter().enumerate() {
                self.menu_item(sz, CMD_SIZE_BASE + i as u32, &format!("{} px", p), cur == *p, true);
            }
            self.menu_item(sz, CMD_SIZE_CUSTOM, "自定义尺寸…", false, true);
            self.menu_popup(root, sz, "尺寸", true);
            self.sep(root);
            self.menu_item(root, CMD_HIDE_COMPANION, "隐藏这只陪伴蓝球", false, true);
            self.menu_item(root, CMD_QUIT, "退出全部桌宠（含立绘）", false, true);
            let mut pt = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenu(
                root,
                TRACK_POPUP_MENU_FLAGS(TPM_RIGHTBUTTON.0 | TPM_RETURNCMD.0 | TPM_NOANIMATION.0),
                pt.x, pt.y, None, self.hwnd, None,
            );
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(root);
            let id = cmd.0 as u32;
            if id != 0 {
                self.on_menu_command(id);
            }
        }
    }

    fn close_companion_only(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        self.persist_pos();
        update_companion_saved(
            &self.exe_dir,
            self.store.settings.companion_px,
            self.sprite_x,
            self.sprite_y,
            Some(false),
        );
        COMPANION_HWND.store(0, Ordering::Relaxed);
        self.ball_cache.images.clear();
        unsafe {
            if self.hdc_mem.0 as usize != 0 {
                let _ = DeleteDC(self.hdc_mem);
                self.hdc_mem = HDC::default();
            }
            if self.hbmp_mem.0 as usize != 0 {
                let _ = DeleteObject(HGDIOBJ(self.hbmp_mem.0));
                self.hbmp_mem = HBITMAP::default();
            }
            let _ = KillTimer(Some(self.hwnd), TIMER_ID);
            let _ = DestroyWindow(self.hwnd);
        }
    }

    fn add_tray(&mut self) {
        unsafe {
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                uFlags: windows::Win32::UI::Shell::NOTIFY_ICON_DATA_FLAGS(NIF_ICON.0 | NIF_MESSAGE.0 | NIF_TIP.0),
                uCallbackMessage: WM_TRAY_MSG,
                hIcon: self.tray_icon,
                ..Default::default()
            };
            let tip = util::wide("Kimi 额度桌宠 (Rust)");
            let n = tip.len().min(127);
            nid.szTip[..n].copy_from_slice(&tip[..n]);
            if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                self.tray_added = true;
            }
        }
    }

    pub fn shutdown(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        self.ctrl.stop.store(true, Ordering::Relaxed);
        self.ctrl.kick.store(true, Ordering::Relaxed);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_ID);
            if self.tray_added {
                let mut nid = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: self.hwnd,
                    uID: 1,
                    ..Default::default()
                };
                let _ = Shell_NotifyIconW(NIM_DELETE, &mut nid);
                self.tray_added = false;
            }
        }
        self.persist_pos();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        // Exit directly so quit also works when called from a nested modal menu loop.
        std::process::exit(0);
    }

    pub fn on_msg(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_CAPTURECHANGED | WM_CANCELMODE => {
                self.end_drag_no_snap();
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                // Handle sizing ourselves so DefWindowProc never resizes window out from under DIB.
                self.ensure_surface();
                self.position_window(true);
                self.render_and_push();
                Some(LRESULT(0))
            }
            WM_MOUSEACTIVATE => {
                Some(LRESULT(3)) // MA_NOACTIVATE: mouse clicks do not steal focus, menu can still be foregrounded
            }
            WM_NCHITTEST => {
                let mut pt = POINT {
                    x: (lparam.0 & 0xFFFF) as u16 as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32,
                };
                unsafe { let _ = ScreenToClient(self.hwnd, &mut pt); }
                let inside = if self.is_ball() {
                    self.ball_hit_test(pt.x, pt.y)
                } else {
                    hit_test_pixel(&self.assets, &self.build_view(), &self.lb, pt.x, pt.y)
                };
                if self.drag || inside {
                    Some(LRESULT(HTCLIENT as isize))
                } else {
                    Some(LRESULT(HTTRANSPARENT as isize))
                }
            }
            WM_LBUTTONDOWN => {
                let mut cur = POINT { x: 0, y: 0 };
                unsafe {
                    let _ = GetCursorPos(&mut cur);
                    SetCapture(self.hwnd);
                }
                self.drag = true;
                self.drag_moved = false;
                self.snapping = false;
                self.drag_cursor0 = (cur.x, cur.y);
                self.drag_pos0 = (self.sprite_x, self.sprite_y);
                Some(LRESULT(0))
            }
            WM_MOUSEMOVE => {
                if self.drag {
                    if (wparam.0 & 0x0001) == 0 {
                        // Left button not held: mouseup was lost, recover immediately.
                        self.end_drag_no_snap();
                        return Some(LRESULT(0));
                    }
                    let mut cur = POINT { x: 0, y: 0 };
                    unsafe { let _ = GetCursorPos(&mut cur); }
                    let dx = cur.x - self.drag_cursor0.0;
                    let dy = cur.y - self.drag_cursor0.1;
                    if dx * dx + dy * dy > 9 {
                        self.drag_moved = true;
                    }
                    if self.drag_moved {
                        self.sprite_x = self.drag_pos0.0 + dx;
                        self.sprite_y = self.drag_pos0.1 + dy;
                        // Auto mirror across monitor mid-line while moving (only when snapped corners).
                        if self.store.settings.corner != "free" && !self.is_companion && !self.is_ball() {
                            let mon = unsafe { MonitorFromPoint(POINT { x: self.sprite_x + self.cur_px() / 2, y: self.sprite_y + self.cur_px() / 2 }, MONITOR_DEFAULTTONEAREST) };
                            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                            unsafe { let _ = GetMonitorInfoW(mon, &mut mi); }
                            let mid = (mi.rcMonitor.left + mi.rcMonitor.right) / 2;
                            self.mirror_side_right = (self.sprite_x + self.cur_px() / 2) > mid;
                            self.recompute_lb();
                        }
                        self.position_window(false);
                        self.render_and_push();
                    }
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                if self.drag {
                    let was_click = !self.drag_moved;
                    if self.is_ball() && !was_click {
                        self.jelly.impulse(-3.4, 0.0);
                    }
                    self.drag = false;
                    unsafe { let _ = ReleaseCapture(); }
                    if self.store.settings.corner != "free" && self.drag_moved && !self.is_companion && !self.is_ball() {
                        // Decide side from where she was dropped on this monitor.
                        let wa = Self::monitor_work_at(self.sprite_x + self.cur_px() / 2, self.sprite_y + self.cur_px() / 2);
                        let cx = self.sprite_x + self.cur_px() / 2;
                        self.mirror_side_right = cx >= (wa.left + wa.right) / 2;
                        self.store.settings.corner = if self.mirror_side_right { "right".into() } else { "left".into() };
                        self.snap_to_corner_now();
                        self.store.save();
                    } else {
                        self.clamp_pos_visible();
                        self.recompute_lb();
                        self.position_window(true);
                        self.persist_pos();
                    }
                    if self.is_ball() && was_click && (util::now_unix() - self.last_dbl_at) >= 0.35 {
                        self.click_times.push(Instant::now());
                        self.pending_click_at = Some(Instant::now());
                    }
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDBLCLK => {
                if self.is_ball() {
                    self.pending_click_at = None;
                    self.last_dbl_at = util::now_unix();
                    self.ball_trigger("double_click");
                    self.render_and_push();
                }
                Some(LRESULT(0))
            }
            WM_COMPANION_CLOSE => {
                if self.is_companion {
                    self.close_companion_only();
                }
                Some(LRESULT(0))
            }
            WM_BALL_TRIGGER => {
                if self.is_ball() {
                    self.trigger_showcase();
                }
                Some(LRESULT(0))
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                let next = if delta > 0 { self.cur_px() + 20 } else { self.cur_px() - 20 };
                self.set_size_px(next);
                Some(LRESULT(0))
            }
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                self.show_menu();
                Some(LRESULT(0))
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as u32;
                if (1001..=2999).contains(&id) {
                    self.on_menu_command(id);
                }
                Some(LRESULT(0))
            }
            WM_TIMER => {
                if wparam.0 == TIMER_ID {
                    self.tick();
                }
                Some(LRESULT(0))
            }
            WM_POLL_MSG => {
                self.tick();
                Some(LRESULT(0))
            }
            WM_TRAY_MSG => {
                let lp = lparam.0 as u32;
                if lp == WM_LBUTTONDBLCLK {
                    if self.is_ball() { self.ball_trigger("click"); } else { self.demo_steps(1); }
                    self.tick();
                } else if lp == WM_RBUTTONUP || lp == WM_CONTEXTMENU {
                    self.show_menu();
                }
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                if self.is_companion {
                    self.close_companion_only();
                } else {
                    self.shutdown();
                }
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                if self.is_companion {
                    if COMPANION_HWND.load(Ordering::Relaxed) == self.hwnd.0 as usize {
                        COMPANION_HWND.store(0, Ordering::Relaxed);
                    }
                } else {
                    unsafe { PostQuitMessage(0); }
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }
}

impl Drop for Pet {
    fn drop(&mut self) {
        unsafe {
            if self.hdc_mem.0 as usize != 0 {
                let _ = DeleteDC(self.hdc_mem);
            }
            if self.hbmp_mem.0 as usize != 0 {
                let _ = DeleteObject(HGDIOBJ(self.hbmp_mem.0));
            }
            if self.tray_icon.0 as usize != 0 {
                let _ = DestroyIcon(self.tray_icon);
            }
        }
    }
}



pub fn create_companion_window(exe_dir: PathBuf) -> Option<HWND> {
    if is_companion_open() {
        return companion_hwnd_opt();
    }
    let hinst: HINSTANCE = unsafe {
        GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).unwrap_or_default()
    };
    let pet_box = Pet::allocate_companion(exe_dir);
    let raw: *mut Pet = Box::into_raw(pet_box);
    let class_name = util::wide("KimiQuotaPetRsMain");
    let title = util::wide("Kimi Blue Ball Companion");
    let ex_style = WINDOW_EX_STYLE(WS_EX_LAYERED.0 | WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0);
    let hwnd_res = unsafe {
        CreateWindowExW(
            ex_style,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            300,
            300,
            None,
            None,
            Some(hinst),
            Some(raw as *const c_void),
        )
    };
    match hwnd_res {
        Ok(hwnd) => {
            COMPANION_HWND.store(hwnd.0 as usize, Ordering::Relaxed);
            unsafe {
                (*raw).setup_after_create();
            }
            Some(hwnd)
        }
        Err(e) => {
            util::log(&format!("create companion window failed: {}", e.message()));
            None
        }
    }
}

pub unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        if let Some(p) = (cs.lpCreateParams as *mut Pet).as_mut() {
            p.hwnd = hwnd;
        }
    }
    let ptr_val = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if ptr_val != 0 {
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let pet = &mut *(ptr_val as *mut Pet);
        if let Some(r) = pet.on_msg(msg, wparam, lparam) {
            return r;
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

struct DlgData {
    done: bool,
    ok: bool,
    edit: HWND,
    result: String,
    initial: String,
    prompt: String,
}

unsafe fn finish_dlg(hwnd: HWND, ok: bool) {
    let pv = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if pv != 0 {
        let d = &mut *(pv as *mut DlgData);
        d.ok = ok;
        if ok && !d.edit.0.is_null() {
            let len = GetWindowTextLengthW(d.edit);
            if len >= 0 {
                let mut buf = vec![0u16; (len + 2) as usize];
                let n = GetWindowTextW(d.edit, &mut buf);
                buf.truncate((n as usize).max(0).min(buf.len()));
                d.result = String::from_utf16_lossy(&buf);
            }
        }
        d.done = true;
    }
    let _ = DestroyWindow(hwnd);
}

unsafe extern "system" fn dlg_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    match msg {
        WM_CREATE => {
            let pv = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if pv == 0 {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            let d = &mut *(pv as *mut DlgData);
            let inst: HINSTANCE = GetModuleHandleW(PCWSTR::null()).map(|m| HINSTANCE(m.0)).unwrap_or_default();

            let st_cls = util::wide("STATIC");
            let st_style = WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0);
            let pw = util::wide(&d.prompt);
            let _ = CreateWindowExW(
                WINDOW_EX_STYLE(0), PCWSTR(st_cls.as_ptr()), PCWSTR(pw.as_ptr()), st_style,
                16, 16, 344, 30, Some(hwnd), None, Some(inst), None,
            );

            let edit_cls = util::wide("EDIT");
            let edit_style = WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | WS_BORDER.0 | ES_AUTOHSCROLL as u32);
            if let Ok(ed) = CreateWindowExW(
                WINDOW_EX_STYLE(0), PCWSTR(edit_cls.as_ptr()), PCWSTR::null(), edit_style,
                16, 52, 328, 30, Some(hwnd), Some(HMENU(1000usize as *mut c_void)), Some(inst), None,
            ) {
                d.edit = ed;
                let iw = util::wide(&d.initial);
                SendMessageW(ed, WM_SETTEXT, None, Some(LPARAM(iw.as_ptr() as isize)));
            }

            let btn_cls = util::wide("BUTTON");
            let btn_style = WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | BS_PUSHBUTTON as u32);
            let okw = util::wide("确定");
            let cancelw = util::wide("取消");
            let _ = CreateWindowExW(
                WINDOW_EX_STYLE(0), PCWSTR(btn_cls.as_ptr()), PCWSTR(okw.as_ptr()), btn_style,
                164, 98, 86, 32, Some(hwnd), Some(HMENU(1usize as *mut c_void)), Some(inst), None,
            );
            let _ = CreateWindowExW(
                WINDOW_EX_STYLE(0), PCWSTR(btn_cls.as_ptr()), PCWSTR(cancelw.as_ptr()), btn_style,
                258, 98, 86, 32, Some(hwnd), Some(HMENU(2usize as *mut c_void)), Some(inst), None,
            );
            return LRESULT(0);
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as u32;
            if id == 1 {
                finish_dlg(hwnd, true);
                return LRESULT(0);
            } else if id == 2 {
                finish_dlg(hwnd, false);
                return LRESULT(0);
            }
        }
        WM_CLOSE => {
            finish_dlg(hwnd, false);
            return LRESULT(0);
        }
        WM_DESTROY => {
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub fn ask_input(owner: HWND, title: &str, prompt: &str, initial: &str) -> Option<String> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(PCWSTR::null()).map(|m| HINSTANCE(m.0)).unwrap_or_default();
        let cls_name = util::wide("KimiQuotaPetInputDlg");
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(dlg_proc),
            hInstance: inst,
            hCursor: cursor,
            lpszClassName: PCWSTR(cls_name.as_ptr()),
            hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
            ..Default::default()
        };
        // Put prompt text into the window's static label via WM_CREATE -> create label with prompt below.
        if RegisterClassExW(&wc) == 0 {
            let err = windows::Win32::Foundation::GetLastError();
            if err.0 != 1410 {
                return None;
            }
        }
        let data = DlgData { done: false, ok: false, edit: HWND::default(), result: String::new(), initial: initial.to_string(), prompt: prompt.to_string() };

        let owner_rc = window_rect_fallback(owner);
        let w = 370i32;
        let h = 190i32;
        let x = owner_rc.left + (owner_rc.right - owner_rc.left - w) / 2;
        let y = owner_rc.top + (owner_rc.bottom - owner_rc.top - h) / 2;
        let tw = util::wide(title);
        let ex_style = WINDOW_EX_STYLE(WS_EX_TOPMOST.0);
        let style = WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0 | 0x80000000u32 /*WS_POPUP*/);
        let hwnd = match CreateWindowExW(
            ex_style,
            PCWSTR(cls_name.as_ptr()),
            PCWSTR(tw.as_ptr()),
            style,
            x,
            y,
            w,
            h,
            Some(owner),
            None,
            Some(inst),
            Some(&data as *const DlgData as *const c_void),
        ) {
            Ok(h) => h,
            Err(_) => return None,
        };

        if !owner.0.is_null() {
            let _ = EnableWindow(owner, false);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);

        let mut msg = MSG::default();
        while !data.done {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 <= 0 {
                break;
            }
            if msg.message == WM_KEYDOWN {
                if msg.wParam.0 as u16 == VK_RETURN.0 {
                    SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(1)), Some(LPARAM(0)));
                    continue;
                } else if msg.wParam.0 as u16 == VK_ESCAPE.0 {
                    SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(2)), Some(LPARAM(0)));
                    continue;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = EnableWindow(owner, true);
        if data.ok && !data.result.trim().is_empty() {
            Some(data.result)
        } else {
            None
        }
    }
}

fn window_rect_fallback(hwnd: HWND) -> RECT {
    unsafe {
        let mut rc = RECT::default();
        if hwnd.0 as usize != 0 && GetWindowRect(hwnd, &mut rc).is_ok() {
            return rc;
        }
        RECT { left: 200, top: 200, right: 600, bottom: 700 }
    }
}

