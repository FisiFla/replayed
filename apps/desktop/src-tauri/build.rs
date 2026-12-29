fn main() {
    // `tauri_build::build()` is what expands `tauri.conf.json` into the compile-time
    // context `tauri::generate_context!` reads (window config, the asset-protocol scope,
    // the capability set) and, on Windows, links the manifest, icon and version resource
    // into every target, the examples and test binaries included (since tauri-build 2.8).
    // WebView2 programs need that manifest: they import TaskDialogIndirect from Common
    // Controls v6, and without it Windows exits with STATUS_ENTRYPOINT_NOT_FOUND before main.
    // Do not link `resource.lib` again here: a second copy fails the link with CVT1100.
    tauri_build::build();
}
