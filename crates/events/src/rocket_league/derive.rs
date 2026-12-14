//! Match boundaries and match-wide highlights from the Rocket League Stats API.
//! The tracker survives reconnects. A socket closing says nothing about who won or left.

use crate::{EventKind, GameEvent, Source};
use serde_json::{json, Value};

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Waiting,
    Live,
    HistoryReplay,
    Finished,
}

#[derive(Default)]
pub(super) struct Tracker {
    phase: Phase,
    // Online and LAN matches have a GUID. Keep it only in memory to recognise a new match
    // after a disconnect, and ignore late packets from the previous one.
    guid: Option<String>,
    previous_guid: Option<String>,
    goal_replay: bool,
}

fn event(kind: EventKind) -> GameEvent {
    GameEvent::new(Source::RocketLeague, kind, json!({"game": "rocket_league"}))
}

impl Tracker {
    /// Called only on process exit or after the reconnect grace period expires.
    pub(super) fn interrupt(&mut self) -> Option<GameEvent> {
        std::mem::take(self).finish(true)
    }

    pub(super) fn observe(&mut self, envelope: &Value) -> Vec<GameEvent> {
        let mut out = Vec::new();
        let data = &envelope["Data"];
        let Some(name) = envelope["Event"].as_str().filter(|_| data.is_object()) else {
            return out;
        };
        let guid = match data.get("MatchGuid") {
            None => None,
            Some(Value::String(s)) if s.is_empty() => None,
            Some(Value::String(s))
                if s.len() <= 128 && !s.chars().any(|c| c.is_control() || c.is_whitespace()) =>
            {
                Some(s.as_str())
            }
            _ => return out,
        };
        if name != "ReplayCreated" && guid.is_some() && guid == self.previous_guid.as_deref() {
            return out;
        }

        match name {
            "MatchCreated" | "MatchInitialized" if self.phase != Phase::HistoryReplay => {
                self.select(guid, &mut out);
                // Offline matches can share an empty GUID. Wait for a new lifecycle event
                // before accepting more live ticks after the podium.
                if guid.is_none() && self.phase == Phase::Finished {
                    self.phase = Phase::Waiting;
                }
                // Teams can be created before the first countdown.
                if name == "MatchInitialized" {
                    self.start(&mut out);
                }
            }
            "UpdateState" => {
                let game = &data["Game"];
                let (Some(replay), Some(winner)) =
                    (game["bReplay"].as_bool(), game["bHasWinner"].as_bool())
                else {
                    return out;
                };
                if (guid.is_none() && self.guid.is_some())
                    || (replay && self.phase == Phase::HistoryReplay)
                {
                    return out;
                }
                self.select(guid, &mut out);
                if self.phase != Phase::HistoryReplay {
                    self.goal_replay = replay;
                    if !replay && winner {
                        out.extend(self.finish(false));
                    } else if !replay {
                        self.start(&mut out);
                    }
                }
            }
            // This event is specific to playback from match history. Even a recorded
            // MatchInitialized or GoalReplayEnd must not re-enable highlights there.
            "ReplayCreated" => {
                self.select(guid, &mut out);
                out.extend(self.finish(true));
                self.phase = Phase::HistoryReplay;
            }
            // A recorded online packet can have a GUID even when ReplayCreated did not.
            // Keep playback suppressed until exit or a live tick for a different match.
            _ if self.phase == Phase::HistoryReplay => {
                if name == "MatchDestroyed" {
                    self.phase = Phase::Finished;
                }
            }
            _ if guid != self.guid.as_deref() => {}
            "MatchDestroyed" => out.extend(self.finish(true)),
            "MatchEnded" if matches!(data["WinnerTeamNum"].as_u64(), Some(0 | 1)) => {
                out.extend(self.finish(false));
            }
            "GoalReplayStart" => self.goal_replay = true,
            "GoalReplayEnd" => self.goal_replay = false,
            _ if self.phase != Phase::Live
                || self.goal_replay
                || !matches!(data.get("bReplay"), None | Some(Value::Bool(false))) => {}
            "GoalScored" if data["GoalSpeed"].is_number() && data["GoalTime"].is_number() => {
                out.push(event(EventKind::Goal));
                // Assister is only present on assisted goals. No account IDs or
                // names are needed or retained for these match-wide markers.
                let team = data["Scorer"]["TeamNum"].as_u64();
                if matches!(team, Some(0 | 1)) && data["Assister"]["TeamNum"].as_u64() == team {
                    out.push(event(EventKind::GoalAssist));
                }
            }
            // EventName is the stable asset name. Type is localised display text.
            "StatfeedEvent" if matches!(data["MainTarget"]["TeamNum"].as_u64(), Some(0 | 1)) => {
                match data["EventName"].as_str() {
                    Some("Save") => out.push(event(EventKind::Save)),
                    Some("Demolish") => out.push(event(EventKind::Demolition)),
                    _ => {}
                }
            }
            "CrossbarHit" if data["BallSpeed"].is_number() && data["ImpactForce"].is_number() => {
                out.push(event(EventKind::CrossbarHit));
            }
            _ => {}
        }
        out
    }

    fn select(&mut self, guid: Option<&str>, out: &mut Vec<GameEvent>) {
        if guid != self.guid.as_deref() {
            out.extend(self.finish(true));
            self.previous_guid = self.guid.take();
            self.guid = guid.map(str::to_owned);
            self.phase = Phase::Waiting;
        }
    }

    fn start(&mut self, out: &mut Vec<GameEvent>) {
        if self.phase == Phase::Waiting && !self.goal_replay {
            self.phase = Phase::Live;
            out.push(event(EventKind::GameStart));
        }
    }

    fn finish(&mut self, interrupted: bool) -> Option<GameEvent> {
        let live = self.phase == Phase::Live;
        self.phase = Phase::Finished;
        self.goal_replay = false;
        live.then(|| {
            if interrupted {
                GameEvent::new(
                    Source::RocketLeague,
                    EventKind::GameEnd,
                    json!({"game": "rocket_league", "interrupted": true}),
                )
            } else {
                event(EventKind::GameEnd)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use EventKind::{CrossbarHit, Demolition, GameEnd, GameStart, Goal, GoalAssist, Save};

    fn tick(guid: &str, replay: bool, winner: bool) -> Value {
        json!({"Event":"UpdateState","Data":{
            "MatchGuid":guid, "Game":{"bReplay":replay,"bHasWinner":winner}
        }})
    }

    fn interrupted() -> GameEvent {
        GameEvent::new(
            Source::RocketLeague,
            GameEnd,
            json!({"game":"rocket_league","interrupted":true}),
        )
    }

    #[test]
    fn live_match_reports_only_match_wide_events_and_no_identifiers() {
        let packets: Vec<Value> = serde_json::from_str(include_str!(
            "../../tests/fixtures/rocket_league_match.json"
        ))
        .unwrap();
        let mut tracker = Tracker::default();
        let mut observed = vec![];
        for packet in &packets {
            for item in tracker.observe(packet) {
                assert_eq!(item.source, Source::RocketLeague);
                assert_eq!(
                    item.payload.as_deref(),
                    Some("{\"game\":\"rocket_league\"}")
                );
                observed.push((packet["Event"].as_str().unwrap(), item.kind));
            }
        }
        assert_eq!(
            observed,
            [
                ("MatchInitialized", GameStart),
                ("CrossbarHit", CrossbarHit),
                ("StatfeedEvent", Save),
                ("StatfeedEvent", Demolition),
                ("GoalScored", Goal),
                ("GoalScored", GoalAssist),
                ("GoalScored", Goal),
                ("MatchEnded", GameEnd),
            ]
        );
        assert!(tracker.interrupt().is_none());
    }

    #[test]
    fn statfeed_requires_a_live_matching_game_a_known_asset_and_a_real_team() {
        let mut tracker = Tracker::default();
        let packet = |guid: &str, name: &str, team: u8| {
            json!({"Event":"StatfeedEvent","Data":{
                "MatchGuid":guid, "EventName":name, "Type":"Save", "MainTarget":{"TeamNum":team}
            }})
        };
        let save = packet("A", "Save", 1);
        assert!(tracker.observe(&save).is_empty());
        tracker.observe(&tick("A", false, false));
        for invalid in [
            packet("B", "Save", 0),
            packet("A", "Other", 0),
            packet("A", "Demolish", 2),
        ] {
            assert!(tracker.observe(&invalid).is_empty());
        }
        let goal = json!({"Event":"GoalScored","Data":{
            "MatchGuid":"A", "GoalSpeed":999, "GoalTime":1, "Scorer":{"TeamNum":1},
            "Assister":{"TeamNum":0}
        }});
        assert_eq!(tracker.observe(&goal), [event(Goal)]);
        assert_eq!(tracker.observe(&save), [event(Save)]);
        tracker.observe(&json!({"Event":"ReplayCreated","Data":{"MatchGuid":"A"}}));
        assert!(tracker.observe(&save).is_empty());
    }

    #[test]
    fn history_replays_do_not_create_clips_or_open_a_match() {
        let packets: Vec<Value> = serde_json::from_str(include_str!(
            "../../tests/fixtures/rocket_league_replay.json"
        ))
        .unwrap();
        // A replay loaded locally may omit the online GUID of its recorded events.
        for offline in [false, true] {
            let mut tracker = Tracker::default();
            for packet in &packets {
                if offline && packet["Event"] == "ReplayCreated" {
                    assert!(tracker
                        .observe(&json!({"Event":"ReplayCreated","Data":{}}))
                        .is_empty());
                } else {
                    assert!(tracker.observe(packet).is_empty());
                }
            }
            assert_eq!(
                tracker.observe(&tick("live", false, false)),
                [event(GameStart)]
            );
        }
    }

    #[test]
    fn attach_reconnect_and_replay_ticks_do_not_duplicate_or_reopen_a_match() {
        let mut tracker = Tracker::default();
        let live = tick("A", false, false);
        let replay = tick("A", true, false);
        let goal =
            json!({"Event":"GoalScored","Data":{"MatchGuid":"A","GoalSpeed":999,"GoalTime":1}});
        assert!(tracker.observe(&replay).is_empty());
        assert!(tracker.observe(&goal).is_empty());
        assert_eq!(tracker.observe(&live), [event(GameStart)]);
        assert!(tracker.observe(&live).is_empty());
        assert!(tracker
            .observe(&json!({"Event":"MatchInitialized","Data":{"MatchGuid":"A"}}))
            .is_empty());
        assert!(tracker.observe(&replay).is_empty());
        assert!(tracker.observe(&goal).is_empty());
        assert!(tracker.observe(&live).is_empty());
        assert_eq!(tracker.observe(&goal), [event(Goal)]);
        assert_eq!(tracker.observe(&tick("A", false, true)), [event(GameEnd)]);
        assert!(tracker.observe(&live).is_empty());
        assert!(tracker.observe(&goal).is_empty());
        assert!(tracker.observe(&tick("B", false, true)).is_empty());
    }

    #[test]
    fn replacement_and_exit_close_only_the_current_match() {
        let mut tracker = Tracker::default();
        let first = tick("A", false, false);
        let next = tick("B", false, false);
        let exit = json!({"Event":"MatchDestroyed","Data":{"MatchGuid":"B"}});
        assert_eq!(tracker.observe(&first), [event(GameStart)]);
        assert_eq!(tracker.observe(&next), [interrupted(), event(GameStart)]);
        assert!(tracker.observe(&first).is_empty());
        assert!(tracker
            .observe(&json!({"Event":"MatchDestroyed","Data":{"MatchGuid":"A"}}))
            .is_empty());
        assert_eq!(tracker.observe(&exit), [interrupted()]);
        assert!(tracker.observe(&exit).is_empty());
        assert!(tracker.observe(&next).is_empty());
        assert!(tracker.interrupt().is_none());
        assert_eq!(tracker.observe(&next), [event(GameStart)]);
        assert_eq!(tracker.interrupt(), Some(interrupted()));
        assert!(tracker.interrupt().is_none());
    }

    #[test]
    fn offline_matches_do_not_need_a_guid_and_require_a_new_start_after_the_podium() {
        let mut tracker = Tracker::default();
        let start = json!({"Event":"MatchInitialized","Data":{}});
        let end = json!({"Event":"MatchEnded","Data":{"WinnerTeamNum":0}});
        for _ in 0..2 {
            assert_eq!(tracker.observe(&start), [event(GameStart)]);
            assert!(tracker.observe(&start).is_empty());
            assert_eq!(tracker.observe(&end), [event(GameEnd)]);
            assert!(tracker.observe(&tick("", false, false)).is_empty());
        }
    }

    #[test]
    fn malformed_or_unrelated_packets_do_not_mutate_a_live_match() {
        let mut tracker = Tracker::default();
        let live = tick("A", false, false);
        assert_eq!(tracker.observe(&live), [event(GameStart)]);
        for packet in [
            Value::Null,
            json!([]),
            json!({"Event":"MatchInitialized"}),
            json!({"Event":"MatchDestroyed","Data":null}),
            json!({"Event":"MatchInitialized","Data":{"MatchGuid":42}}),
            json!({"Event":"UpdateState","Data":{"MatchGuid":"B","Game":{"bReplay":false}}}),
            json!({"Event":"MatchEnded","Data":{"MatchGuid":"A","WinnerTeamNum":"0"}}),
            json!({"Event":"GoalScored","Data":{"MatchGuid":"A","GoalSpeed":"bad","GoalTime":1}}),
            json!({"Event":"CrossbarHit","Data":{"MatchGuid":"A"}}),
            json!({"Event":"CrossbarHit","Data":{"MatchGuid":"B","BallSpeed":871,"ImpactForce":31}}),
            json!({"Event":"FutureEvent","Data":{"MatchGuid":"B"}}),
        ] {
            assert!(tracker.observe(&packet).is_empty());
        }
        assert_eq!(tracker.interrupt(), Some(interrupted()));
    }
}
