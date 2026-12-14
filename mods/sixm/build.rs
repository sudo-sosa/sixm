use std::{env, fs, path::PathBuf, process::Command};

/// `git` in this package's folder, its trimmed answer if it gave one.
fn git(args: &[&str]) -> Option<String> {
    let dir = env::var_os("CARGO_MANIFEST_DIR")?;
    let out = Command::new("git").args(args).current_dir(dir).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !text.is_empty()).then_some(text)
}

/// The commit this is built from, for the startup line: every private
/// build says the same BUILD. `SIXM_COMMIT` overrides it; a tree with no git
/// says "unknown".
fn commit() -> String {
    println!("cargo:rerun-if-env-changed=SIXM_COMMIT");
    if let Some(given) = env::var("SIXM_COMMIT").ok().filter(|c| !c.trim().is_empty()) {
        return given.trim().to_owned();
    }
    let Some(head) = git(&["rev-parse", "--short=12", "HEAD"]).filter(|c| c.chars().all(|c| c.is_ascii_hexdigit())) else {
        return "unknown".into();
    };
    // Built again when this checkout's HEAD moves: its HEAD file for a
    // checkout, its HEAD log for a commit, reset or rebase. Only files that
    // are there: a missing one would run this script on every build.
    for name in ["HEAD", "logs/HEAD"] {
        if let Some(path) = git(&["rev-parse", "--git-path", name]) {
            let path = PathBuf::from(path);
            let path = if path.is_absolute() { path } else { PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default()).join(path) };
            if path.is_file() { println!("cargo:rerun-if-changed={}", path.display()); }
        }
    }
    head
}

fn main() {
    println!("cargo:rustc-env=SIXM_COMMIT={}", commit());
    if env::var_os("CARGO_CFG_WINDOWS").is_some() {
        println!("cargo:rerun-if-changed=src/rig/direct.c");
        cc::Build::new()
            .file("src/rig/direct.c")
            .compile("sixm_direct");
        println!("cargo:rustc-link-lib=dxguid");
        println!("cargo:rustc-link-lib=ole32");
        println!("cargo:rustc-link-lib=cfgmgr32");
    }
    println!("cargo:rerun-if-env-changed=SIXM_NUI_HOST_EXE");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    println!("cargo:rerun-if-env-changed=SIXM_COMPOSITION_DLL");
    let dll = out.join("sixm-nui-composition.dll");
    if let Some(source) = env::var_os("SIXM_COMPOSITION_DLL").map(PathBuf::from) {
        assert!(
            source.is_absolute(),
            "SIXM_COMPOSITION_DLL must be absolute"
        );
        println!("cargo:rerun-if-changed={}", source.display());
        let bytes = fs::read(source).expect("read the locally built composition DLL");
        assert!(
            bytes.starts_with(b"MZ") && bytes.len() > 4096 && bytes.len() <= 48 * 1024 * 1024,
            "invalid composition DLL"
        );
        fs::write(dll, bytes).expect("embed composition DLL");
    } else {
        fs::write(dll, []).expect("write empty composition marker");
    }
    // The free-roam mod: sixm puts it in place when a player picks a mode.
    println!("cargo:rerun-if-env-changed=SIXM_FREEMODE_DLL");
    let freemode = out.join("larp_freemode.dll");
    if let Some(source) = env::var_os("SIXM_FREEMODE_DLL").map(PathBuf::from) {
        assert!(source.is_absolute(), "SIXM_FREEMODE_DLL must be absolute");
        println!("cargo:rerun-if-changed={}", source.display());
        let bytes = fs::read(source).expect("read the locally built free-roam mod");
        assert!(
            bytes.starts_with(b"MZ") && bytes.len() > 4096 && bytes.len() <= 4 * 1024 * 1024,
            "invalid free-roam mod"
        );
        fs::write(freemode, bytes).expect("embed the free-roam mod");
    } else {
        assert!(
            env::var_os("CARGO_FEATURE_NUI_RELEASE").is_none(),
            "a release requires the compiled free-roam mod; use tools/build_nui.ps1"
        );
        fs::write(freemode, []).expect("write empty free-roam marker");
    }
    let embedded = out.join("sixm-nui-host.exe");
    if let Some(source) = env::var_os("SIXM_NUI_HOST_EXE").map(PathBuf::from) {
        assert!(source.is_absolute(), "SIXM_NUI_HOST_EXE must be absolute");
        println!("cargo:rerun-if-changed={}", source.display());
        let bytes = fs::read(source).expect("read the locally built SixM NUI helper");
        assert!(
            bytes.starts_with(b"MZ") && bytes.len() > 4096 && bytes.len() <= 16 * 1024 * 1024,
            "invalid SixM NUI helper image"
        );
        fs::write(embedded, bytes).expect("embed SixM NUI helper");
    } else {
        assert!(
            env::var_os("CARGO_FEATURE_NUI_RELEASE").is_none(),
            "NUI release requires the compiled helper; use tools/build_nui.ps1"
        );
        fs::write(embedded, []).expect("write empty helper marker");
    }
}
