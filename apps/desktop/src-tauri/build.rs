fn main() {
    let _ = std::fs::create_dir_all("../dist");
    tauri_build::build();

    // tauri-build embeds the Common-Controls v6 app manifest into
    // the app binary only (embed-resource `compile()`), not into
    // test binaries. The desktop lib test binary still imports
    // comctl32 v6 entrypoints via Tauri (common-controls-v6/dialog),
    // so without a manifest Windows binds comctl32 v5 and the test
    // binary fails to load: STATUS_ENTRYPOINT_NOT_FOUND
    // (0xc0000139) before any test runs. Embed the same manifest
    // into test targets on MSVC (the CI Windows toolchain); the
    // app binary is unaffected (`rustc-link-arg-tests` only).
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os == "windows" && target_env == "msvc" {
        let manifest =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("windows-app-manifest.xml");
        println!("cargo:rerun-if-changed={}", manifest.display());
        println!("cargo:rustc-link-arg-tests=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-tests=/MANIFESTINPUT:{}",
            manifest.display()
        );
    }
}
