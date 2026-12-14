//! Desktop notifications are independent of the recorder and the webview.
//! Keep raw event payloads, player identities and paths out of game alerts.

use replayed_events::EventKind;
use replayed_recorder::RecentEvent;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri_plugin_notification::NotificationExt;

#[derive(Default)]
pub struct Preferences {
    clips: AtomicBool,
    events: AtomicBool,
}

impl Preferences {
    pub fn set(&self, clips: bool, events: bool) {
        self.clips.store(clips, Ordering::Release);
        self.events.store(events, Ordering::Release);
    }

    pub fn clips(&self) -> bool {
        self.clips.load(Ordering::Acquire)
    }
}

/// A poll can include several markers or a delayed post-roll. Event IDs
/// follow insertion order even when the displayed media times overlap.
#[derive(Default)]
pub struct EventAlerts {
    run: Option<u64>,
    seen: i64,
}

impl EventAlerts {
    fn message(
        &mut self,
        run: Option<u64>,
        recent: &[RecentEvent],
        enabled: bool,
    ) -> Option<String> {
        if self.run != run {
            self.run = run;
            self.seen = 0;
        }
        run?;
        let previous = self.seen;
        let mut labels = Vec::new();
        for marker in recent {
            self.seen = self.seen.max(marker.id);
            if !enabled || marker.id <= previous {
                continue;
            }
            if let Some(kind) = EventKind::from_tag(&marker.kind) {
                if !matches!(
                    kind,
                    EventKind::Bookmark
                        | EventKind::GameStart
                        | EventKind::RoundStart
                        | EventKind::RoundEnd
                ) {
                    labels.push(kind.as_tag().replace('_', " "));
                }
            }
        }
        (!labels.is_empty()).then(|| labels.join(" · "))
    }

    fn sample(
        &mut self,
        preferences: &Preferences,
        active_run: impl Fn() -> Option<u64>,
        recent: impl FnOnce() -> Vec<RecentEvent>,
    ) -> Option<String> {
        let run = active_run();
        let enabled = preferences.events.load(Ordering::Acquire);
        let markers = if run.is_some() { recent() } else { Vec::new() };
        // The watcher may move to another match while the snapshot is being
        // read. Never announce its markers under the previous run's ID.
        if run != active_run() {
            return None;
        }
        // Advance the watermark even when notifications were just turned off.
        self.message(
            run,
            &markers,
            enabled && preferences.events.load(Ordering::Acquire),
        )
    }

    pub fn poll(&mut self, app: &tauri::AppHandle, state: &crate::AppState) {
        if let Some(message) = self.sample(
            &state.notifications,
            || state.recorder().active_run_id(),
            || state.recorder().raw_status().recent_events,
        ) {
            if let Err(error) = app
                .notification()
                .builder()
                .title("Game events")
                .body(message)
                .show()
            {
                tracing::warn!(%error, "could not show the game event notification");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_change_or_opt_out_during_a_poll_suppresses_stale_alerts() {
        let mut alerts = EventAlerts::default();
        let preferences = Preferences::default();
        preferences.set(false, true);
        let run = std::cell::Cell::new(Some(1));
        let event = || {
            vec![RecentEvent {
                id: 1,
                kind: "kill".into(),
                offset_ms: 0,
            }]
        };
        assert_eq!(
            alerts.sample(
                &preferences,
                || run.get(),
                || {
                    run.set(Some(2));
                    event()
                }
            ),
            None
        );
        assert_eq!(
            alerts.sample(&preferences, || run.get(), event).as_deref(),
            Some("kill")
        );
        run.set(Some(3));
        assert_eq!(
            alerts.sample(
                &preferences,
                || run.get(),
                || {
                    preferences.set(false, false);
                    event()
                }
            ),
            None
        );
        preferences.set(false, true);
        assert_eq!(alerts.sample(&preferences, || run.get(), event), None);
    }

    #[test]
    fn only_fresh_built_in_game_markers_reach_alerts() {
        let mut alerts = EventAlerts::default();
        let marker = |id, kind: &str| RecentEvent {
            id,
            kind: kind.into(),
            offset_ms: 999,
        };
        let run = Some(8);
        let events = [marker(2, "kill"), marker(1, "assist")];
        assert_eq!(alerts.message(run, &events, false), None);
        assert_eq!(alerts.message(run, &events, true), None);
        let next = [
            marker(5, "headshot"),
            marker(8, "bookmark"),
            marker(4, "round_start"),
            marker(7, "player name"),
            marker(3, "round_won"),
        ];
        assert_eq!(
            alerts.message(run, &next, true).as_deref(),
            Some("headshot · round won")
        );
        assert_eq!(alerts.message(run, &next, true), None);
        assert_eq!(alerts.message(None, &events, true), None);
        assert_eq!(
            alerts.message(Some(9), &events, true).as_deref(),
            Some("kill · assist")
        );
    }
}
