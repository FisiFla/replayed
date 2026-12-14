//! Process presence alone includes menus. In Full Match mode require both
//! confirmed presence and a corresponding match start from the game's feed.
//! Cache early start markers for explicit profiles while detection is confirming.
use replayed_events::gsi::{Game, GsiReset};
use replayed_events::process::{
    CaptureMode, GamesSection, Integration, PresenceChange, WatchedGame,
};
use replayed_events::{EventKind, GameEvent, Source};
use std::time::{Duration, Instant};

#[derive(Default, Debug)]
pub(super) struct Matches {
    pub reset: Option<GsiReset>,
    games: Vec<Match>,
    grace: Duration,
}

#[derive(Debug)]
struct Match {
    source: Integration,
    game: WatchedGame,
    present: bool,
    active: bool,
    start: Option<(Instant, GameEvent)>,
    end: Option<GameEvent>,
}

type Transition = (PresenceChange, Option<GameEvent>);

impl Matches {
    pub fn new(section: &GamesSection) -> Self {
        let games = section
            .watch
            .iter()
            .filter_map(|game| {
                let source = Integration::of(game)?;
                if matches!(game.capture_mode(), None | Some(CaptureMode::Manual)) {
                    return None;
                }
                Some(Match {
                    source,
                    game: game.clone(),
                    present: false,
                    active: false,
                    start: None,
                    end: None,
                })
            })
            .collect();
        Self {
            reset: None,
            games,
            grace: section.interval() * replayed_events::process::CONFIRMATIONS
                + Duration::from_secs(2),
        }
    }

    /// The driver receives these even in the lobby, before there is an encoder.
    /// Keep at most one start and one end per game. An end cancels a start that
    /// did not reach capture, including one received before process confirmation.
    pub fn boundary(&mut self, event: &GameEvent) -> bool {
        if event.source == Source::Manual {
            return false;
        }
        // Process exit may have invalidated this event while it was queued.
        if event.source == Source::Gsi
            && self
                .reset
                .as_ref()
                .is_some_and(|handle| !handle.is_current(event))
        {
            return true;
        }
        if !matches!(event.kind, EventKind::GameStart | EventKind::GameEnd) {
            return false;
        }
        let Some(m) = self
            .games
            .iter_mut()
            .find(|m| Some(m.source) == Integration::source_of(event))
        else {
            return false;
        };
        // Outside match mode, normal event selection takes over once the
        // game is present. A start can arrive several polls before that.
        if m.present && m.game.capture_mode() != Some(CaptureMode::FullMatch) {
            return false;
        }
        if event.kind == EventKind::GameEnd {
            m.start = None;
            if m.active {
                m.end = Some(event.clone());
            }
        } else {
            m.start = Some((Instant::now(), event.clone()));
        }
        true
    }

    pub fn presence(&mut self, change: PresenceChange) -> Option<Transition> {
        if let PresenceChange::Stopped(game) = &change {
            if let Some(reset) = &self.reset {
                match Integration::of(game) {
                    Some(Integration::Cs2) => reset.reset_game(Game::Cs2),
                    Some(Integration::Dota2) => reset.reset_game(Game::Dota2),
                    _ => {}
                }
            }
        }
        let Some(m) = self.games.iter_mut().find(|m| &m.game == change.game()) else {
            return Some((change, None));
        };
        m.present = matches!(change, PresenceChange::Started(_));
        if !m.present
            || m.start
                .as_ref()
                .is_some_and(|(at, _)| at.elapsed() > self.grace)
        {
            m.start = None;
        }
        if m.game.capture_mode() != Some(CaptureMode::FullMatch) {
            return Some((change, m.start.take().map(|(_, event)| event)));
        }
        self.poll()
    }

    pub fn poll(&mut self) -> Option<Transition> {
        for m in &mut self.games {
            if m.game.capture_mode() != Some(CaptureMode::FullMatch) {
                continue;
            }
            // A new attach can replace a game without the API going away in
            // between. Close the incomplete recording before taking the start.
            if m.active && (!m.present || m.end.is_some() || m.start.is_some()) {
                m.active = false;
                return Some((PresenceChange::Stopped(m.game.clone()), m.end.take()));
            }
            if !m.present
                && m.start
                    .as_ref()
                    .is_some_and(|(at, _)| at.elapsed() > self.grace)
            {
                m.start = None;
            }
            if m.present && !m.active {
                if let Some((_, event)) = m.start.take() {
                    m.active = true;
                    return Some((PresenceChange::Started(m.game.clone()), Some(event)));
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use replayed_events::process::CaptureProfile;

    fn gates() -> (Matches, WatchedGame) {
        let mut section = GamesSection::default();
        section.watch[1].capture = Some(CaptureProfile {
            mode: CaptureMode::FullMatch,
            events: vec![],
        });
        (Matches::new(&section), section.watch[1].clone())
    }

    fn event(kind: EventKind) -> GameEvent {
        GameEvent::new(Source::Gsi, kind, serde_json::json!({"game": "cs2"}))
    }

    #[test]
    fn a_lobby_needs_its_own_start_and_each_end_closes_one_match() {
        let (mut gates, game) = gates();
        assert!(gates
            .presence(PresenceChange::Started(game.clone()))
            .is_none());
        assert!(!gates.boundary(&GameEvent::new(
            Source::Gsi,
            EventKind::GameStart,
            serde_json::json!({"game":"dota2"})
        )));
        assert!(!gates.boundary(&GameEvent::bare(Source::Lol, EventKind::GameStart)));
        assert!(gates.poll().is_none());
        for _ in 0..2 {
            assert!(gates.boundary(&event(EventKind::GameStart)));
            assert_eq!(
                gates.poll(),
                Some((
                    PresenceChange::Started(game.clone()),
                    Some(event(EventKind::GameStart))
                ))
            );
            assert!(gates.poll().is_none());
            assert!(gates.boundary(&event(EventKind::GameEnd)));
            assert_eq!(
                gates.poll(),
                Some((
                    PresenceChange::Stopped(game.clone()),
                    Some(event(EventKind::GameEnd))
                ))
            );
        }
    }

    #[test]
    fn early_league_or_stats_api_markers_survive_presence_confirmation_and_split_matches() {
        let league = GamesSection::default().watch.remove(0);
        let rocket = WatchedGame::by_process("Rocket League", "RocketLeague.exe");
        let wow = WatchedGame::by_process("World of Warcraft", "Wow.exe");
        for (mut game, source) in [
            (league, Source::Lol),
            (rocket, Source::RocketLeague),
            (wow, Source::Warcraft),
        ] {
            game.capture = Some(CaptureProfile {
                mode: CaptureMode::FullMatch,
                events: vec![],
            });
            let section = GamesSection {
                watch: vec![game.clone()],
                ..Default::default()
            };
            let mut gates = Matches::new(&section);
            let start = GameEvent::bare(source, EventKind::GameStart);
            let end = GameEvent::bare(source, EventKind::GameEnd);
            assert!(gates.boundary(&start));
            assert!(gates.poll().is_none());
            let started = PresenceChange::Started(game.clone());
            assert_eq!(
                gates.presence(started.clone()),
                Some((started.clone(), Some(start.clone())))
            );
            assert!(gates.boundary(&end));
            assert!(gates.boundary(&start));
            assert_eq!(
                gates.poll(),
                Some((PresenceChange::Stopped(game), Some(end)))
            );
            assert_eq!(gates.poll(), Some((started, Some(start))));
            assert!(gates.poll().is_none());
        }
    }

    #[test]
    fn full_session_keeps_early_map_metadata_without_waiting_for_a_match() {
        let mut section = GamesSection::default();
        section.watch[0].capture = Some(CaptureProfile {
            mode: CaptureMode::FullSession,
            events: vec![],
        });
        let mut gates = Matches::new(&section);
        let start = GameEvent::new(
            Source::Lol,
            EventKind::GameStart,
            serde_json::json!({"map":"Map11"}),
        );
        let present = PresenceChange::Started(section.watch[0].clone());
        let absent = PresenceChange::Stopped(section.watch[0].clone());
        assert!(gates.boundary(&start));
        assert_eq!(
            gates.presence(present.clone()),
            Some((present.clone(), Some(start)))
        );
        assert!(!gates.boundary(&GameEvent::bare(Source::Lol, EventKind::GameEnd)));
        assert_eq!(gates.presence(absent.clone()), Some((absent, None)));
        assert_eq!(gates.presence(present.clone()), Some((present, None)));
    }

    #[test]
    fn expired_start_does_not_arm_a_new_process() {
        let (mut gates, game) = gates();
        gates.boundary(&event(EventKind::GameStart));
        gates.games[0].start.as_mut().unwrap().0 -= gates.grace + Duration::from_secs(1);
        assert!(gates.presence(PresenceChange::Started(game)).is_none());
        assert!(gates.poll().is_none());
    }

    #[test]
    fn an_early_start_waits_for_presence_and_a_process_exit_always_stops_capture() {
        let (mut gates, game) = gates();
        assert!(gates.boundary(&event(EventKind::GameStart)));
        assert!(gates.poll().is_none());
        assert!(matches!(
            gates.presence(PresenceChange::Started(game.clone())),
            Some((PresenceChange::Started(_), Some(_)))
        ));
        assert_eq!(
            gates.presence(PresenceChange::Stopped(game.clone())),
            Some((PresenceChange::Stopped(game.clone()), None))
        );
        gates.boundary(&event(EventKind::GameStart));
        gates.boundary(&event(EventKind::GameEnd));
        assert!(gates.presence(PresenceChange::Started(game)).is_none());
    }
}
