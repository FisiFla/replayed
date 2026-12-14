//! Opt-in Windows WebView2 smoke check. Build the production desktop UI first
//! (`npm run build`), then from src-tauri run
//! `cargo build --locked --example review_smoke --features tauri/custom-protocol`.
//! Place the verified Windows ffmpeg/ffprobe pair in `binaries/` next to the example
//! and run `review_smoke.exe --review-only` in the logged-on user's session.
//!
//! This is a separate executable. Neither the installed shell nor the frontend has a
//! test mode. No plugins, tray, hotkey, recorder, microphone, or live game services.

use anyhow::{ensure, Result};
use replayed_desktop::{background, commands, health};
use replayed_media::{binaries::run_with_timeout, sidecar_command, FfmpegBinaries};
use replayed_recorder::RecorderStatus;
use replayed_store::{NewClip, Store};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder};

// Produce the same DTOs as the real command layer, but close the private database and
// finish all writes before starting the renderer. IPC has no write or path arguments.
struct Library {
    clips: Vec<commands::ClipDto>,
    sessions: Vec<commands::SessionDto>,
    stats: commands::StorageStats,
    thumb: commands::ThumbnailRef,
    settings: commands::SettingsDto,
}

fn library(root: &Path) -> Result<Library> {
    let paths = commands::AppPaths::resolve(root, "");
    std::fs::create_dir(&paths.clips_dir)?;
    let bins = FfmpegBinaries::bundled()?;
    let path = paths.clips_dir.join("review-smoke.mp4");
    let mut ffmpeg = sidecar_command(&bins.ffmpeg);
    ffmpeg
        .args([
            "-nostdin",
            "-v",
            "error",
            "-n",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=320x180:r=30:d=2",
            "-an",
            "-c:v",
            "libopenh264",
            "-b:v",
            "512k",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(&path);
    let output = run_with_timeout(ffmpeg, Duration::from_secs(10))?;
    ensure!(
        output.status.success(),
        "generating the review clip failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let store = Store::open(&paths.db_path)?;
    store.migrate()?;
    let id = store.insert_clip(&NewClip {
        size_bytes: path.metadata()?.len(),
        path,
        started_at_ms: 0,
        duration_ms: 2000,
        codec: "h264".into(),
    })?;
    store.set_clip_title(id, "WebView2 test clip")?;
    let deps = commands::Deps {
        store: &store,
        bins: Some(&bins),
        paths: &paths,
        storage: &commands::StorageConfigView {
            max_total_bytes: 100_000_000,
            max_age_days: 30,
        },
        warnings: &[],
    };
    let clips = commands::list_clips(&deps)?;
    let stats = commands::storage_stats(&deps)?;
    ensure!(clips.len() == 1 && stats.clip_count == 1, "missing fixture");
    Ok(Library {
        clips,
        stats,
        sessions: commands::list_sessions(&deps)?,
        thumb: commands::thumbnail(&deps, id, 1000)?,
        settings: commands::read_settings(root, &root.join("config.toml"))?,
    })
}

#[tauri::command]
fn list_clips(state: State<'_, Library>) -> Vec<commands::ClipDto> {
    state.clips.clone()
}

#[tauri::command]
fn storage_stats(state: State<'_, Library>) -> commands::StorageStats {
    state.stats.clone()
}

#[tauri::command]
fn list_sessions(state: State<'_, Library>) -> Vec<commands::SessionDto> {
    state.sessions.clone()
}

#[tauri::command(rename_all = "snake_case")]
fn thumbnail(
    state: State<'_, Library>,
    id: i64,
    at_ms: u64,
) -> Result<commands::ThumbnailRef, String> {
    if id != state.thumb.clip_id || at_ms != state.thumb.at_ms {
        return Err("unexpected thumbnail request".into());
    }
    Ok(state.thumb.clone())
}

#[tauri::command]
fn get_settings(state: State<'_, Library>) -> commands::SettingsDto {
    state.settings.clone()
}

#[tauri::command]
fn app_status(state: State<'_, Library>) -> background::AppStatus {
    background::AppStatus {
        hotkey: background::HotkeyStatus::not_installed("", "Review only"),
        config_path: state.settings.config_path.clone(),
        config_exists: false,
        close_hint: String::new(),
    }
}

#[tauri::command]
fn recording_status() -> commands::RecordingStatusDto {
    RecorderStatus::stopped().into()
}

#[tauri::command]
fn health() -> health::HealthDto {
    health::HealthDto {
        recorder_state: health::recorder_state(&RecorderStatus::stopped()),
        recorder_error: None,
        encoder: None,
        ffmpeg_available: true,
        disk: None,
        event_sources: vec![],
        recent_errors: vec![],
        log_path: String::new(),
    }
}

#[tauri::command]
fn gsi_targets() -> Vec<health::GsiTarget> {
    vec![]
}

#[tauri::command]
fn list_audio_devices() -> replayed_capture::audio_devices::AudioDevices {
    Default::default()
}

#[tauri::command]
fn log_from_frontend(app: AppHandle, level: String, message: String) {
    if level == "error" {
        eprintln!("Frontend error: {message}");
        app.exit(1);
    }
}

#[tauri::command]
fn review_result(app: AppHandle, ok: State<'_, Arc<AtomicBool>>, passed: bool, detail: String) {
    println!("WebView2: {detail}");
    ok.store(passed, Ordering::SeqCst);
    app.exit(i32::from(!passed));
}

// Observe the mounted UI without dispatching events or changing the Svelte DOM.
// A detached muted player seeks through the same asset protocol as ClipDetail.
// Check a decoded pixel as well as dimensions. Metadata alone cannot satisfy it.
const PROBE: &str = r#"
(() => {
  let done = false;
  function finish(passed, detail) {
    if (done) return;
    done = true;
    void window.__TAURI_INTERNALS__.invoke('review_result', { passed, detail });
  }
  document.addEventListener('securitypolicyviolation', e => finish(false, 'CSP blocked ' + e.violatedDirective));
  window.addEventListener('load', async () => {
    let stage = 'clip grid';
    setTimeout(() => finish(false, 'timeout at ' + stage), 15000);
    try {
      const ipc = window.__TAURI_INTERNALS__;
      const clips = await ipc.invoke('list_clips');
      if (clips.length !== 1 || clips[0].title !== 'WebView2 test clip') throw Error('fixture missing from IPC');
      let card;
      while (!done && !card) {
        card = [...document.querySelectorAll('#app button.row')].find(
          row => row.querySelector('.name')?.textContent.trim() === clips[0].title
        );
        if (!card) await new Promise(resolve => setTimeout(resolve, 50));
      }
      if (done) return;
      stage = 'thumbnail';
      while (!done && !card.querySelector('img.thumb')?.naturalWidth) {
        await new Promise(resolve => setTimeout(resolve, 50));
      }
      if (done) return;
      stage = 'H.264 decode';
      const video = document.createElement('video');
      video.crossOrigin = 'anonymous';
      video.muted = true;
      video.preload = 'auto';
      await new Promise((resolve, reject) => {
        video.onerror = () => reject(Error('media error ' + video.error?.code));
        video.onloadedmetadata = () => { video.currentTime = 0.75; };
        video.onseeked = resolve;
        video.src = ipc.convertFileSrc(clips[0].path, 'asset');
      });
      if (video.readyState < 2 || video.videoWidth !== 320 || video.videoHeight !== 180 ||
          Math.abs(video.currentTime - 0.75) > 0.05) throw Error('unexpected seek or geometry');
      const ctx = document.createElement('canvas').getContext('2d');
      ctx.drawImage(video, 0, 0, 1, 1);
      const [r, g, b] = ctx.getImageData(0, 0, 1, 1).data;
      if (r < 200 || g > 40 || b > 40) throw Error('unexpected video pixel ' + [r, g, b]);
      finish(true, 'production UI, clip, thumbnail, 320x180 H.264 seek and red frame passed');
    } catch (error) {
      finish(false, stage + ' failed: ' + String(error));
    }
  }, { once: true });
})();
"#;

// The browser process releases its profile a little after the last window exits.
// TempDir's implicit drop ignores locked files. Retry only this fresh directory and
// surface a failure rather than leaving a successful report with an orphaned profile.
fn close_profile(scratch: tempfile::TempDir) -> Result<()> {
    let path = scratch.path().to_owned();
    let mut result = scratch.close();
    for _ in 0..60 {
        match result {
            Ok(()) => return Ok(()),
            Err(ref err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => {
                std::thread::sleep(Duration::from_millis(100));
                result = std::fs::remove_dir_all(&path);
            }
        }
    }
    result?;
    Ok(())
}

fn main() -> Result<()> {
    let worker = std::env::args_os()
        .skip(1)
        .eq(["--review-only", "--worker"]);
    ensure!(
        worker || std::env::args_os().skip(1).eq(["--review-only"]),
        "pass --review-only to run the Windows WebView2 check"
    );
    ensure!(cfg!(windows), "this check requires Windows WebView2");
    ensure!(
        !tauri::is_dev(),
        "build with --features tauri/custom-protocol"
    );
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        ensure!(
            !name.starts_with("WEBVIEW2_") && name != "FFREPORT",
            "unexpected input override {name}"
        );
    }
    let scratch = tempfile::Builder::new()
        .prefix("replayed-review-")
        .tempdir()?;
    // WebView2 may retain handles until the process hosting it has exited.
    // Only the parent owns cleanup of the outer directory. No path supplied by
    // a caller or returned by a child is ever passed to remove_dir_all.
    if !worker {
        let status = std::process::Command::new(std::env::current_exe()?)
            .args(["--review-only", "--worker"])
            .env("TEMP", scratch.path())
            .env("TMP", scratch.path())
            .status()?;
        close_profile(scratch)?;
        ensure!(status.success(), "WebView2 worker failed ({status})");
        println!("Private WebView2 directory removed.");
        return Ok(());
    }
    println!("Private smoke directory: {}", scratch.path().display());
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(45));
        eprintln!("WebView2 smoke deadline expired");
        std::process::exit(124);
    });

    let library = library(scratch.path())?;
    let profile = scratch.path().join("webview");
    let mut context = replayed_desktop::desktop_context();
    let config = context.config_mut();
    config.identifier = "io.github.fisifla.replayed.review-smoke".into();
    config.build.dev_url = None;
    config.app.windows.clear();
    config.app.security.asset_protocol.scope = Default::default();
    let passed = Arc::new(AtomicBool::new(false));
    let app = tauri::Builder::default()
        .manage(passed.clone())
        .manage(library)
        .invoke_handler(tauri::generate_handler![
            list_clips, list_sessions, storage_stats, thumbnail, get_settings, app_status,
            recording_status, health, gsi_targets, list_audio_devices, log_from_frontend,
            review_result
        ])
        .setup(move |app| {
            let library = app.state::<Library>();
            let scope = app.asset_protocol_scope();
            scope.allow_file(&library.clips[0].path)?;
            scope.allow_file(&library.thumb.path)?;
            WebviewWindowBuilder::new(app, "review-smoke", WebviewUrl::App("index.html".into()))
                .title("replayed review check")
                .inner_size(1080., 700.)
                .focused(false)
                .focusable(false)
                .data_directory(profile)
                .additional_browser_args(r#"--disable-background-networking --disable-component-update --disable-sync --no-first-run --host-resolver-rules="MAP * ~NOTFOUND""#)
                .on_navigation(|url| matches!(url.as_str(), "http://tauri.localhost/" | "http://tauri.localhost/index.html"))
                .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
                .on_download(|_, _| false)
                .initialization_script(PROBE)
                .build()?
                .set_enabled(false)?;
            Ok(())
        })
        .build(context)?;
    let code = app.run_return(|_, _| {});
    drop(scratch);
    ensure!(
        code == 0 && passed.load(Ordering::SeqCst),
        "WebView2 check did not pass (exit {code})"
    );
    Ok(())
}
