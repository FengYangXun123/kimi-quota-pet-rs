#![windows_subsystem = "windows"]

mod ball;
mod ball_assets;
mod creds;
mod gp;
mod http;
mod pet;
mod quota;
mod render;
mod selftest;
mod sound;
mod state;
mod util;

use std::ffi::c_void;
use std::path::PathBuf;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::*;

fn attach_console() {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let exe_dir = util::base_dir();

    let has_flag = |name: &str| args.iter().any(|a| a == name);
    let is_diag = has_flag("--diag");
    let is_test = has_flag("--selftest") || has_flag("--shot");
    let out_dir = args
        .iter()
        .find_map(|a| a.strip_prefix("--out-dir=").map(PathBuf::from))
        .unwrap_or_else(|| exe_dir.clone());

    if is_diag || is_test {
        attach_console();
    }
    util::init_log(&exe_dir);

    if let Err(e) = gp::startup() {
        println!("FATAL: {}", e);
        std::process::exit(1);
    }

    if is_diag {
        let r = quota::fetch_reading(&exe_dir);
        match r {
            Ok(rd) => {
                let s = format!(
                    "OK src={} is_plan={} used={} rem={} month_reset={:?} 5h_rem={:?} reset5h={:?}",
                    rd.source, rd.is_plan, rd.used_text(), rd.rem_text(), rd.month_reset_at, rd.p5h_rem_pct, rd.reset5h_at
                );
                println!("{}", s);
                let _ = std::fs::write(exe_dir.join("_diag.txt"), &s);
                std::process::exit(0);
            }
            Err(e) => {
                let s = format!("FAIL no_cred={} why={}", e.no_cred, e.why);
                println!("{}", s);
                let _ = std::fs::write(exe_dir.join("_diag.txt"), &s);
                std::process::exit(2);
            }
        }
    }

    if is_test {
        let (ok, report) = selftest::run_offline_selftest(&exe_dir, &out_dir);
        println!("{}", report);
        let _ = std::fs::write(exe_dir.join("_selftest_report.txt"), &report);
        std::process::exit(if ok { 0 } else { 1 });
    }

    unsafe {
        let cn = util::wide("KimiQuotaPetRsMain");
        let tt = util::wide("Kimi Quota Pet (Rust)");
        if let Ok(existing) = FindWindowW(PCWSTR(cn.as_ptr()), PCWSTR(tt.as_ptr())) {
            if existing.0 as usize != 0 {
                std::process::exit(0);
            }
        }
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let hinst: HINSTANCE = unsafe {
        GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).unwrap_or_default()
    };

    let pet_box = pet::Pet::allocate(exe_dir.clone());
    let raw = Box::into_raw(pet_box);

    let class_name = util::wide("KimiQuotaPetRsMain");
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: WNDCLASS_STYLES(CS_HREDRAW.0 | CS_VREDRAW.0 | CS_DBLCLKS.0),
            lpfnWndProc: Some(pet::wnd_proc),
            hInstance: hinst,
            hCursor: cursor,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }

    let title = util::wide("Kimi Quota Pet (Rust)");
    let ex_style = WINDOW_EX_STYLE(WS_EX_LAYERED.0 | WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0);
    let hwnd: HWND = match unsafe {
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
    } {
        Ok(h) => h,
        Err(e) => {
            unsafe { drop(Box::from_raw(raw)); }
            util::log(&format!("CreateWindowExW failed: {}", e.message()));
            std::process::exit(1);
        }
    };

    let want_companion = unsafe {
        let p = &mut *raw;
        p.hwnd = hwnd;
        p.setup_after_create();
        p.store.settings.companion
    };
    if want_companion {
        let _ = pet::create_companion_window(exe_dir.clone());
    }

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        drop(Box::from_raw(raw));
    }
    std::process::exit(0);
}
