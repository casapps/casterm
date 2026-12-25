use std::{env, fs, path::Path, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=release.txt");
    println!("cargo:rerun-if-changed=site.txt");
    println!("cargo:rerun-if-env-changed=VERSION");
    println!("cargo:rerun-if-env-changed=COMMIT_ID");
    println!("cargo:rerun-if-env-changed=BUILD_EPOCH");

    compile_terminfo();

    let version = env::var("VERSION")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            Path::new("release.txt")
                .exists()
                .then(|| fs::read_to_string("release.txt").ok())
                .flatten()
                .map(|value| value.trim().to_string())
        });
    if let Some(version) = version {
        println!("cargo:rustc-env=APP_VERSION={version}");
    }

    if let Ok(commit_id) = env::var("COMMIT_ID") {
        println!("cargo:rustc-env=APP_COMMIT_ID={commit_id}");
    }
    if let Ok(build_epoch) = env::var("BUILD_EPOCH") {
        println!("cargo:rustc-env=APP_BUILD_EPOCH={build_epoch}");
    }

    if Path::new("site.txt").exists() {
        let site = fs::read_to_string("site.txt").unwrap();
        println!("cargo:rustc-env=APP_OFFICIAL_SITE={}", site.trim());
    }
}

/// Compile the bundled terminfo source with `tic` and embed the
/// resulting compiled entry (via `include_bytes!` in `src/support/terminfo.rs`)
/// so the release binary can advertise itself without any host-side install
/// step. If `tic` is unavailable, an empty placeholder is written instead and
/// the runtime falls back to `TERM=xterm-256color`.
fn compile_terminfo() {
    let src = "assets/terminfo/casterm.terminfo";
    println!("cargo:rerun-if-changed={src}");

    let out_dir = env::var("OUT_DIR").expect("OUT_DIR set by cargo");
    let compiled_dir = Path::new(&out_dir).join("terminfo_build");
    let dest = Path::new(&out_dir).join("casterm.terminfo.bin");

    let compiled = Command::new("tic")
        .args(["-x", "-o"])
        .arg(&compiled_dir)
        .arg(src)
        .status()
        .ok()
        .filter(|status| status.success())
        .and_then(|_| fs::read(compiled_dir.join("c").join("casterm")).ok());

    match compiled {
        Some(bytes) => {
            fs::write(&dest, bytes).expect("write compiled terminfo entry to OUT_DIR");
        }
        None => {
            println!(
                "cargo:warning=tic not available or compilation failed; casterm terminfo entry \
                 will not be embedded, runtime falls back to TERM=xterm-256color"
            );
            fs::write(&dest, []).expect("write empty terminfo placeholder to OUT_DIR");
        }
    }
}
