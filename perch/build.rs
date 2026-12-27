use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-env-changed=PERCH_CLOSE_PROBE");
    if env::var_os("CARGO_FEATURE_FIELD_QA").is_some() {
        let dest = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("field-probe.bin");
        if let Some(src) = env::var_os("PERCH_CLOSE_PROBE") {
            println!("cargo:rerun-if-changed={}", PathBuf::from(&src).display());
            std::fs::copy(src, dest).expect("read diagnostic companion");
        } else { std::fs::write(dest, []).unwrap(); }
    }
    for path in [
        "app.rc",
        "brand.ico",
        "art/night.ico",
        "art/neon.ico",
        "art/cloud.ico",
        "art/dawn.ico",
        "art/day.ico",
        "art/breeze.ico",
        "art/sunset.ico",
        "art/dusk.ico",
        "app.manifest",
        "WebView2Loader.dll",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    println!("cargo:rerun-if-env-changed=WINDRES");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let obj = out.join(if msvc { "perch.res" } else { "perch-resource.o" });
    let result = if msvc {
        Command::new("rc.exe")
            .arg("/nologo")
            .arg(format!("/fo{}", obj.display()))
            .arg("app.rc")
            .status()
    } else {
        let fallback = if cfg!(windows) {
            "windres"
        } else {
            "x86_64-w64-mingw32-windres"
        };
        Command::new(env::var("WINDRES").unwrap_or_else(|_| fallback.to_owned()))
            .args(["--codepage", "65001", "-i", "app.rc", "-O", "coff", "-o"])
            .arg(&obj)
            .status()
    };
    assert!(
        result
            .expect("Windows resource compiler is required")
            .success(),
        "app.rc failed"
    );
    println!("cargo:rustc-link-arg={}", obj.display());
}
