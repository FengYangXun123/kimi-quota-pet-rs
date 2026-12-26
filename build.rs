use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/pet.ico");

    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env != "gnu" {
        return;
    }

    let out_dir = std::env::var("OUT_DIR").unwrap();
    let res_path = format!("{}/app_icon.o", out_dir);

    let windres: Option<String> = find_windres();
    let Some(wr) = windres else {
        println!("cargo:warning=windres not found; building without embedded exe icon");
        return;
    };

    let ok_std = Command::new(&wr)
        .args(["-I", "assets", "-i", "assets/app.rc", "-o", &res_path])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    if ok_std {
        println!("cargo:rustc-link-arg={}", res_path);
        return;
    }

    // Fallback for stripped-down rustup self-contained environments that lack a C preprocessor:
    // our app.rc has no #include/#define directives, so a byte-for-byte pass-through preprocessor suffices.
    let noop = PathBuf::from("D:/rust/tools/cpp_nop.py");
    if noop.exists() {
        let ok_fallback = Command::new(&wr)
            .arg(format!("--preprocessor=python {}", noop.display()))
            .args(["-I", "assets", "-i", "assets/app.rc", "-o", &res_path])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok_fallback {
            println!("cargo:rustc-link-arg={}", res_path);
            return;
        }
    }

    println!("cargo:warning=windres failed; building without embedded exe icon");
}

fn find_windres() -> Option<String> {
    if Command::new("windres").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        return Some("windres".to_string());
    }
    let local = "D:/rust/mingw-bin/mingw64/bin/windres.exe";
    if PathBuf::from(local).exists() {
        return Some(local.to_string());
    }
    None
}
