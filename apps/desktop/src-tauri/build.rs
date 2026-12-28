fn main() {
    let _ = std::fs::create_dir_all("../dist");

    // The Common-Controls v6 manifest must reach every linked
    // binary, not just the app: the desktop lib test binary imports
    // comctl32 v6 entrypoints via Tauri (common-controls-v6/dialog),
    // so without a manifest Windows binds comctl32 v5 and the test
    // binary fails to load with STATUS_ENTRYPOINT_NOT_FOUND
    // (0xc0000139) before any test runs.
    //
    // tauri-build embeds its default manifest into the app binary's
    // resource file only, which test binaries do not get.
    // `cargo:rustc-link-arg-tests` cannot fix that: it is only valid
    // for integration-test targets (this package has none, so Cargo
    // rejects the instruction) and it never reaches the lib unit
    // test binary. So on MSVC (the CI/release Windows toolchain) we
    // turn tauri-build's resource manifest off and embed the same
    // manifest through the linker instead: plain
    // `cargo:rustc-link-arg` applies to the app binary, the lib test
    // binary and the cdylib alike, with no duplicate manifest
    // resource. Other toolchains keep tauri-build's default.
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os == "windows" && target_env == "msvc" {
        let attributes = tauri_build::Attributes::new()
            .windows_attributes(tauri_build::WindowsAttributes::new_without_app_manifest());
        if let Err(error) = tauri_build::try_build(attributes) {
            panic!("failed to run tauri-build: {error:#}");
        }
        let manifest =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("windows-app-manifest.xml");
        println!("cargo:rerun-if-changed={}", manifest.display());
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
    } else {
        tauri_build::build();
    }
}
