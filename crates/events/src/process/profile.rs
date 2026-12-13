//! An override belongs to the watched executable, never its editable display name.
use super::{Signal, WatchedGame};
use crate::{EventKind, GameEvent, Source};
use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureMode {
    /// Buffer for hotkey clips. Do not retain game events or a session.
    Manual,
    /// Retain the selected highlights and keep the remaining events as markers.
    Highlights,
    /// Save a session between match boundaries, with markers and hotkey clips.
    FullMatch,
    /// Save from game detection to exit, with markers and hotkey clips.
    FullSession,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureProfile {
    pub mode: CaptureMode,
    #[serde(default)]
    pub events: Vec<HighlightRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HighlightRule {
    pub kind: String,
    pub pre_seconds: u64,
    pub post_seconds: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Integration {
    League,
    Cs2,
    Dota2,
    RocketLeague,
}

impl Integration {
    pub fn of(game: &WatchedGame) -> Option<Self> {
        match game.file_name().to_ascii_lowercase().as_str() {
            "league of legends.exe" => Some(Self::League),
            "cs2.exe" => Some(Self::Cs2),
            "dota2.exe" => Some(Self::Dota2),
            "rocketleague.exe" => Some(Self::RocketLeague),
            _ => None,
        }
    }

    /// The GSI derivation writes the game into every event, including match boundaries.
    pub fn source_of(event: &GameEvent) -> Option<Self> {
        match event.source {
            Source::Lol => Some(Self::League),
            Source::RocketLeague => Some(Self::RocketLeague),
            Source::Manual => None,
            Source::Gsi => {
                let payload: serde_json::Value =
                    serde_json::from_str(event.payload.as_deref()?).ok()?;
                match payload.get("game")?.as_str()? {
                    "cs2" => Some(Self::Cs2),
                    "dota2" => Some(Self::Dota2),
                    _ => None,
                }
            }
        }
    }

    pub fn supports(self, kind: EventKind) -> bool {
        match kind {
            EventKind::GameEnd => true,
            EventKind::Kill | EventKind::Death | EventKind::Assist => self != Self::RocketLeague,
            EventKind::Goal | EventKind::CrossbarHit => self == Self::RocketLeague,
            EventKind::BombPlanted | EventKind::BombDefused => self == Self::Cs2,
            _ => self == Self::League && kind.is_objective(),
        }
    }
}

impl WatchedGame {
    pub fn capture_mode(&self) -> Option<CaptureMode> {
        self.capture.as_ref().map(|p| p.mode)
    }

    pub(super) fn validate_profile(&self) -> Result<()> {
        let integration = Integration::of(self);
        ensure!(
            self.signal == Signal::Process || integration == Some(Integration::League),
            "only League of Legends can use the live client signal"
        );
        let Some(profile) = &self.capture else {
            return Ok(());
        };
        if matches!(
            profile.mode,
            CaptureMode::Highlights | CaptureMode::FullMatch
        ) {
            let Some(source) = integration else {
                bail!(
                    "{} has no supported game events for this capture mode",
                    self.exe
                );
            };
            if profile.mode == CaptureMode::FullMatch && source == Integration::League {
                ensure!(
                    self.signal == Signal::LiveClientApi,
                    "League full match requires the live client signal"
                );
            }
        }
        if profile.mode != CaptureMode::Highlights {
            ensure!(
                profile.events.is_empty(),
                "only Highlights accepts clip rules for {}",
                self.exe
            );
            return Ok(());
        }
        ensure!(
            !profile.events.is_empty(),
            "select at least one highlight for {}",
            self.exe
        );
        let mut seen = std::collections::HashSet::new();
        for rule in &profile.events {
            let tag = &rule.kind;
            ensure!(
                EventKind::from_tag(tag)
                    .is_some_and(|kind| integration.is_some_and(|i| i.supports(kind))),
                "{tag} is not a supported highlight for {}",
                self.exe
            );
            ensure!(
                seen.insert(tag),
                "duplicate {tag} highlight for {}",
                self.exe
            );
            ensure!(
                (1..=120).contains(&rule.pre_seconds) && rule.post_seconds <= 60,
                "{tag} for {} needs 1–120 seconds before and 0–60 seconds after",
                self.exe
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{default_watch, validate_watch_list};

    #[test]
    fn only_league_can_use_live_client_presence_even_when_inheriting_defaults() {
        let other = WatchedGame::by_live_client_api("League", "other.exe");
        assert!(validate_watch_list(&[other]).is_err());
        let renamed = WatchedGame::by_live_client_api("Renamed", "LEAGUE OF LEGENDS.EXE");
        validate_watch_list(&[renamed]).unwrap();
    }

    #[test]
    fn only_a_real_source_can_drive_its_supported_highlights() {
        let mut games = default_watch();
        let mut game = games.remove(1);
        let rule = HighlightRule {
            kind: "bomb_planted".into(),
            pre_seconds: 10,
            post_seconds: 0,
        };
        game.capture = Some(CaptureProfile {
            mode: CaptureMode::Highlights,
            events: vec![rule.clone()],
        });
        assert!(game.validate_profile().is_ok());
        game.name = "Counter-Strike 2".into();
        for exe in ["dota2.exe", "unknown.exe", "notcs2.exe"] {
            game.exe = exe.into();
            assert!(validate_watch_list(&[game.clone()]).is_err());
        }
        game.exe = "CS2.EXE".into();
        let profile = game.capture.as_mut().unwrap();
        profile.events.push(rule);
        assert!(game.validate_profile().is_err());
        game.capture.as_mut().unwrap().events.clear();
        assert!(game.validate_profile().is_err());
    }

    #[test]
    fn profile_validation_rejects_bad_windows_and_ambiguous_modes() {
        let mut game = default_watch().remove(0);
        for (pre, post) in [(0, 0), (0, 5), (121, 1), (10, 61)] {
            game.capture = Some(CaptureProfile {
                mode: CaptureMode::Highlights,
                events: vec![HighlightRule {
                    kind: "kill".into(),
                    pre_seconds: pre,
                    post_seconds: post,
                }],
            });
            assert!(game.validate_profile().is_err());
        }
        game.capture.as_mut().unwrap().mode = CaptureMode::FullMatch;
        assert!(game.validate_profile().is_err());
        game.capture.as_mut().unwrap().events.clear();
        assert!(game.validate_profile().is_ok());
        game.signal = Signal::Process;
        assert!(game.validate_profile().is_err());
    }

    #[test]
    fn old_watch_entries_inherit_and_unknown_profile_fields_fail_closed() {
        let mut entry = serde_json::json!({"exe":"cs2.exe", "name":"Test"});
        let game: WatchedGame = serde_json::from_value(entry.clone()).unwrap();
        assert!(game.capture.is_none());
        for capture in [
            serde_json::json!({"mode":"unknown"}),
            serde_json::json!({"mode":"manual","save_session":true}),
        ] {
            entry["capture"] = capture;
            assert!(serde_json::from_value::<WatchedGame>(entry.clone()).is_err());
        }
    }
}
