//! Status, dashboard and camera overlays are ordinary top-level windows owned by replayed.
//! No game window handles, process hooks or focus changes. No camera on startup.
use crate::{AppState, CommandError, ErrorCode, MAIN_WINDOW};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Condvar, Mutex};
use tauri::{AppHandle, Manager, Monitor, PhysicalPosition, WebviewUrl, WebviewWindowBuilder};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Status,
    DashboardPortrait,
    DashboardLandscape,
    Camera,
    CameraStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraSize {
    #[default]
    Standard,
    Compact,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Status => "status-overlay",
            Self::DashboardPortrait => "dashboard-portrait-overlay",
            Self::DashboardLandscape => "dashboard-landscape-overlay",
            Self::Camera => "camera-overlay",
            Self::CameraStatus => "camera-status-overlay",
        }
    }

    fn dashboard(self) -> bool {
        matches!(self, Self::DashboardPortrait | Self::DashboardLandscape)
    }

    fn camera(self) -> bool {
        matches!(self, Self::Camera | Self::CameraStatus)
    }

    fn size(self, camera_size: CameraSize) -> Result<(f64, f64), CommandError> {
        if !self.camera() && camera_size != CameraSize::Standard {
            return Err(invalid("Camera size only applies to webcam overlays."));
        }
        Ok(match self {
            Self::Status => (300., 56.),
            Self::DashboardPortrait => (288., 392.),
            Self::DashboardLandscape => (516., 240.),
            Self::Camera | Self::CameraStatus => {
                let (width, height) = match camera_size {
                    CameraSize::Standard => (320., 180.),
                    CameraSize::Compact => (256., 144.),
                };
                let strip = if self == Self::CameraStatus { 56. } else { 0. };
                (width, height + strip)
            }
        })
    }
}

/// Core/plugin permissions still belong exclusively to main. Tauri application
/// commands are a separate boundary, so deny them explicitly for other windows.
pub fn restricted(
    dispatch: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool,
) -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool {
    move |invoke| {
        if !permits(
            invoke.message.webview_ref().label(),
            invoke.message.command(),
        ) {
            invoke
                .resolver
                .reject("This window cannot use that command.");
            return true;
        }
        dispatch(invoke)
    }
}

fn permits(label: &str, command: &str) -> bool {
    match label {
        MAIN_WINDOW => !matches!(
            command,
            "camera_overlay_ready" | "camera_overlay_lost" | "dashboard_info" | "dashboard_action"
        ),
        "status-overlay" => command == "recording_status",
        "dashboard-portrait-overlay" | "dashboard-landscape-overlay" => {
            matches!(
                command,
                "recording_status" | "dashboard_info" | "dashboard_action"
            )
        }
        "camera-overlay" | "camera-status-overlay" => {
            matches!(
                command,
                "recording_status" | "camera_overlay_ready" | "camera_overlay_lost"
            )
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    mode: Mode,
    corner: Corner,
    display: usize,
    #[serde(default)]
    camera_size: CameraSize,
    #[serde(default)]
    controls: bool,
}

impl Placement {
    fn size(self) -> Result<(f64, f64), CommandError> {
        let (width, height) = self.mode.size(self.camera_size)?;
        if self.controls && !self.mode.dashboard() {
            return Err(invalid("Replay controls require a dashboard."));
        }
        Ok((width, if self.controls { height + 48. } else { height }))
    }
}

#[derive(Serialize)]
pub struct Options {
    displays: Vec<String>,
    active: Option<Placement>,
}

fn invalid(message: impl Into<String>) -> CommandError {
    CommandError::new(ErrorCode::InvalidInput, message)
}

fn window_error(err: tauri::Error) -> CommandError {
    CommandError::new(
        ErrorCode::Io,
        format!("Could not update the overlay. {err}"),
    )
}

fn displays(app: &AppHandle) -> Result<Vec<Monitor>, CommandError> {
    let primary = app.primary_monitor().map_err(window_error)?;
    let mut monitors = app.available_monitors().map_err(window_error)?;
    if let Some(first) = primary {
        monitors.sort_by_key(|m| m.position() != first.position());
    }
    Ok(monitors)
}

fn origin(
    corner: Corner,
    start: PhysicalPosition<i32>,
    space: tauri::PhysicalSize<u32>,
    size: (f64, f64),
    scale: f64,
) -> Result<PhysicalPosition<i32>, CommandError> {
    let margin = (12. * scale).round() as i64;
    let x = i64::from(space.width) - (size.0 * scale).round() as i64 - margin;
    let y = i64::from(space.height) - (size.1 * scale).round() as i64 - margin;
    if x < margin || y < margin {
        return Err(invalid("Choose a larger display for the overlay."));
    }
    let left = matches!(corner, Corner::TopLeft | Corner::BottomLeft);
    let top = matches!(corner, Corner::TopLeft | Corner::TopRight);
    Ok(PhysicalPosition::new(
        start.x.saturating_add(if left { margin } else { x } as i32),
        start.y.saturating_add(if top { margin } else { y } as i32),
    ))
}

#[derive(Clone, Copy)]
struct Open {
    placement: Placement,
    // A camera grant is for a single recording, never the watcher's next match.
    run_id: Option<u64>,
    camera_lost: bool,
}

#[derive(Default)]
pub struct Control(Mutex<Option<Open>>);

/// `destroy()` queues a request. Only the native Destroyed event proves the
/// previous camera is gone, even after the overlay controls forget its label.
#[derive(Default)]
pub(crate) struct CameraGate {
    pending: Mutex<bool>,
    closed: Condvar,
}

impl CameraGate {
    pub(crate) fn reserve(&self, same_run: impl FnOnce() -> bool) -> Result<(), CommandError> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| invalid("Restart Replayed to reset the camera."))?;
        // Check the grant under the same lock as the recorder's check. If a
        // new capture got here first, the old run id has already been retired.
        if *pending || !same_run() {
            return Err(invalid(
                "The camera is closing or the recording changed. Open the camera again.",
            ));
        }
        *pending = true;
        Ok(())
    }

    fn release(&self) {
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = false;
        self.closed.notify_all();
    }

    pub(crate) fn before_capture(&self) -> anyhow::Result<()> {
        // Let the native guard request closure without holding the overlay
        // lock. If the UI thread is stuck, refuse this start instead of waiting forever.
        let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let (pending, _) = self
            .closed
            .wait_timeout_while(pending, crate::TRAY_POLL * 3, |p| *p)
            .unwrap_or_else(|e| e.into_inner());
        anyhow::ensure!(
            !*pending && !self.pending.is_poisoned(),
            "Close the previous camera overlay before recording again."
        );
        Ok(())
    }
}

#[derive(Serialize)]
pub struct DashboardInfo {
    run_id: Option<u64>,
    controls: bool,
    clip_bytes: Option<u64>,
    clip_limit_bytes: u64,
    sources: usize,
    failed_sources: usize,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DashboardAction {
    Clip,
    Bookmark,
}

/// Buttons exist only on an explicitly interactive dashboard. Even there the
/// window receives no clip paths, event payloads, settings or arbitrary commands.
fn dashboard_access(open: Option<Open>, label: &str) -> Result<bool, CommandError> {
    open.filter(|o| o.placement.mode.dashboard() && o.placement.mode.label() == label)
        .map(|o| o.placement.controls)
        .ok_or_else(|| invalid("The dashboard is no longer open."))
}

impl Control {
    fn controls(&self, label: &str) -> Result<bool, CommandError> {
        dashboard_access(*self.0.lock().unwrap_or_else(|e| e.into_inner()), label)
    }

    pub fn dashboard_info(
        &self,
        state: &AppState,
        label: &str,
    ) -> Result<DashboardInfo, CommandError> {
        use replayed_recorder::event_driver::SourceState;
        let controls = self.controls(label)?;
        let reports = state.recorder().event_reports();
        let sources = reports
            .iter()
            .filter(|s| s.state == SourceState::Running)
            .count();
        let failed_sources = reports
            .iter()
            .filter(|s| s.state == SourceState::Failed)
            .count();
        let run_id = state.recorder().active_run_id();
        state.with_deps(|deps| {
            Ok(DashboardInfo {
                run_id,
                controls,
                clip_bytes: deps.store.total_bytes().ok(),
                clip_limit_bytes: deps.storage.max_total_bytes,
                sources,
                failed_sources,
            })
        })
    }

    pub fn dashboard_action(
        &self,
        state: &AppState,
        label: &str,
        run_id: u64,
        action: DashboardAction,
    ) -> Result<(), CommandError> {
        // Only one dashboard can be open. Do not queue more work during post-roll.
        static REQUEST: Mutex<()> = Mutex::new(());
        let _request = REQUEST
            .try_lock()
            .map_err(|_| invalid("A dashboard action is in progress."))?;
        if !self.controls(label)? {
            return Err(invalid("Dashboard controls are off."));
        }
        let result = match action {
            DashboardAction::Clip => state.recorder().dashboard_clip(run_id),
            DashboardAction::Bookmark => state.recorder().dashboard_bookmark(run_id),
        };
        result.map_err(|_| {
            CommandError::new(
                ErrorCode::Recording,
                "Could not save. Check the current recording.",
            )
        })
    }

    pub fn options(&self, app: &AppHandle) -> Result<Options, CommandError> {
        let active = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .filter(|open| {
                app.get_webview_window(open.placement.mode.label())
                    .is_some()
            })
            .map(|open| open.placement);
        let displays = displays(app)?
            .iter()
            .enumerate()
            .map(|(index, monitor)| {
                let size = monitor.size();
                format!(
                    "Display {} · {}×{}{}",
                    index + 1,
                    size.width,
                    size.height,
                    if index == 0 { " (primary)" } else { "" }
                )
            })
            .collect();
        Ok(Options { displays, active })
    }

    pub fn change(&self, app: &AppHandle, spec: Option<Placement>) -> Result<(), CommandError> {
        let mut current = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(window) =
            current.and_then(|open| app.get_webview_window(open.placement.mode.label()))
        {
            if spec.is_some() {
                return Err(invalid("Hide the current overlay before opening another."));
            }
            window.destroy().map_err(window_error)?;
        }
        *current = None;
        let Some(placement) = spec else { return Ok(()) };
        let mode = placement.mode;
        let size = placement.size()?;
        let run_id = if mode.camera() {
            Some(
                app.state::<AppState>()
                    .recorder()
                    .active_run_id()
                    .ok_or_else(|| invalid("Start recording before opening the camera."))?,
            )
        } else {
            None
        };
        let monitors = displays(app)?;
        let monitor = monitors
            .get(placement.display)
            .ok_or_else(|| invalid("This display has disconnected. Choose another display."))?;
        let area = monitor.work_area();
        let position = origin(
            placement.corner,
            area.position,
            area.size,
            size,
            monitor.scale_factor(),
        )?;
        let camera = if let Some(run) = run_id {
            let state = app.state::<AppState>();
            let host = state.recorder();
            host.camera.reserve(|| host.active_run_id() == Some(run))?;
            Some(Arc::clone(&host.camera))
        } else {
            None
        };
        let window =
            WebviewWindowBuilder::new(app, mode.label(), WebviewUrl::App("index.html".into()))
                .title("replayed overlay")
                .visible(false)
                .focused(false)
                .focusable(run_id.is_some() || placement.controls)
                .resizable(false)
                .maximizable(false)
                .minimizable(false)
                .decorations(false)
                .disable_drag_drop_handler()
                .shadow(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .inner_size(size.0, size.1)
                .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
                .on_navigation(|url| {
                    matches!(
                        url.as_str(),
                        "http://tauri.localhost/"
                            | "http://tauri.localhost/index.html"
                            | "tauri://localhost/"
                            | "tauri://localhost/index.html"
                    ) || (cfg!(debug_assertions)
                        && matches!(
                            url.as_str(),
                            "http://localhost:5173/" | "http://localhost:5173/index.html"
                        ))
                })
                .build()
                .map_err(|err| {
                    if let Some(gate) = &camera {
                        gate.release();
                    }
                    window_error(err)
                })?;
        if let Some(gate) = camera {
            window.on_window_event(move |event| {
                if matches!(event, tauri::WindowEvent::Destroyed) {
                    gate.release();
                }
            });
        }
        let setup = || -> tauri::Result<()> {
            window.set_position(position)?;
            // Re-apply the logical size after a move to a monitor with another scale.
            window.set_size(tauri::LogicalSize::new(size.0, size.1))?;
            if run_id.is_none() && !placement.controls {
                window.set_ignore_cursor_events(true)?;
            }
            window.show()
        };
        if let Err(e) = setup() {
            let _ = window.destroy();
            return Err(window_error(e));
        }
        *current = Some(Open {
            placement,
            run_id,
            camera_lost: false,
        });
        Ok(())
    }

    pub fn ready(&self, window: &tauri::WebviewWindow) -> Result<(), CommandError> {
        let active = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(open) = *active else {
            return Err(invalid("The camera overlay was closed."));
        };
        if open.placement.mode.label() != window.label()
            || open.run_id.is_none()
            || open.camera_lost
            || window.state::<AppState>().recorder().active_run_id() != open.run_id
        {
            return Err(invalid("The recording changed. Open the camera again."));
        }
        window.set_focusable(false).map_err(window_error)?;
        window.set_ignore_cursor_events(true).map_err(window_error)
    }

    /// Once the consent UI has gone, an unplugged camera or a lost status
    /// connection must not leave a click-through window over the game.
    pub fn lost(&self, window: &tauri::WebviewWindow) -> Result<(), CommandError> {
        let mut active = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(open) = active.as_mut() else {
            return Ok(());
        };
        if !open.placement.mode.camera() || open.placement.mode.label() != window.label() {
            return Err(invalid("This window does not own the active camera."));
        }
        open.camera_lost = true;
        // The native guard retries a failed destroy even if the run is unchanged.
        window.destroy().map_err(window_error)?;
        *active = None;
        Ok(())
    }

    /// The native refresh loop keeps running when the main window is hidden.
    pub fn check_camera(&self, app: &AppHandle, run: Option<u64>) {
        let mut guard = match self.0.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(err)) => err.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        let Some(open) = *guard else { return };
        if open.run_id.is_none() || (open.run_id == run && !open.camera_lost) {
            return;
        }
        if let Some(window) = app.get_webview_window(open.placement.mode.label()) {
            if let Err(err) = window.destroy() {
                tracing::warn!("Could not close the camera overlay, will retry: {err}");
                return;
            }
        }
        *guard = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delayed_native_destroy_holds_the_grant_until_the_window_is_gone() {
        let camera = CameraGate::default();
        // The overlay request raced a transition before native construction.
        assert!(camera.reserve(|| false).is_err());
        camera.before_capture().unwrap();
        camera.reserve(|| true).unwrap();
        // A hide or lost-camera command queued destruction and cleared Control.
        // The old window is still on the display and a second grant is refused.
        assert!(camera.reserve(|| true).is_err());
        std::thread::scope(|scope| {
            let (done, result) = std::sync::mpsc::channel();
            let guard = &camera;
            scope.spawn(move || done.send(guard.before_capture()).unwrap());
            assert!(matches!(
                result.recv_timeout(std::time::Duration::from_millis(40)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ));
            camera.release();
            result.recv_timeout(crate::TRAY_POLL * 4).unwrap().unwrap();
        });
        camera.reserve(|| true).unwrap();
    }

    #[test]
    fn overlays_cannot_control_recording_settings_files_or_updates() {
        for mode in [
            Mode::Status,
            Mode::DashboardPortrait,
            Mode::DashboardLandscape,
            Mode::Camera,
            Mode::CameraStatus,
        ] {
            for name in [
                "set_overlay",
                "start_recording",
                "screenshot_now",
                "install_update",
                "update_settings",
                "list_clips",
                "session_frame",
                "overlay_options",
                "list_audio_devices",
            ] {
                assert!(!permits(mode.label(), name));
                assert!(permits(MAIN_WINDOW, name));
            }
            assert!(permits(mode.label(), "recording_status"));
            for command in ["dashboard_info", "dashboard_action"] {
                assert_eq!(permits(mode.label(), command), mode.dashboard());
                assert!(!permits(MAIN_WINDOW, command));
            }
            for command in ["camera_overlay_ready", "camera_overlay_lost"] {
                assert_eq!(permits(mode.label(), command), mode.camera());
                assert!(!permits(MAIN_WINDOW, command));
            }
        }
        assert!(!permits("unknown", "recording_status"));
    }

    #[test]
    fn dashboard_controls_require_the_current_window_and_an_explicit_choice() {
        let mut placement: Placement = serde_json::from_str(
            r#"{"mode":"dashboard_portrait","corner":"top_left","display":0}"#,
        )
        .unwrap();
        let label = placement.mode.label();
        let open = |placement| {
            Some(Open {
                placement,
                run_id: None,
                camera_lost: false,
            })
        };
        assert!(!dashboard_access(open(placement), label).unwrap());
        assert!(dashboard_access(None, label).is_err());
        let base = placement.size().unwrap();
        placement.controls = true;
        assert!(dashboard_access(open(placement), label).unwrap());
        assert!(dashboard_access(open(placement), Mode::DashboardLandscape.label()).is_err());
        assert!(placement.size().unwrap().1 > base.1);
        for mode in [Mode::Camera, Mode::CameraStatus, Mode::Status] {
            placement.mode = mode;
            assert!(placement.size().is_err());
            assert!(dashboard_access(open(placement), mode.label()).is_err());
        }
    }

    #[test]
    fn fixed_sizes_keep_the_camera_at_sixteen_by_nine_and_allow_status_without_camera() {
        for mode in [Mode::Camera, Mode::CameraStatus] {
            let extra = if mode == Mode::CameraStatus { 56. } else { 0. };
            for (size, width) in [(CameraSize::Compact, 256.), (CameraSize::Standard, 320.)] {
                assert_eq!(mode.size(size).unwrap(), (width, width * 9. / 16. + extra));
            }
        }
        for mode in [
            Mode::Status,
            Mode::DashboardPortrait,
            Mode::DashboardLandscape,
        ] {
            assert!(!mode.camera());
            assert!(mode.size(CameraSize::Compact).is_err());
            let size = mode.size(CameraSize::Standard).unwrap();
            assert_eq!(size.0 < size.1, mode == Mode::DashboardPortrait);
            assert!(origin(
                Corner::BottomRight,
                PhysicalPosition::new(-1024, 0),
                tauri::PhysicalSize::new(1024, 720),
                size,
                1.5
            )
            .is_ok());
        }
    }

    #[test]
    fn placement_carries_no_camera_identifier_or_arbitrary_window_dimensions() {
        let mut v =
            serde_json::json!({"mode":"dashboard_portrait", "corner":"top_left", "display":1});
        let parsed: Placement = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(parsed.mode, Mode::DashboardPortrait);
        assert_eq!(parsed.camera_size, CameraSize::Standard);
        v["mode"] = "camera_status".into();
        v["camera_size"] = "compact".into();
        let camera: Placement = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(camera.camera_size, CameraSize::Compact);
        for key in ["deviceId", "device_id", "width", "height"] {
            let mut bad = v.clone();
            bad[key] = "unexpected".into();
            assert!(serde_json::from_value::<Placement>(bad).is_err());
        }
        v["camera_size"] = "large".into();
        assert!(serde_json::from_value::<Placement>(v).is_err());
    }
    #[test]
    fn placement_is_inside_work_area_even_left_of_primary_at_different_scale() {
        let pos = |corner| {
            origin(
                corner,
                PhysicalPosition::new(-1920, 40),
                tauri::PhysicalSize::new(1920, 1040),
                (320., 180.),
                1.5,
            )
            .unwrap()
        };
        assert_eq!(pos(Corner::TopLeft), PhysicalPosition::new(-1902, 58));
        assert_eq!(pos(Corner::BottomRight), PhysicalPosition::new(-498, 792));
        assert!(origin(
            Corner::TopRight,
            PhysicalPosition::new(0, 0),
            tauri::PhysicalSize::new(310, 200),
            (320., 180.),
            1.
        )
        .is_err());
    }
}
