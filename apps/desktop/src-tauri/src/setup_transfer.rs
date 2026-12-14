//! A small, versioned recording setup. Never serialize the full local configuration.

use crate::{
    background::HotkeyAction, commands::WatchGameDto, config, AppState, CommandError, ErrorCode,
};
use replayed_events::process::{validate_watch_list, WatchedGame};
use replayed_store::archive;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, FilePath};

const LIMIT: u64 = 256 * 1024;
const VERSION: u8 = 1;
const SIZE_ERROR: &str = "Choose a recording setup up to 256 KiB.";

fn invalid(message: &str) -> CommandError {
    CommandError::new(ErrorCode::InvalidInput, message)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableSetup {
    pub version: u8,
    pub watch_games: Vec<WatchGameDto>,
    pub fps: u32,
    pub output_size: String,
    #[serde(deserialize_with = "Option::<String>::deserialize")]
    pub quality: Option<String>,
    pub clip_hotkey: String,
    pub toggle_recording_hotkey: String,
    pub bookmark_hotkey: String,
    pub screenshot_hotkey: String,
}

pub fn export(state: &AppState, app: &AppHandle) -> Result<Option<String>, CommandError> {
    let Some(choice) = app
        .dialog()
        .file()
        .set_title("Choose a folder for your recording setup")
        .blocking_pick_folder()
    else {
        return Ok(None);
    };
    let FilePath::Path(parent) = choice else {
        return Err(invalid("Choose a local folder."));
    };
    let setup = from_config(&state.config_path())?;
    let mut protected = state.asset_roots();
    protected.extend(["clips", "thumbnails", "sessions"].map(|name| state.data_dir().join(name)));
    let scope = app.asset_protocol_scope();
    save(&parent, setup, &protected, |target| {
        scope.is_allowed(target)
    })
    .map(Some)
}

pub fn preview(app: &AppHandle) -> Result<Option<PortableSetup>, CommandError> {
    let Some(choice) = app
        .dialog()
        .file()
        .set_title("Preview a recording setup")
        .add_filter("Recording setup", &["json"])
        .blocking_pick_file()
    else {
        return Ok(None);
    };
    let FilePath::Path(path) = choice else {
        return Err(invalid("Choose a local JSON file."));
    };
    load(&path).map(Some)
}

fn from_config(path: &Path) -> Result<PortableSetup, CommandError> {
    let current = config::read_effective_settings(path)
        .map_err(|_| invalid("Check the current recording settings before exporting."))?;
    let quality = config::quality_for_bitrate(current.bitrate_kbps);
    Ok(PortableSetup {
        version: VERSION,
        watch_games: current.watch.iter().map(WatchGameDto::from).collect(),
        fps: current.fps,
        output_size: current.output_size,
        quality: (quality != "custom").then(|| quality.to_owned()),
        clip_hotkey: current.clip_hotkey,
        toggle_recording_hotkey: current.toggle_recording_hotkey,
        bookmark_hotkey: current.bookmark_hotkey,
        screenshot_hotkey: current.screenshot_hotkey,
    })
}

fn plain(text: &str, max: usize) -> bool {
    !text.is_empty()
        && text.chars().count() <= max
        && !text.contains(['\\', '/', '=', '@'])
        && !text.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

impl PortableSetup {
    /// Validate the same allowlist in both directions. No hotkey registration,
    /// executable lookup, client connection or settings write occurs here.
    fn checked(mut self) -> Result<Self, CommandError> {
        if self.version != VERSION {
            return Err(invalid("This recording setup version is unsupported."));
        }
        if !(config::FPS_MIN..=config::FPS_MAX).contains(&self.fps) {
            return Err(invalid(
                "The setup frame rate is outside the supported range.",
            ));
        }
        let size_error = || invalid("Choose native size or even video dimensions up to 8K.");
        self.output_size =
            match replayed_recorder::parse_output_size(&self.output_size.to_ascii_lowercase())
                .map_err(|_| size_error())?
            {
                None => String::new(),
                Some((w, h))
                    if [w, h]
                        .into_iter()
                        .all(|n| (2..=8192).contains(&n) && n.is_multiple_of(2))
                        && w * h <= 33_554_432 =>
                {
                    format!("{w}x{h}")
                }
                _ => return Err(size_error()),
            };
        if let Some(quality) = &mut self.quality {
            *quality = quality.trim().to_ascii_lowercase();
            if !config::QUALITY_PRESETS
                .iter()
                .any(|(name, _)| quality == name)
            {
                return Err(invalid(
                    "Choose a quality preset or leave quality unchanged.",
                ));
            }
        }
        if !(1..=256).contains(&self.watch_games.len()) {
            return Err(invalid(
                "A portable setup needs between 1 and 256 watched games.",
            ));
        }
        let mut games = Vec::with_capacity(self.watch_games.len());
        for row in &self.watch_games {
            let game = WatchedGame::try_from(row)
                .map_err(|_| invalid("Unsupported game detection signal."))?;
            if !plain(&game.name, 120)
                || game.name.as_bytes().get(1) == Some(&b':')
                || !plain(&game.exe, 255)
                || game.exe.contains([':', '*', '?', '"', '<', '>', '|'])
                || game.exe.starts_with('.')
                || !game.exe.to_ascii_lowercase().ends_with(".exe")
            {
                return Err(invalid(
                    "Use a plain display name and an .exe file name without a path for every game.",
                ));
            }
            games.push(game);
        }
        validate_watch_list(&games).map_err(|_| {
            invalid("Check for duplicate games, unsupported signals or invalid highlight rules.")
        })?;
        self.watch_games = games.iter().map(WatchGameDto::from).collect();
        let mut assigned = Vec::new();
        for (action, text) in [
            (HotkeyAction::Clip, &mut self.clip_hotkey),
            (
                HotkeyAction::ToggleRecording,
                &mut self.toggle_recording_hotkey,
            ),
            (HotkeyAction::Bookmark, &mut self.bookmark_hotkey),
            (HotkeyAction::Screenshot, &mut self.screenshot_hotkey),
        ] {
            if action != HotkeyAction::Clip && text.trim().is_empty() {
                text.clear();
                continue;
            }
            let chord = config::parse_chord(action, text)
                .map_err(|_| invalid("The recording setup contains an invalid hotkey."))?;
            if assigned.contains(&chord) {
                return Err(invalid("Choose a distinct hotkey for each action."));
            }
            *text = chord.to_string();
            assigned.push(chord);
        }
        Ok(self)
    }
}

fn save(
    parent: &Path,
    setup: PortableSetup,
    protected: &[PathBuf],
    exposed: impl FnOnce(&Path) -> bool,
) -> Result<String, CommandError> {
    let data = serde_json::to_vec_pretty(&setup.checked()?)
        .map_err(|_| invalid("Could not encode the recording setup."))?;
    if data.len() as u64 > LIMIT {
        return Err(invalid(SIZE_ERROR));
    }
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|_| invalid("Check the system clock."))?
        .as_nanos();
    let name = format!("replayed-setup-{stamp}.json");
    let path = parent.join(&name);
    let unavailable =
        || invalid("Choose a local folder outside the recording library without links.");
    let id = archive::local_directory_id(parent).map_err(|_| unavailable())?;
    let roots: Vec<_> = protected
        .iter()
        .filter_map(|root| archive::local_directory_id(root).ok())
        .collect();
    if protected.iter().any(|root| parent.starts_with(root))
        || parent
            .ancestors()
            .any(|dir| archive::local_directory_id(dir).is_ok_and(|id| roots.contains(&id)))
        || exposed(&path)
        || archive::local_directory_id(parent).ok() != Some(id)
    {
        return Err(unavailable());
    }
    let failed = || {
        CommandError::new(
            ErrorCode::Io,
            "Could not write a new recording setup in this folder.",
        )
    };
    let mut file = archive::create_local_file(&path).map_err(|_| failed())?;
    file.write_all(&data)
        .and_then(|_| file.sync_all())
        .map_err(|_| failed())?;
    Ok(name)
}

fn load(path: &Path) -> Result<PortableSetup, CommandError> {
    let unavailable = || invalid("Choose a single local JSON file without links.");
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        return Err(unavailable());
    }
    let file = archive::open_local_file(path).map_err(|_| unavailable())?;
    let stamp = archive::LocalFileStamp::capture(&file).map_err(|_| unavailable())?;
    let mut data = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut data)
        .map_err(|_| unavailable())?;
    if data.len() as u64 > LIMIT {
        return Err(invalid(SIZE_ERROR));
    }
    stamp.open(path).map_err(|_| unavailable())?;
    let bad_format = || invalid("Choose a UTF-8 recording setup with only the supported fields.");
    let json = std::str::from_utf8(&data).map_err(|_| bad_format())?;
    if !json.trim_start().starts_with('{') {
        return Err(bad_format());
    }
    serde_json::from_str::<PortableSetup>(json)
        .map_err(|_| bad_format())?
        .checked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::fs;

    fn setup() -> Value {
        json!({
            "version": 1, "fps": 60, "quality": "balanced", "output_size": " 1920 x 1080 ",
            "watch_games": [{
                "name": " Counter-Strike 2 ", "exe": " cs2.exe ", "signal": "process",
                "capture": { "mode": "full_session", "events": [
                    {"kind": "headshot", "pre_seconds": 3, "post_seconds": 1}
                ] }
            }],
            "clip_hotkey": "alt + ctrl + f8", "toggle_recording_hotkey": "shift+f9",
            "bookmark_hotkey": "", "screenshot_hotkey": "F11"
        })
    }

    #[test]
    fn a_preview_normalizes_supported_settings_and_never_applies_them() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let file = parent.join("recording.json");
        fs::write(&file, setup().to_string()).unwrap();
        let checked = load(&file).unwrap();
        assert_eq!(checked.watch_games[0].name, "Counter-Strike 2");
        assert_eq!(checked.watch_games[0].exe, "cs2.exe");
        assert_eq!(checked.output_size, "1920x1080");
        assert_eq!(checked.clip_hotkey, "Ctrl+Alt+F8");
        assert_eq!(checked.toggle_recording_hotkey, "Shift+F9");
        assert_eq!(fs::read_to_string(&file).unwrap(), setup().to_string());
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
        let name = save(&parent, checked.clone(), &[], |_| false).unwrap();
        assert_eq!(Path::new(&name).components().count(), 1);
        assert_eq!(load(&parent.join(name)).unwrap(), checked);
    }

    #[test]
    fn custom_quality_is_null_and_nonportable_settings_never_leave_the_config() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let path = parent.join("config.toml");
        let raw = r#"
[encode]
bitrate_kbps = 12345
[capture]
window = "Private title"
output_device = "Device identifier"
[mic]
enabled = true
device = "Private endpoint"
[events]
token = "Test credential"
[games]
auto_record = true
[app]
start_with_system = true
watch_on_launch = true
"#;
        fs::write(&path, raw).unwrap();
        let setup = from_config(&path).unwrap();
        assert!(setup.quality.is_none());
        let name = save(&parent, setup.clone(), &[], |_| false).unwrap();
        let contents = fs::read_to_string(parent.join(&name)).unwrap();
        let value: Value = serde_json::from_str(&contents).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 9);
        assert_eq!(value.get("quality"), Some(&Value::Null));
        for field in [
            "Private",
            "Device",
            "credential",
            "token",
            "auto_record",
            "watch_on_launch",
            "app_data",
            "bitrate",
            "mic_",
            "notification",
            "start_with_system",
        ] {
            assert!(!contents.contains(field), "{field}");
        }
        assert_eq!(setup, load(&parent.join(name)).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    }

    #[test]
    fn a_path_in_a_local_profile_never_leaves_the_device_or_appears_in_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let file = parent.join("config.toml");
        fs::write(
            &file,
            "[[games.watch]]\nname = 'Game'\nexe = 'C:\\private\\game.exe'\n",
        )
        .unwrap();
        let setup = from_config(&file).unwrap();
        let error = save(&parent, setup, &[], |_| false).unwrap_err();
        assert!(!error.message.contains("private"));
        assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
    }

    #[test]
    fn private_fields_invalid_rules_ambiguous_chords_and_unsafe_names_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().canonicalize().unwrap().join("setup.json");
        for (pointer, replace) in [
            ("/version", json!(2)),
            ("/quality", json!("custom")),
            ("/fps", json!(241)),
            ("/output_size", json!("0x0")),
            ("/output_size", json!("4294967295x4294967295")),
            ("/clip_hotkey", json!("")),
            ("/clip_hotkey", json!("Ctrl+K+F8")),
            ("/bookmark_hotkey", json!("ctrl+alt+f8")),
            ("/watch_games", json!([])),
            (
                "/watch_games",
                json!([setup()["watch_games"][0], setup()["watch_games"][0]]),
            ),
            ("/watch_games/0/exe", json!(r"C:\Private\cs2.exe")),
            ("/watch_games/0/exe", json!("../cs2.exe")),
            ("/watch_games/0/name", json!("C:/Private")),
            ("/watch_games/0/name", json!("token=do-not-show")),
            ("/watch_games/0/signal", json!("live_client_api")),
            ("/watch_games/0/capture/events/0/pre_seconds", json!(500)),
            ("/watch_games/0/capture/events/0/kind", json!("goal")),
        ] {
            let mut input = setup();
            *input.pointer_mut(pointer).unwrap() = replace;
            fs::write(&file, input.to_string()).unwrap();
            assert!(load(&file).is_err(), "{pointer}");
        }
        for pointer in [
            "",
            "/watch_games/0",
            "/watch_games/0/capture",
            "/watch_games/0/capture/events/0",
        ] {
            let mut input = setup();
            input.pointer_mut(pointer).unwrap()["auto_record"] = json!(true);
            fs::write(&file, input.to_string()).unwrap();
            assert!(load(&file).is_err(), "{pointer}");
        }
        let mut input = setup();
        input.as_object_mut().unwrap().remove("quality");
        fs::write(&file, input.to_string()).unwrap();
        assert!(load(&file).is_err());
        let duplicate = setup().to_string().replacen('{', "{\"version\":1,", 1);
        fs::write(&file, duplicate).unwrap();
        assert!(load(&file).is_err());
    }

    #[test]
    fn linked_oversize_or_non_utf8_files_and_media_export_roots_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let file = parent.join("setup.json");
        fs::write(&file, [0xff]).unwrap();
        assert!(load(&file).is_err());
        fs::write(&file, format!("{}{}", setup(), " ".repeat(LIMIT as usize))).unwrap();
        assert!(load(&file).is_err());
        fs::write(&file, setup().to_string()).unwrap();
        let checked = load(&file).unwrap();
        #[cfg(unix)]
        {
            let link = parent.join("indirect.json");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert!(load(&link).is_err());
            let linked = parent.join("linked");
            std::os::unix::fs::symlink(&parent, &linked).unwrap();
            assert!(save(&linked, checked.clone(), &[], |_| false).is_err());
        }
        fs::hard_link(&file, parent.join("second.json")).unwrap();
        assert!(load(&file).is_err());
        let nested = parent.join("nested");
        fs::create_dir(&nested).unwrap();
        assert!(save(
            &nested,
            checked.clone(),
            std::slice::from_ref(&parent),
            |_| false
        )
        .is_err());
        assert!(save(&nested, checked.clone(), &[], |_| true).is_err());
        assert_eq!(fs::read_dir(&nested).unwrap().count(), 0);
        assert!(save(&nested, checked, &[], |target| {
            fs::write(target, b"existing").unwrap();
            false
        })
        .is_err());
        let existing = fs::read_dir(&nested)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(fs::read(existing).unwrap(), b"existing");
    }
}
