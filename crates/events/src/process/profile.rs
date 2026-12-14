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
    /// Save between match boundaries. Optional rules can also save in-match clips.
    FullMatch,
    /// Save from detection to exit. Optional rules run when the feed is available.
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
    Warcraft,
}

impl Integration {
    pub fn of(game: &WatchedGame) -> Option<Self> {
        match game.file_name().to_ascii_lowercase().as_str() {
            "league of legends.exe" => Some(Self::League),
            "cs2.exe" => Some(Self::Cs2),
            "dota2.exe" => Some(Self::Dota2),
            "rocketleague.exe" => Some(Self::RocketLeague),
            "wow.exe" => Some(Self::Warcraft),
            _ => None,
        }
    }

    /// The GSI derivation writes the game into every event, including match boundaries.
    pub fn source_of(event: &GameEvent) -> Option<Self> {
        match event.source {
            Source::Lol => Some(Self::League),
            Source::RocketLeague => Some(Self::RocketLeague),
            Source::Warcraft => Some(Self::Warcraft),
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
            EventKind::GameEnd => self != Self::Warcraft,
            EventKind::BossKill | EventKind::Wipe => self == Self::Warcraft,
            EventKind::Kill | EventKind::Death | EventKind::Assist => {
                matches!(self, Self::League | Self::Cs2 | Self::Dota2)
            }
            EventKind::Goal
            | EventKind::CrossbarHit
            | EventKind::Save
            | EventKind::Demolition
            | EventKind::GoalAssist => self == Self::RocketLeague,
            EventKind::BombPlanted
            | EventKind::BombDefused
            | EventKind::Headshot
            | EventKind::RoundWon
            | EventKind::RoundLost
            | EventKind::RoundMvp => self == Self::Cs2,
            EventKind::KillStreak | EventKind::LevelUp => self == Self::Dota2,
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
        if profile.mode == CaptureMode::Manual {
            ensure!(
                profile.events.is_empty(),
                "Manual clips cannot include automatic clip rules for {}",
                self.exe
            );
            return Ok(());
        }
        if profile.mode == CaptureMode::FullSession && profile.events.is_empty() {
            return Ok(());
        }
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
        ensure!(
            profile.mode != CaptureMode::Highlights || !profile.events.is_empty(),
            "select at least one highlight for {}",
            self.exe
        );
        let mut seen = std::collections::HashSet::new();
        for rule in &profile.events {
            let tag = &rule.kind;
            // The supervisor consumes GameEnd to stop Full Match immediately.
            ensure!(
                profile.mode != CaptureMode::FullMatch || tag != EventKind::GameEnd.as_tag(),
                "Full match stops at game end. Use Full session to clip game end for {}.",
                self.exe
            );
            ensure!(
                EventKind::from_tag(tag).is_some_and(|kind| source.supports(kind)),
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
    fn full_recordings_allow_only_supported_in_recording_rules() {
        for mode in [CaptureMode::FullSession, CaptureMode::FullMatch] {
            let mut game = WatchedGame::by_process("Renamed", "cs2.exe");
            let rule = HighlightRule {
                kind: "headshot".into(),
                pre_seconds: 120,
                post_seconds: 60,
            };
            game.capture = Some(CaptureProfile {
                mode,
                events: vec![],
            });
            game.validate_profile().unwrap();
            game.capture.as_mut().unwrap().events.push(rule.clone());
            game.validate_profile().unwrap();
            game.capture.as_mut().unwrap().events.push(rule.clone());
            assert!(game.validate_profile().is_err(), "duplicate event");
            game.capture.as_mut().unwrap().events = vec![rule];
            for kind in ["save", "unknown", "round_start", "game_start"] {
                game.capture.as_mut().unwrap().events[0].kind = kind.into();
                assert!(game.validate_profile().is_err(), "{kind}");
            }
            game.capture.as_mut().unwrap().events[0].kind = "game_end".into();
            assert_eq!(
                game.validate_profile().is_ok(),
                mode == CaptureMode::FullSession
            );
            game.capture.as_mut().unwrap().mode = CaptureMode::Manual;
            assert!(game.validate_profile().is_err());
        }
        let mut game = WatchedGame::by_process("Other", "unknown.exe");
        game.capture = Some(CaptureProfile {
            mode: CaptureMode::FullSession,
            events: vec![],
        });
        game.validate_profile().unwrap();
        game.capture.as_mut().unwrap().events.push(HighlightRule {
            kind: "kill".into(),
            pre_seconds: 1,
            post_seconds: 0,
        });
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
            for mode in [
                CaptureMode::Highlights,
                CaptureMode::FullMatch,
                CaptureMode::FullSession,
            ] {
                game.capture.as_mut().unwrap().mode = mode;
                assert!(game.validate_profile().is_err(), "{mode:?} {pre}/{post}");
            }
        }
        game.capture.as_mut().unwrap().mode = CaptureMode::FullMatch;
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
