fn main() {
    // `tauri_build::build()` is what expands `tauri.conf.json` into the compile-time
    // context `tauri::generate_context!` reads (window config, the asset-protocol scope,
    // the capability set) and, on Windows, embeds the manifest and icon into the binary.
    tauri_build::build();

    // Tauri links the manifest into binaries only. WebView2 examples also import
    // TaskDialogIndirect, which requires the same Common Controls v6 manifest
    // before main can run (otherwise Windows exits with STATUS_ENTRYPOINT_NOT_FOUND).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        let out = std::env::var("OUT_DIR").expect("Cargo provides OUT_DIR to the build script");
        println!("cargo:rustc-link-arg-examples={out}/resource.lib");
    }
}
