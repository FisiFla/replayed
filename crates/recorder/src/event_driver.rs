//! Starting the game-event integrations and acting on what they derive.
//!
//! Both front-ends run the League poller and the CS2 / Dota 2 listener the `[events]` section asked
//! for, and turn each derived event into a clip (a highlight) or a marker. It lives beside the
//! engine it drives so the two front-ends cannot drift apart.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result};
use replayed_events::gsi::integration::{game_path, integration_cfg_for, CS2_APP_ID, DOTA2_APP_ID};
use replayed_events::gsi::{self, GsiConfig, GsiGameBinding, GsiListener};
use replayed_events::lol::{self, LolConfig, LolHandle};
use replayed_events::process::{
    validate_watch_list, CaptureMode, GamesSection, Integration, WatchedGame,
};
use replayed_events::{rocket_league, EventKind, GameEvent};
use serde::Deserialize;

use crate::{ClipReason, ClipWindow, RecordedClip, Recorder};

/// `[events]`: which game-event sources to run.
///
/// The League endpoint and the GSI path are fixed; the GSI token is generated into the application
/// data directory rather than a user-edited file (see `gsi::load_or_create_token`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EventsSection {
    /// Poll the League Live Client Data API. Harmless with no game running: a refused loopback
    /// connection is the normal state.
    ///
    /// Defaulted ([`DEFAULT_GSI_PORT`] and `true` come from [`EventsSection::default`]) so a
    /// `[events]` table that leaves a key out parses, as `config.example.toml` says it may.
    #[serde(default = "default_lol_poll_enabled")]
    pub lol_poll_enabled: bool,
    /// Optional Retail Logs directory. Only read for an explicit Wow.exe profile.
    #[serde(default)]
    pub warcraft_logs: String,
    /// The port the CS2 / Dota 2 GSI listener binds on loopback, or `0` to leave it off.
    #[serde(default = "default_gsi_port")]
    pub gsi_port: u16,
    /// Let the operating system pick the GSI port instead of binding `gsi_port`.
    ///
    /// The generated `.cfg` names the port the listener actually bound either way, but a
    /// fixed port can be squatted on: another local process binds it before this one starts,
    /// and the game then posts to that process — the token with it. The ephemeral mode is the
    /// answer for anyone who does not need a fixed port.
    ///
    /// `events.gsi_port = 0` still means "the listener is off", in both modes: this key
    /// chooses *which* port is bound, not whether it is. The configured `gsi_port` is ignored
    /// while it is on — the OS picks the port, and the `.cfg` names the one it picked.
    #[serde(default)]
    pub gsi_ephemeral_port: bool,
    /// Highlight kinds that must not take a clip (tags from `EventKind::as_tag`, e.g.
    /// `["objective", "assist"]`). A muted kind is still recorded as a marker. Unknown tags are
    /// rejected at load, so a typo cannot silently mute nothing.
    #[serde(default)]
    pub mute_clips: Vec<String>,
    /// `[events.lol]`: clip length for League events; unset keys use `[buffer]`.
    #[serde(default)]
    pub lol: GameClipSection,
    /// `[events.gsi]`: clip length for CS2 / Dota 2 events (one listener serves both).
    #[serde(default)]
    pub gsi: GameClipSection,
}

/// A game's own clip length: `pre_seconds` before the event and `post_seconds` after.
///
/// Either key may be omitted (that half uses `[buffer]`); values above `[buffer] max_pre_seconds` /
/// `max_post_seconds` are clamped, not refused (see [`ClipWindow`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(default)]
pub struct GameClipSection {
    pub pre_seconds: Option<u64>,
    pub post_seconds: Option<u64>,
}

impl GameClipSection {
    pub fn window(self) -> ClipWindow {
        ClipWindow {
            pre_seconds: self.pre_seconds,
            post_seconds: self.post_seconds,
        }
    }
}

/// The GSI port a file that does not name one gets: above the ephemeral range, so a listener bound
/// elsewhere at startup cannot shadow it.
pub const DEFAULT_GSI_PORT: u16 = 45671;

fn default_lol_poll_enabled() -> bool {
    true
}

fn default_gsi_port() -> u16 {
    DEFAULT_GSI_PORT
}

impl EventsSection {
    /// Watching a process alone must never grant access to logs. Full session
    /// without any event rules works with or without an associated directory.
    fn warcraft_dir(&self, games: &GamesSection) -> Result<Option<&Path>> {
        if !games.auto_record {
            return Ok(None);
        }
        let Some(game) = games.watch.iter().find(|g| wants_warcraft(g)) else {
            return Ok(None);
        };
        let dir = Path::new(&self.warcraft_logs);
        if self.warcraft_logs.is_empty() {
            if game
                .capture
                .as_ref()
                .is_some_and(|p| p.mode == CaptureMode::FullSession && p.events.is_empty())
            {
                return Ok(None);
            }
            anyhow::bail!("Choose your World of Warcraft Logs folder under Game integrations before enabling encounter events.");
        }
        crate::warcraft::validate_directory(dir).context(
            "Choose the local World of Warcraft Logs folder again under Game integrations",
        )?;
        Ok(Some(dir))
    }

    /// Validate overrides before either front-end arms a watcher. A disabled source
    /// cannot produce highlights or tell the recorder when a GSI match starts.
    pub fn validate_profiles(&self, games: &GamesSection) -> Result<()> {
        validate_watch_list(&games.watch)?;
        if !games.auto_record {
            return Ok(());
        }
        require_sources(games, self.lol_poll_enabled, self.gsi_port != 0)?;
        self.warcraft_dir(games)?;
        if !self.mute_clips.is_empty()
            && games
                .watch
                .iter()
                .any(|g| g.capture.as_ref().is_some_and(|p| !p.events.is_empty()))
        {
            let policy = Policy::new(self, 0)?;
            for game in &games.watch {
                if let Some(profile) = &game.capture {
                    for rule in &profile.events {
                        if EventKind::from_tag(&rule.kind)
                            .is_some_and(|kind| policy.muted_kind(kind))
                        {
                            anyhow::bail!("{} is muted in events.mute_clips. Deselect it for {} or edit the mute list.", rule.kind, game.name);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Refuse a GSI port that cannot be bound as written.
    ///
    /// `0` disables the listener. Anything else must be a real, non-privileged port: the default sits
    /// above the ephemeral range so a temporarily bound listener elsewhere cannot shadow it. Moved here
    /// from the CLI's loader so both front-ends share it.
    pub fn validate(&self) -> Result<()> {
        if self.gsi_port != 0 && self.gsi_port < 1024 {
            anyhow::bail!(
                "events.gsi_port must be 0 (disabled) or between 1024 and 65535, got {}",
                self.gsi_port
            );
        }
        Ok(())
    }

    /// The muted kinds, or the first tag that is not one.
    pub fn muted_kinds(&self) -> Result<Vec<EventKind>> {
        self.mute_clips
            .iter()
            .map(|tag| {
                EventKind::from_tag(tag).with_context(|| {
                    format!("events.mute_clips: `{tag}` is not an event kind (kill, death, assist, objective, dragon, baron, herald, turret, inhibitor, bomb_planted, bomb_defused, game_end, ...)")
                })
            })
            .collect()
    }
}

/// Check both the requested configuration and the sources that actually started.
/// Match boundaries and metadata come from the corresponding event feed.
/// Full Session follows game presence independently. Its optional highlights
/// must never prevent the whole session from recording if a feed is missing.
fn require_sources(games: &GamesSection, lol: bool, gsi: bool) -> Result<()> {
    if !games.auto_record {
        return Ok(());
    }
    for game in &games.watch {
        match (Integration::of(game), game.capture_mode()) {
            (Some(Integration::League), Some(CaptureMode::Highlights | CaptureMode::FullMatch)) if !lol =>
                anyhow::bail!("{} needs League event polling for this mode. Check events.lol_poll_enabled.", game.name),
            (Some(Integration::Cs2 | Integration::Dota2), Some(CaptureMode::Highlights | CaptureMode::FullMatch)) if !gsi =>
                anyhow::bail!("{} requires a running game state listener. Check events.gsi_port and whether it is already in use.", game.name),
            _ => {}
        }
    }
    Ok(())
}

/// What the driver does with events: how bursts coalesce, and which highlights stay markers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub coalesce: Coalesce,
    pub muted: Vec<EventKind>,
    /// Per-game clip lengths (`[events.lol]`, `[events.gsi]`).
    pub lol: ClipWindow,
    pub gsi: ClipWindow,
}

impl Policy {
    pub fn new(events: &EventsSection, pre_seconds: u64) -> Result<Self> {
        Ok(Self {
            coalesce: Coalesce::for_pre_roll(pre_seconds),
            muted: events.muted_kinds()?,
            lol: events.lol.window(),
            gsi: events.gsi.window(),
        })
    }

    /// Whether this event takes a clip: a highlight that is not muted. Muting `objective` mutes every
    /// objective sub-kind; muting a sub-kind mutes only that one.
    pub fn clips(&self, event: &GameEvent) -> bool {
        event.is_highlight() && !self.muted_kind(event.kind)
    }

    fn muted_kind(&self, kind: EventKind) -> bool {
        self.muted.contains(&kind)
            || (kind.is_objective() && self.muted.contains(&EventKind::Objective))
            || (kind == EventKind::FirstTurret && self.muted.contains(&EventKind::Turret))
            || (matches!(
                kind,
                EventKind::DoubleKill
                    | EventKind::TripleKill
                    | EventKind::QuadraKill
                    | EventKind::PentaKill
            ) && self.muted.contains(&EventKind::Multikill))
    }

    /// The clip length for an event from `source`: the game's own, else the buffer's.
    pub fn window_for(&self, source: replayed_events::Source) -> ClipWindow {
        match source {
            replayed_events::Source::Lol => self.lol,
            replayed_events::Source::Gsi => self.gsi,
            replayed_events::Source::Manual
            | replayed_events::Source::RocketLeague
            | replayed_events::Source::Warcraft => ClipWindow::default(),
        }
    }
}

impl Default for EventsSection {
    /// The values `config.example.toml` ships, so a file with no `[events]` section behaves as the example does.
    fn default() -> Self {
        Self {
            lol_poll_enabled: true,
            warcraft_logs: String::new(),
            gsi_port: DEFAULT_GSI_PORT,
            gsi_ephemeral_port: false,
            mute_clips: Vec::new(),
            lol: GameClipSection::default(),
            gsi: GameClipSection::default(),
        }
    }
}

/// The event sources a front-end was configured to run, and the channel they report on.
///
/// Dropping this stops the sources: each handle joins its own thread on `Drop`, so they are held
/// here so nothing keeps polling a game or a port after the driver loop ends.
pub struct EventSources {
    /// Derived events, in the order the sources produced them.
    pub events: Receiver<GameEvent>,
    /// Kept alive (not read): dropping it stops the poller.
    pub _lol: Option<LolHandle>,
    /// The same for the GSI listener, together with the bindings it serves.
    pub _gsi: Option<GsiHandle>,
    /// What starting each source concluded, for a health readout; empty when assembled by hand.
    pub reports: Vec<SourceReport>,
}

impl EventSources {
    /// The games the GSI listener serves right now, with the live port and token.
    ///
    /// Empty when the listener is off (`events.gsi_port = 0`) or failed to start: there is
    /// then nothing serving, so there is nothing to install a `.cfg` for.
    pub fn gsi_bindings(&self) -> Vec<GsiBinding> {
        self._gsi
            .as_ref()
            .map(|handle| handle.bindings().to_vec())
            .unwrap_or_default()
    }
}

/// The running GSI listener and the bindings it serves.
///
/// The listener holds the tokens and does not hand them back out (it only answers whether a
/// candidate matches), but a caller that writes the game's own `.cfg` needs the token itself.
/// Keeping the two together is what stops the file and the listener from disagreeing.
pub struct GsiHandle {
    listener: GsiListener,
    bindings: Vec<GsiBinding>,
}

impl GsiHandle {
    /// The listener itself, for a caller that wants to stop it or ask which token it accepts.
    pub fn listener(&self) -> &GsiListener {
        &self.listener
    }

    /// The games the listener serves, with the live port and the token in force.
    pub fn bindings(&self) -> &[GsiBinding] {
        &self.bindings
    }
}

/// A game the GSI listener serves, with everything a caller needs to write the game's cfg.
///
/// The token is the one the listener accepts, and this crate writes it to disk anyway (the
/// `.cfg` in the application's own data directory carries it), so handing it to a caller that
/// writes the game's own copy is no new exposure. It is never logged, and this struct's
/// `Debug` redacts it.
#[derive(Clone, PartialEq, Eq)]
pub struct GsiBinding {
    /// "cs2" or "dota2" — the game id.
    pub game: String,
    /// The path the game posts to.
    pub path: String,
    /// The port the listener bound; the one the `.cfg` must name.
    pub port: u16,
    /// Valve's app id.
    pub app_id: u32,
    /// The token the listener accepts for this game.
    pub token: String,
}

impl GsiBinding {
    /// The game's `.cfg`, ready to install into the game's own directory.
    ///
    /// Built from the live port, the game's own path and the token in force, so the file a
    /// caller installs cannot disagree with the running listener.
    pub fn cfg(&self) -> String {
        integration_cfg_for(
            self.port,
            &self.path,
            &self.token,
            self.game == GSI_GAME_DOTA2,
        )
    }
}

impl std::fmt::Debug for GsiBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GsiBinding")
            .field("game", &self.game)
            .field("path", &self.path)
            .field("port", &self.port)
            .field("app_id", &self.app_id)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// One game the GSI listener serves, as a health readout shows it.
///
/// The port the game must post to is on the report itself
/// ([`SourceReport::gsi_port`]); this is the per-game half.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GsiGameInfo {
    /// "cs2" or "dota2" — the game id, NOT the events crate's name.
    pub game: String,
    /// The path the game posts to.
    pub path: String,
    /// Valve's app id.
    pub app_id: u32,
}

/// How a source came out of startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceState {
    Running,
    Disabled,
    Failed,
}

/// One source's startup outcome. `detail` is user-facing and never carries the GSI token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceReport {
    pub source: &'static str,
    pub state: SourceState,
    pub detail: String,
    /// The port the GSI listener actually bound, when the source is running.
    ///
    /// The live port, not the configured one: an ephemeral bind, or a configured port that
    /// could not be had, are both ways for the game and the listener to disagree.
    pub gsi_port: Option<u16>,
    /// The games the listener serves, with the port and path the game must post to.
    pub gsi_games: Vec<GsiGameInfo>,
}

/// Start whatever `[events]` asked for, best effort.
///
/// Sources are independent and none is essential (no League install, or a GSI port or token file
/// that fails). A failure is a warning naming the setting, never a reason to refuse to record;
/// the hotkey is the fallback.
pub fn start_event_sources(app_dir: &Path, events: &EventsSection) -> EventSources {
    start_sources(app_dir, events).0
}

fn start_sources(
    app_dir: &Path,
    events: &EventsSection,
) -> (EventSources, replayed_events::EventSink) {
    let (sink, events_rx) = mpsc::channel::<GameEvent>();

    let mut reports = Vec::new();
    let lol = if events.lol_poll_enabled {
        match lol::spawn(LolConfig::live_client(), sink.clone()) {
            Ok(handle) => {
                tracing::info!(
                    "League of Legends: polling {} for game events (set \
                     events.lol_poll_enabled = false to stop)",
                    handle.endpoint().url()
                );
                reports.push(SourceReport {
                    source: "League of Legends",
                    state: SourceState::Running,
                    detail: format!("polling {}", handle.endpoint().url()),
                    gsi_port: None,
                    gsi_games: Vec::new(),
                });
                Some(handle)
            }
            Err(err) => {
                tracing::warn!(
                    "events.lol_poll_enabled is set but polling could not start: {err:#}"
                );
                reports.push(SourceReport {
                    source: "League of Legends",
                    state: SourceState::Failed,
                    detail: format!("{err:#}"),
                    gsi_port: None,
                    gsi_games: Vec::new(),
                });
                None
            }
        }
    } else {
        tracing::info!("League of Legends polling is disabled (events.lol_poll_enabled = false)");
        reports.push(SourceReport {
            source: "League of Legends",
            state: SourceState::Disabled,
            detail: "events.lol_poll_enabled = false".into(),
            gsi_port: None,
            gsi_games: Vec::new(),
        });
        None
    };

    let gsi = if events.gsi_port == 0 {
        tracing::info!("the CS2 / Dota 2 listener is disabled (events.gsi_port = 0)");
        reports.push(SourceReport {
            source: "CS2 / Dota 2",
            state: SourceState::Disabled,
            detail: "events.gsi_port = 0".into(),
            gsi_port: None,
            gsi_games: Vec::new(),
        });
        None
    } else {
        match start_gsi(
            app_dir,
            events.gsi_port,
            events.gsi_ephemeral_port,
            sink.clone(),
        ) {
            Ok(handle) => {
                // The port the listener bound, which is the port the game must be told about.
                let port = handle.listener().port();
                reports.push(SourceReport {
                    source: "CS2 / Dota 2",
                    state: SourceState::Running,
                    detail: format!("listening on 127.0.0.1:{port}"),
                    gsi_port: Some(port),
                    gsi_games: handle
                        .bindings()
                        .iter()
                        .map(|binding| GsiGameInfo {
                            game: binding.game.clone(),
                            path: binding.path.clone(),
                            app_id: binding.app_id,
                        })
                        .collect(),
                });
                Some(handle)
            }
            Err(err) => {
                tracing::warn!("events.gsi_port is set but the listener could not start: {err:#}");
                reports.push(SourceReport {
                    source: "CS2 / Dota 2",
                    state: SourceState::Failed,
                    detail: format!("{err:#}"),
                    gsi_port: None,
                    gsi_games: Vec::new(),
                });
                None
            }
        }
    };

    (
        EventSources {
            events: events_rx,
            _lol: lol,
            _gsi: gsi,
            reports,
        },
        sink,
    )
}

/// The name of the file both games read, and the one this crate writes into its own data
/// directory for the user to install.
pub const GSI_CFG_NAME: &str = "gamestate_integration_replayed.cfg";

/// The game id of Counter-Strike 2, as the bindings and the reports name it.
pub const GSI_GAME_CS2: &str = "cs2";

/// The game id of Dota 2, as the bindings and the reports name it.
pub const GSI_GAME_DOTA2: &str = "dota2";

/// The token file of the installs that predate per-game tokens: one token for both games.
const LEGACY_TOKEN_FILE: &str = "gsi-token.txt";

/// One game the GSI listener serves.
struct GsiGame {
    /// The game id: the folder under `gsi/`, and the id the path is derived from.
    id: &'static str,
    /// The name the log line uses.
    name: &'static str,
    /// Valve's app id; the listener refuses a payload that says it is another game.
    app_id: u32,
    /// Whether the `.cfg` is Dota's rather than Counter-Strike's.
    dota: bool,
}

/// The two games, each with its own token and its own path.
const GSI_GAMES: [GsiGame; 2] = [
    GsiGame {
        id: GSI_GAME_CS2,
        name: "Counter-Strike 2 / CS:GO",
        app_id: CS2_APP_ID,
        dota: false,
    },
    GsiGame {
        id: GSI_GAME_DOTA2,
        name: "Dota 2",
        app_id: DOTA2_APP_ID,
        dota: true,
    },
];

/// One game, ready to be served: its path, its token and its id.
struct GameSetup {
    id: &'static str,
    name: &'static str,
    app_id: u32,
    dota: bool,
    path: String,
    token: String,
}

/// Bring up the GSI listener and write out the files the user has to install.
///
/// Never writes into a game's installation directory: it generates the files into its own data
/// directory and says where to copy them (the desktop settings button is the one user-triggered
/// installer). The tokens are persisted so the installed files keep working across runs, and
/// are never logged.
///
/// The order is the point:
///
/// 1. each game's token is read (or generated) into a file of its own;
/// 2. the listener is bound, and the port it bound is the port the game is told about;
/// 3. only then are the `.cfg` files written, each naming that live port, its own path and
///    its own token.
///
/// A `.cfg` written before the bind names a port nobody may be listening on — a taken port, or
/// an ephemeral one the OS picked — and the game posts into the void. Writing the files after
/// the bind is what makes the file and the listener agree.
fn start_gsi(
    app_dir: &Path,
    configured_port: u16,
    ephemeral: bool,
    sink: replayed_events::EventSink,
) -> Result<GsiHandle> {
    let games: Vec<GameSetup> = GSI_GAMES
        .iter()
        .map(|game| {
            Ok(GameSetup {
                id: game.id,
                name: game.name,
                app_id: game.app_id,
                dota: game.dota,
                path: game_path(game.id),
                token: per_game_token(app_dir, game.id)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;

    // Bind FIRST. The port the listener got is the port the game is told about, whether it was
    // configured, picked by the OS, or the only one left.
    let bind_port = if ephemeral { 0 } else { configured_port };
    let listener = gsi::spawn(gsi_config(bind_port, &games), sink)?;
    let live_port = listener.port();

    // Then the files the user installs: one per game, each with its own token and its own path.
    let mut bindings = Vec::new();
    for game in &games {
        let dir = app_dir.join("gsi").join(game.id);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = dir.join(GSI_CFG_NAME);
        let text = integration_cfg_for(live_port, &game.path, &game.token, game.dota);
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        tracing::info!(
            "{}: copy {} into the game's cfg directory and restart the game",
            game.name,
            path.display()
        );
        bindings.push(GsiBinding {
            game: game.id.to_string(),
            path: game.path.clone(),
            port: live_port,
            app_id: game.app_id,
            token: game.token.clone(),
        });
    }

    tracing::info!(
        "the CS2 / Dota 2 listener is up on 127.0.0.1:{live_port}; the tokens the games must \
         carry are in {}/gsi-token-<game>.txt (never logged)",
        app_dir.display()
    );
    Ok(GsiHandle { listener, bindings })
}

/// The listener's configuration: one binding per game, each with its own token and path.
///
/// The binding is what scopes a token, so a token lifted from one game's installed `.cfg` is
/// good for that game's path only.
fn gsi_config(port: u16, games: &[GameSetup]) -> GsiConfig {
    GsiConfig {
        port,
        games: games
            .iter()
            .map(|game| {
                GsiGameBinding::new(game.path.clone(), game.token.clone(), Some(game.app_id))
            })
            .collect(),
    }
}

/// The token of one game, in a file of its own.
///
/// One token per game: a token lifted from one game's installed `.cfg` must not be able to
/// forge the other game's events. The old single `gsi-token.txt` of the installs that predate this
/// is deliberately **not** carried over. Copying it into each game's file made both games hold
/// the same token, which is the exact property the split exists to remove, and a compatibility
/// path that quietly keeps a shared secret alive is a way back to the weakness. Each game gets a
/// fresh token the first time; the games' installed `.cfg` files carry the old one, so the
/// integration has to be installed again (the desktop's "Install integration"), and this logs
/// that. The old file is left where it is, unread: an older build still finds its token there.
fn per_game_token(app_dir: &Path, game: &str) -> Result<String> {
    let path = app_dir.join(format!("gsi-token-{game}.txt"));
    let legacy = app_dir.join(LEGACY_TOKEN_FILE);
    if !path.exists() && legacy.is_file() {
        tracing::warn!(
            "{game}: a new GSI token was generated instead of reusing the shared one in {}; \
             install the {game} integration again so the game carries it",
            legacy.display()
        );
    }
    gsi::load_or_create_token(&path)
}

/// Do what a derived event asks for. The only decision, highlight versus marker, is the
/// vocabulary's ([`replayed_events::EventKind::is_highlight`]).
pub fn act_on_event(recorder: &Recorder, event: GameEvent) -> Result<Option<RecordedClip>> {
    act_on_event_in(recorder, event, ClipWindow::default())
}

/// [`act_on_event`] with the clip length the event's game asked for.
pub fn act_on_event_in(
    recorder: &Recorder,
    event: GameEvent,
    window: ClipWindow,
) -> Result<Option<RecordedClip>> {
    act_on_event_at(
        recorder,
        TimedEvent {
            event,
            at_ms: recorder.media_now_ms(),
        },
        window,
    )
}

/// A derived event and the media time it arrived at.
///
/// The time is sampled when the event *arrives*, not when it is acted on. A burst is coalesced
/// before its clip is cut — up to 60% of the pre-roll, which is 18 seconds at the default
/// `pre_seconds` — and a marker stamped at the end of that wait lands that long after the
/// moment it describes. The arrival time is the only honest answer, and it is the one the
/// clip's chapter and the `events` row are written with.
#[derive(Debug, Clone)]
pub struct TimedEvent {
    /// The event itself.
    pub event: GameEvent,
    /// The recorder's media timeline position when the event arrived.
    ///
    /// The media timeline, not the wall clock: the footage is measured on it, so a marker
    /// stamped with it lands next to the clip that covers the moment.
    pub at_ms: u64,
}

/// [`act_on_event_in`] with the moment the event happened.
pub fn act_on_event_at(
    recorder: &Recorder,
    timed: TimedEvent,
    window: ClipWindow,
) -> Result<Option<RecordedClip>> {
    act_on_event_for(recorder, None, timed, window)
}

fn act_on_event_for(
    recorder: &Recorder,
    watched: Option<&Arc<WatchedGame>>,
    timed: TimedEvent,
    window: ClipWindow,
) -> Result<Option<RecordedClip>> {
    if timed.event.is_highlight() {
        let described = format!("{} {}", timed.event.source, timed.event.kind);
        recorder
            .clip_for(
                watched,
                ClipReason::GameEvent(timed.event),
                window,
                Some(timed.at_ms),
            )
            .map(|clip| {
                tracing::info!("the {described} clip is {}", clip.metadata.path.display());
                Some(clip)
            })
            .with_context(|| format!("taking a clip for a {described} event"))
    } else {
        let described = format!("{} {}", timed.event.source, timed.event.kind);
        recorder
            .note_for(watched, timed.event, Some(timed.at_ms))
            .map(|id| {
                tracing::info!("recorded the {described} marker as event #{id}");
                None
            })
            .with_context(|| format!("recording a {described} marker"))
    }
}

/// Explicit profiles narrow the global policy. Events from another game must
/// never be attached to a profiled recording, even when both sources are live.
#[derive(Debug, PartialEq, Eq)]
enum Action {
    Ignore,
    Marker,
    Clip(ClipWindow),
}

fn action(watched: Option<&WatchedGame>, policy: &Policy, event: &GameEvent) -> Action {
    // Opt-in feeds must never contribute to a different game's inherited policy.
    if (event.source == replayed_events::Source::RocketLeague
        && !watched.is_some_and(wants_rocket_league))
        || (event.source == replayed_events::Source::Warcraft
            && !watched.is_some_and(wants_warcraft))
    {
        return Action::Ignore;
    }
    if let Some(game) = watched {
        let source = Integration::of(game);
        if game.capture_mode() == Some(CaptureMode::Manual)
            || source.is_none()
            || source != Integration::source_of(event)
        {
            return Action::Ignore;
        }
    }
    if let Some(profile) = watched.and_then(|g| g.capture.as_ref()) {
        if let Some(rule) = profile
            .events
            .iter()
            .find(|r| r.kind == event.kind.as_tag())
        {
            if event.can_highlight(true) && !policy.muted_kind(event.kind) {
                return Action::Clip(ClipWindow::new(rule.pre_seconds, rule.post_seconds));
            }
        }
        return Action::Marker;
    }
    if policy.clips(event) {
        Action::Clip(policy.window_for(event.source))
    } else {
        Action::Marker
    }
}

fn current_game(recorder: &Recorder) -> Option<Arc<WatchedGame>> {
    recorder
        .commands
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .and_then(|recording| recording.watched.clone())
}

fn same_recording(a: &Option<Arc<WatchedGame>>, b: &Option<Arc<WatchedGame>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

// A matching end (or a new start replacing an incomplete match) closes the
// current command queue. Submit the last highlight before routing it.
fn closes_match(game: Option<&WatchedGame>, event: &GameEvent) -> bool {
    matches!(event.kind, EventKind::GameStart | EventKind::GameEnd)
        && game.is_some_and(|game| {
            game.capture_mode() == Some(CaptureMode::FullMatch)
                && Integration::of(game) == Integration::source_of(event)
        })
}

/// A full-match boundary goes to the supervisor before the running check:
/// the first match starts while the recorder is still armed in the lobby.
fn route_boundary(recorder: &Recorder, event: &GameEvent) -> bool {
    recorder
        .status
        .matches
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .boundary(event)
}

/// How long a burst of highlights may grow before it becomes one clip.
///
/// A pentakill is five kills in ten seconds; one clip over the settled burst replaces five
/// overlapping files. The cut happens `quiet` after the last highlight or `max` after the first,
/// whichever is sooner, and `max` stays inside the pre-roll so the first event is still buffered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Coalesce {
    /// How long without another highlight ends a burst.
    pub quiet: Duration,
    /// The longest a burst may run from its first event.
    pub max: Duration,
}

impl Coalesce {
    /// Sized from the buffer's pre-roll: a burst may run 60% of it and ends after a third of that
    /// without news (never under a second, never over six).
    pub fn for_pre_roll(pre_seconds: u64) -> Self {
        let max = Duration::from_millis(pre_seconds.saturating_mul(600));
        let quiet = (max / 3).clamp(Duration::from_secs(1), Duration::from_secs(6));
        Self {
            quiet,
            max: max.max(quiet),
        }
    }
}

/// Everything in one burst, `first` included, in arrival order. Markers arriving meanwhile are
/// collected but neither extend nor end the burst; the channel closing ends it.
///
/// Each member carries the media time it arrived at: the burst is waited out before the clip is
/// cut, and a marker stamped with the request's instant would name the end of the wait rather
/// than the moment the event happened.
///
/// `stop` ends the wait early with the burst so far. The wait can run for most of the pre-roll (18
/// seconds at the default `pre_seconds`) and the driver thread is joined when its [`EventDriver`] is
/// dropped, so a drop in the middle of a burst used to hold the application's shutdown for that long.
/// The wait is sliced into [`DRIVER_POLL`] steps so the flag is seen within one of them.
///
/// `next` is the source of events: it waits up to the given time for one and returns it already
/// stamped (see [`stamp_on_receipt`] for the caller that has only a bare channel).
fn gather_burst(
    first: TimedEvent,
    mut next: impl FnMut(Duration) -> Result<TimedEvent, RecvTimeoutError>,
    policy: &Policy,
    game: Option<&WatchedGame>,
    stop: &AtomicBool,
) -> Vec<TimedEvent> {
    let mut c = policy.coalesce;
    if game.is_some_and(|g| g.capture.is_some()) {
        // The global window can outlast a one-second per-event pre-roll.
        c.max = c.max.min(Duration::from_millis(500));
        c.quiet = c.quiet.min(Duration::from_millis(250));
    }
    let started = std::time::Instant::now();
    let mut last_highlight = started;
    let mut burst = vec![first];
    loop {
        let now = std::time::Instant::now();
        let quiet_left = c.quiet.saturating_sub(now.duration_since(last_highlight));
        let max_left = c.max.saturating_sub(now.duration_since(started));
        let wait = quiet_left.min(max_left);
        if wait.is_zero() || stop.load(Ordering::Acquire) {
            return burst;
        }
        match next(wait.min(DRIVER_POLL)) {
            Ok(timed) => {
                if matches!(action(game, policy, &timed.event), Action::Clip(_)) {
                    last_highlight = std::time::Instant::now();
                }
                burst.push(timed);
            }
            // A slice that passed quietly: the loop re-reads the clocks and the stop flag.
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return burst,
        }
    }
}

/// An event source for [`gather_burst`] over a bare channel: each event is stamped with the media
/// position at the moment it is *received here*.
///
/// For a caller that reads the channel as events arrive. The driver, which can be
/// busy coalescing or indexing a burst, stamps them as they arrive instead (see [`drive`]).
fn stamp_on_receipt<'a>(
    rx: &'a Receiver<GameEvent>,
    media_now: &'a dyn Fn() -> u64,
) -> impl Fn(Duration) -> Result<TimedEvent, RecvTimeoutError> + 'a {
    move |wait| {
        rx.recv_timeout(wait).map(|event| TimedEvent {
            event,
            at_ms: media_now(),
        })
    }
}

/// [`act_on_event`] with burst coalescing: a highlight waits for its burst to settle, then one clip
/// is cut (reason: the first highlight) and every other event is recorded as a marker. Returns the clip if one was taken.
pub fn act_on_burst(
    recorder: &Recorder,
    first: GameEvent,
    rx: &Receiver<GameEvent>,
    policy: &Policy,
) -> Result<Option<RecordedClip>> {
    act_on_burst_until(recorder, first, rx, policy, &AtomicBool::new(false))
}

/// [`act_on_burst`] that gives up waiting for the burst to settle once `stop` is set, and cuts the
/// clip from what has been gathered (see [`gather_burst`]).
pub fn act_on_burst_until(
    recorder: &Recorder,
    first: GameEvent,
    rx: &Receiver<GameEvent>,
    policy: &Policy,
    stop: &AtomicBool,
) -> Result<Option<RecordedClip>> {
    // The moment the first event arrived: the caller received it just before calling, and the
    // burst it belongs to may not be cut for another whole coalescing window.
    let first = TimedEvent {
        event: first,
        at_ms: recorder.media_now_ms(),
    };
    if route_boundary(recorder, &first.event) || !recorder.is_running() {
        return Ok(None);
    }
    let media_now = || recorder.media_now_ms();
    let recv = stamp_on_receipt(rx, &media_now);
    let game = current_game(recorder);
    let mut boundary = None;
    let next = |wait| {
        let timed = recv(wait)?;
        if closes_match(game.as_deref(), &timed.event) {
            boundary = Some(timed.event);
            return Err(RecvTimeoutError::Disconnected);
        }
        if route_boundary(recorder, &timed.event) {
            return Err(RecvTimeoutError::Timeout);
        }
        Ok(timed)
    };
    if recorder.is_armed() && game.is_none() {
        return Ok(None);
    }
    let submitted = submit_burst(recorder, &game, first, next, policy, stop, false);
    if let Some(event) = boundary {
        route_boundary(recorder, &event);
    }
    submitted?
        .map(|answer| recorder.await_clip(answer))
        .transpose()
}

type ClipAnswer = Receiver<Result<RecordedClip>>;

// Each pending splice can pin ring fragments and start another ffmpeg process.
// Bound automatic work independently of the player's hotkey and Save clip.
pub(super) const MAX_AUTO_CLIPS: usize = 8;

/// [`act_on_burst_until`] for events that were stamped when they arrived.
fn submit_burst(
    recorder: &Recorder,
    watched: &Option<Arc<WatchedGame>>,
    first: TimedEvent,
    next: impl FnMut(Duration) -> Result<TimedEvent, RecvTimeoutError>,
    policy: &Policy,
    stop: &AtomicBool,
    at_capacity: bool,
) -> Result<Option<ClipAnswer>> {
    let game = watched.as_deref();
    let mut window = match action(game, policy, &first.event) {
        Action::Ignore => return Ok(None),
        Action::Marker => {
            return recorder
                .note_for(watched.as_ref(), first.event, Some(first.at_ms))
                .map(|_| None)
                .context("recording a game-event marker")
        }
        Action::Clip(window) => window,
    };
    let mut burst = gather_burst(first, next, policy, game, stop).into_iter();
    if !same_recording(watched, &current_game(recorder)) {
        return Ok(None);
    }
    let head = burst.next().expect("a burst always holds its first event");
    // Simultaneous events (e.g. a kill and a pentakill) share one cut. Honour
    // the longest requested lead and tail among the selected event kinds.
    if game.is_some_and(|g| g.capture.is_some()) {
        for rest in burst.as_slice() {
            if let Action::Clip(also) = action(game, policy, &rest.event) {
                window.pre_seconds = window.pre_seconds.max(also.pre_seconds);
                window.post_seconds = window.post_seconds.max(also.post_seconds);
            }
        }
    }
    let result = if at_capacity {
        recorder
            .status
            .missed_highlights
            .fetch_add(1, Ordering::Relaxed);
        tracing::warn!(kind = %head.event.kind, "automatic clips at capacity, saving the marker only");
        recorder
            .note_for(watched.as_ref(), head.event, Some(head.at_ms))
            .map(|_| None)
    } else {
        recorder
            .request_clip_for(
                watched.as_ref(),
                ClipReason::GameEvent(head.event),
                window,
                Some(head.at_ms),
            )
            .map(Some)
    };
    if !at_capacity && result.is_err() {
        recorder
            .status
            .missed_highlights
            .fetch_add(1, Ordering::Relaxed);
    }
    for rest in burst {
        if action(game, policy, &rest.event) == Action::Ignore {
            continue;
        }
        // The burst needs only one clip, but every moment needs a marker.
        if let Err(err) = recorder.note_for(watched.as_ref(), rest.event, Some(rest.at_ms)) {
            tracing::warn!("a burst event could not be recorded as a marker: {err:#}");
        }
    }
    result
}

/// Called with every clip the driver takes, on the driver's thread, so the desktop shell can notify
/// the player without the recorder knowing about notifications.
pub type ClipHook = Box<dyn Fn(&RecordedClip) + Send + 'static>;

/// The thread that turns derived events into clips while a recording runs. Dropping it stops the
/// thread and then the sources.
pub struct EventDriver {
    rocket: Option<rocket_league::Handle>,
    warcraft: Option<crate::warcraft::Handle>,
    reports: Vec<SourceReport>,
    gsi_bindings: Vec<GsiBinding>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

fn wants_rocket_league(game: &WatchedGame) -> bool {
    wants_feed(game, Integration::RocketLeague)
}

fn wants_warcraft(game: &WatchedGame) -> bool {
    wants_feed(game, Integration::Warcraft)
}

fn wants_feed(game: &WatchedGame, integration: Integration) -> bool {
    Integration::of(game) == Some(integration)
        && matches!(
            game.capture_mode(),
            Some(CaptureMode::FullMatch | CaptureMode::Highlights | CaptureMode::FullSession)
        )
}

impl EventDriver {
    /// Start the sources `events` asks for and drive `recorder` from them.
    pub fn spawn(
        recorder: Arc<Recorder>,
        app_dir: &Path,
        events: &EventsSection,
        games: &GamesSection,
        policy: Policy,
        on_clip: ClipHook,
    ) -> Result<Self> {
        let (sources, sink) = start_sources(app_dir, events);
        let warcraft = events
            .warcraft_dir(games)?
            .map(|dir| crate::warcraft::spawn(dir, sink.clone()))
            .transpose()
            .context("starting the World of Warcraft log reader")?;
        let rocket = if games.auto_record && games.watch.iter().any(wants_rocket_league) {
            Some(
                rocket_league::spawn(sink)
                    .context("starting the Rocket League Stats API reader")?,
            )
        } else {
            None
        };
        require_sources(games, sources._lol.is_some(), sources._gsi.is_some())?;
        recorder
            .status
            .matches
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .reset = sources._gsi.as_ref().map(|g| g.listener().reset_handle());
        let reports = sources.reports.clone();
        // Taken before the sources move onto the driver thread: the shell that installs the
        // game's `.cfg` needs the port the listener bound and the token it accepts.
        let gsi_bindings = sources.gsi_bindings();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("replayed-events".into())
            .spawn(move || drive(&recorder, sources, &flag, &policy, &on_clip))
            .context("spawning the game-event thread")?;
        Ok(Self {
            rocket,
            warcraft,
            reports,
            gsi_bindings,
            stop,
            thread: Some(thread),
        })
    }
}

impl EventDriver {
    /// Source status for the health page. Rocket League can start after the driver.
    pub fn reports(&self) -> Vec<SourceReport> {
        let mut reports = self.reports.clone();
        if let Some(reader) = &self.rocket {
            let (state, detail) = match reader.state() {
                rocket_league::State::Waiting => (SourceState::Running, "Waiting for RocketLeague.exe"),
                rocket_league::State::Unavailable => (SourceState::Failed, "Waiting for the local Stats API on port 49123. Check TAStatsAPI.ini and restart Rocket League."),
                rocket_league::State::Connected => (SourceState::Running, "Reading the local Stats API on port 49123"),
            };
            reports.push(SourceReport {
                source: "Rocket League",
                state,
                detail: detail.into(),
                gsi_port: None,
                gsi_games: Vec::new(),
            });
        }
        if let Some(reader) = &self.warcraft {
            use crate::warcraft::State;
            let (state, detail) = match reader.state() {
                State::Waiting => (SourceState::Running, "Waiting for Wow.exe"),
                State::Unavailable => (SourceState::Failed, "Waiting for a local combat log. Check combat logging and the selected Logs folder."),
                State::Ready => (SourceState::Running, "Watching the local combat log for encounter results"),
            };
            reports.push(SourceReport {
                source: "World of Warcraft",
                state,
                detail: detail.into(),
                gsi_port: None,
                gsi_games: Vec::new(),
            });
        }
        reports
    }

    /// The games the GSI listener serves, with the live port and the token in force.
    ///
    /// The desktop shell writes the game's own `.cfg` from this: the port is the one the
    /// listener bound and the token is the one it accepts, so the file it installs cannot
    /// disagree with the running listener. Empty when the listener is off or failed to start.
    pub fn gsi_bindings(&self) -> Vec<GsiBinding> {
        self.gsi_bindings.clone()
    }
}

impl Drop for EventDriver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

const DRIVER_POLL: Duration = Duration::from_millis(250);

pub(crate) fn drive(
    recorder: &Recorder,
    sources: EventSources,
    stop: &AtomicBool,
    policy: &Policy,
    on_clip: &ClipHook,
) {
    enum Stamped {
        Event(TimedEvent, Option<Arc<WatchedGame>>),
        Flush(mpsc::Sender<()>),
    }

    // Stamp on receipt. Burst coalescing, index writes and notifications may
    // block the driver, but match boundaries must still reach the supervisor.
    let (stamped_tx, stamped) = mpsc::channel();
    std::thread::scope(|scope| {
        let EventSources {
            events,
            _lol,
            _gsi,
            reports,
        } = sources;
        scope.spawn(move || {
            while !stop.load(Ordering::Acquire) {
                match events.recv_timeout(DRIVER_POLL) {
                    Ok(event) => {
                        let game = current_game(recorder);
                        if closes_match(game.as_deref(), &event) {
                            // Wake gather_burst immediately, even when both events came
                            // from one packet. Don't wait for post-roll or let a stuck
                            // notification hold up the match supervisor indefinitely.
                            let (ready, submitted) = mpsc::channel();
                            if stamped_tx.send(Stamped::Flush(ready)).is_ok() {
                                let _ = submitted.recv_timeout(DRIVER_POLL);
                            }
                        }
                        if route_boundary(recorder, &event) || !recorder.is_running() {
                            continue;
                        }
                        if recorder.is_armed() && game.is_none() {
                            continue;
                        }
                        let at_ms = recorder.media_now_ms();
                        if stamped_tx
                            .send(Stamped::Event(TimedEvent { event, at_ms }, game))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        // The handles stay here, alive for the loop below: dropping them stops the sources.
        let _keep = (_lol, _gsi, reports);
        let mut pending = None;
        let mut clips: Vec<ClipAnswer> = Vec::new();
        loop {
            clips.retain(|answer| {
                match answer.try_recv() {
                    Ok(Ok(clip)) => {
                        on_clip(&clip);
                        return false;
                    }
                    Ok(Err(err)) => tracing::warn!("saving an automatic clip failed: {err:#}"),
                    Err(TryRecvError::Empty) => return true,
                    Err(TryRecvError::Disconnected) => {
                        tracing::warn!("the recorder stopped before saving an automatic clip")
                    }
                }
                recorder
                    .status
                    .missed_highlights
                    .fetch_add(1, Ordering::Relaxed);
                false
            });
            if stop.load(Ordering::Acquire) {
                break;
            }
            match pending
                .take()
                .map(Ok)
                .unwrap_or_else(|| stamped.recv_timeout(DRIVER_POLL))
            {
                Ok(Stamped::Flush(ready)) => {
                    let _ = ready.send(());
                }
                Ok(Stamped::Event(first, game)) => {
                    if !recorder.is_running() || !same_recording(&game, &current_game(recorder)) {
                        continue;
                    }
                    // If the game changed during the quiet period, leave the first
                    // event of the new recording for the next burst.
                    let next = |wait| match stamped.recv_timeout(wait)? {
                        Stamped::Event(timed, source) if same_recording(&game, &source) => {
                            Ok(timed)
                        }
                        other => {
                            pending = Some(other);
                            Err(RecvTimeoutError::Disconnected)
                        }
                    };
                    match submit_burst(
                        recorder,
                        &game,
                        first,
                        next,
                        policy,
                        stop,
                        clips.len() >= MAX_AUTO_CLIPS,
                    ) {
                        Ok(Some(answer)) => clips.push(answer),
                        Ok(None) => {}
                        Err(err) => {
                            tracing::warn!("the game event could not be acted on: {err:#}")
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kill() -> GameEvent {
        GameEvent::bare(
            replayed_events::Source::Lol,
            replayed_events::EventKind::Kill,
        )
    }

    /// An event with the media time it arrived at.
    fn timed(event: GameEvent, at_ms: u64) -> TimedEvent {
        TimedEvent { event, at_ms }
    }

    fn quick() -> Policy {
        Policy {
            coalesce: Coalesce {
                quiet: Duration::from_millis(60),
                max: Duration::from_millis(400),
            },
            muted: Vec::new(),
            lol: ClipWindow::default(),
            gsi: ClipWindow::default(),
        }
    }

    #[test]
    fn a_muted_highlight_does_not_take_a_clip_and_an_unknown_tag_is_an_error() {
        let events = EventsSection {
            mute_clips: vec!["objective".into()],
            ..EventsSection::default()
        };
        let policy = Policy::new(&events, 30).unwrap();
        let objective = GameEvent::bare(replayed_events::Source::Lol, EventKind::Objective);
        assert!(!policy.clips(&objective), "muted");
        assert!(policy.clips(&kill()), "an unmuted highlight still clips");
        let bad = EventsSection {
            mute_clips: vec!["kil".into()],
            ..EventsSection::default()
        };
        assert!(bad.muted_kinds().unwrap_err().to_string().contains("kil"));
    }

    #[test]
    fn muting_objective_mutes_every_sub_kind_and_a_sub_kind_mutes_only_itself() {
        let all = EventsSection {
            mute_clips: vec!["objective".into()],
            ..EventsSection::default()
        };
        let policy = Policy::new(&all, 30).unwrap();
        for kind in EventKind::ALL.into_iter().filter(|k| k.is_objective()) {
            assert!(
                !policy.clips(&GameEvent::bare(replayed_events::Source::Lol, kind)),
                "{kind}"
            );
        }
        let some = EventsSection {
            mute_clips: vec!["turret".into()],
            ..EventsSection::default()
        };
        let policy = Policy::new(&some, 30).unwrap();
        let clips = |kind| policy.clips(&GameEvent::bare(replayed_events::Source::Lol, kind));
        assert!(!clips(EventKind::Turret));
        assert!(clips(EventKind::Dragon) && clips(EventKind::Baron) && clips(EventKind::Objective));
    }

    #[test]
    fn an_inherited_policy_never_takes_another_games_markers_or_clips() {
        let games = GamesSection::default();
        let policy = quick();
        let kill = kill();
        let cs = GameEvent::new(
            replayed_events::Source::Gsi,
            EventKind::GameStart,
            serde_json::json!({"game": "cs2"}),
        );
        for g in &games.watch {
            match Integration::of(g) {
                Some(Integration::League) => {
                    assert!(matches!(action(Some(g), &policy, &kill), Action::Clip(_)))
                }
                _ => assert_eq!(action(Some(g), &policy, &kill), Action::Ignore, "{g}"),
            }
            if Integration::of(g) == Some(Integration::Cs2) {
                assert_eq!(action(Some(g), &policy, &cs), Action::Marker);
            } else {
                assert_eq!(action(Some(g), &policy, &cs), Action::Ignore);
            }
        }
        assert!(matches!(action(None, &policy, &kill), Action::Clip(_)));
    }

    #[test]
    fn profiles_require_their_source_and_an_unmuted_rule() {
        use replayed_events::process::{CaptureProfile, HighlightRule};
        let mut games = GamesSection {
            auto_record: true,
            ..Default::default()
        };
        let mut events = EventsSection::default();
        games.watch[0].capture = Some(CaptureProfile {
            mode: CaptureMode::Highlights,
            events: vec![HighlightRule {
                kind: "penta_kill".into(),
                pre_seconds: 10,
                post_seconds: 0,
            }],
        });
        for mute in ["objective", "multikill", "penta_kill"] {
            events.mute_clips = vec![mute.into()];
            assert!(events
                .validate_profiles(&games)
                .unwrap_err()
                .to_string()
                .contains("penta_kill"));
        }
        events.mute_clips = vec!["turret".into()];
        assert!(Policy::new(&events, 30)
            .unwrap()
            .muted_kind(EventKind::FirstTurret));
        events.validate_profiles(&games).unwrap();
        events.lol_poll_enabled = false;
        assert!(events.validate_profiles(&games).is_err());
        games.watch[0].capture = Some(CaptureProfile {
            mode: CaptureMode::FullMatch,
            events: vec![],
        });
        assert!(events.validate_profiles(&games).is_err());
        games.watch[0].capture = None;
        games.watch[1].capture = Some(CaptureProfile {
            mode: CaptureMode::FullMatch,
            events: vec![],
        });
        events.gsi_port = 0;
        assert!(events.validate_profiles(&games).is_err());
        games.auto_record = false;
        events.validate_profiles(&games).unwrap();
    }

    #[test]
    fn optional_full_session_rules_never_make_an_event_feed_a_start_requirement() {
        use replayed_events::process::{CaptureProfile, HighlightRule};
        for exe in ["cs2.exe", "dota2.exe", "League of Legends.exe"] {
            let mut game = if exe == "League of Legends.exe" {
                WatchedGame::by_live_client_api("Renamed", exe)
            } else {
                WatchedGame::by_process("Renamed", exe)
            };
            game.capture = Some(CaptureProfile {
                mode: CaptureMode::FullSession,
                events: vec![HighlightRule {
                    kind: "kill".into(),
                    pre_seconds: 1,
                    post_seconds: 0,
                }],
            });
            let mut games = GamesSection {
                auto_record: true,
                watch: vec![game],
                ..GamesSection::default()
            };
            let mut events = EventsSection {
                lol_poll_enabled: false,
                gsi_port: 0,
                ..EventsSection::default()
            };
            events.validate_profiles(&games).unwrap();
            require_sources(&games, false, false).unwrap();
            events.mute_clips.push("kill".into());
            assert!(events
                .validate_profiles(&games)
                .unwrap_err()
                .to_string()
                .contains("muted"));
            games.watch[0].capture.as_mut().unwrap().mode = CaptureMode::FullMatch;
            assert!(require_sources(&games, false, false).is_err());
            EventsSection::default().validate_profiles(&games).unwrap();
            events.gsi_port = DEFAULT_GSI_PORT;
            events.lol_poll_enabled = true;
            assert!(events
                .validate_profiles(&games)
                .unwrap_err()
                .to_string()
                .contains("muted"));
        }
    }

    #[test]
    fn additional_feed_markers_take_clips_only_under_the_matching_explicit_rule() {
        use replayed_events::process::{CaptureProfile, HighlightRule};
        use replayed_events::Source;
        use EventKind::{
            Demolition, GoalAssist, Headshot, KillStreak, LevelUp, RoundLost, RoundMvp, RoundWon,
            Save,
        };
        for (exe, source, tag, kinds) in [
            (
                "cs2.exe",
                Source::Gsi,
                "cs2",
                &[Headshot, RoundWon, RoundLost, RoundMvp][..],
            ),
            (
                "dota2.exe",
                Source::Gsi,
                "dota2",
                &[LevelUp, KillStreak][..],
            ),
            (
                "RocketLeague.exe",
                Source::RocketLeague,
                "rocket_league",
                &[Save, Demolition, GoalAssist][..],
            ),
            (
                "Wow.exe",
                Source::Warcraft,
                "warcraft",
                &[EventKind::BossKill, EventKind::Wipe][..],
            ),
        ] {
            for &kind in kinds {
                let mut policy = quick();
                let event = GameEvent::new(source, kind, serde_json::json!({"game":tag}));
                assert!(!policy.clips(&event));
                let mut game = WatchedGame::by_process("Renamed", exe);
                game.capture = Some(CaptureProfile {
                    mode: CaptureMode::Highlights,
                    events: vec![HighlightRule {
                        kind: kind.as_tag().into(),
                        pre_seconds: 14,
                        post_seconds: 5,
                    }],
                });
                validate_watch_list(std::slice::from_ref(&game)).unwrap();
                assert_eq!(
                    action(Some(&game), &policy, &event),
                    Action::Clip(ClipWindow::new(14, 5))
                );
                policy.muted.push(kind);
                assert_eq!(action(Some(&game), &policy, &event), Action::Marker);
                game.exe = "League of Legends.exe".into();
                assert_eq!(action(Some(&game), &policy, &event), Action::Ignore);
                assert!(validate_watch_list(&[game]).is_err());
            }
        }
    }

    #[test]
    fn encounters_require_a_profile_and_an_explicit_log_directory() {
        use replayed_events::process::CaptureProfile;
        use replayed_events::Source;
        let mut games = GamesSection {
            auto_record: true,
            watch: vec![WatchedGame::by_process("Renamed", "WoW.exe")],
            ..Default::default()
        };
        let mut events = EventsSection::default();
        let marker = GameEvent::bare(Source::Warcraft, EventKind::BossKill);
        assert_eq!(action(None, &quick(), &marker), Action::Ignore);
        assert_eq!(
            action(Some(&games.watch[0]), &quick(), &marker),
            Action::Ignore
        );
        assert!(events.warcraft_dir(&games).unwrap().is_none());
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().canonicalize().unwrap().join("Logs");
        std::fs::create_dir(&logs).unwrap();
        games.watch[0].capture = Some(CaptureProfile {
            mode: CaptureMode::FullSession,
            events: vec![],
        });
        assert!(events.warcraft_dir(&games).unwrap().is_none());
        games.watch[0].capture.as_mut().unwrap().mode = CaptureMode::FullMatch;
        assert!(events.validate_profiles(&games).is_err());
        events.warcraft_logs = logs.to_string_lossy().into_owned();
        events.validate_profiles(&games).unwrap();
        assert_eq!(events.warcraft_dir(&games).unwrap(), Some(logs.as_path()));
        assert_eq!(
            action(Some(&games.watch[0]), &quick(), &marker),
            Action::Marker
        );
        games.watch[0].capture.as_mut().unwrap().mode = CaptureMode::Manual;
        assert!(events.warcraft_dir(&games).unwrap().is_none());
        assert_eq!(
            action(Some(&games.watch[0]), &quick(), &marker),
            Action::Ignore
        );
        games.watch[0].capture.as_mut().unwrap().mode = CaptureMode::FullMatch;
        games.auto_record = false;
        assert!(events.warcraft_dir(&games).unwrap().is_none());
    }

    #[test]
    fn rocket_league_requires_a_profile_and_never_targets_another_game() {
        use replayed_events::process::{CaptureProfile, HighlightRule};
        use replayed_events::Source;
        let mut game = WatchedGame::by_process("Renamed", "RocketLeague.exe");
        let goal = GameEvent::bare(Source::RocketLeague, EventKind::Goal);
        let policy = quick();
        assert!(!wants_rocket_league(&game));
        assert_eq!(action(None, &policy, &goal), Action::Ignore);
        assert_eq!(action(Some(&game), &policy, &goal), Action::Ignore);
        game.capture = Some(CaptureProfile {
            mode: CaptureMode::Manual,
            events: vec![],
        });
        assert!(!wants_rocket_league(&game));
        game.capture = Some(CaptureProfile {
            mode: CaptureMode::Highlights,
            events: vec![
                HighlightRule {
                    kind: "goal".into(),
                    pre_seconds: 12,
                    post_seconds: 6,
                },
                HighlightRule {
                    kind: "game_end".into(),
                    pre_seconds: 5,
                    post_seconds: 0,
                },
            ],
        });
        assert!(wants_rocket_league(&game));
        assert_eq!(
            action(Some(&game), &policy, &goal),
            Action::Clip(ClipWindow::new(12, 6))
        );
        assert_eq!(action(Some(&game), &policy, &kill()), Action::Ignore);
        let interruption = GameEvent::new(
            Source::RocketLeague,
            EventKind::GameEnd,
            serde_json::json!({"game": "rocket_league", "interrupted": true}),
        );
        assert_eq!(action(Some(&game), &policy, &interruption), Action::Marker);
        game.capture.as_mut().unwrap().mode = CaptureMode::FullSession;
        validate_watch_list(std::slice::from_ref(&game)).unwrap();
        let finished = GameEvent::new(
            Source::RocketLeague,
            EventKind::GameEnd,
            serde_json::json!({"game": "rocket_league"}),
        );
        assert_eq!(
            action(Some(&game), &policy, &finished),
            Action::Clip(ClipWindow::new(5, 0))
        );
        assert_eq!(action(Some(&game), &policy, &interruption), Action::Marker);
        game.exe = "dota2.exe".into();
        assert!(!wants_rocket_league(&game));
        assert_eq!(action(Some(&game), &policy, &goal), Action::Ignore);
        assert!(validate_watch_list(&[game]).is_err());
    }

    #[test]
    fn a_busy_gsi_port_cannot_leave_match_mode_silently_unarmed() {
        use replayed_events::process::CaptureProfile;
        let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let events = EventsSection {
            gsi_port: busy.local_addr().unwrap().port(),
            lol_poll_enabled: false,
            ..Default::default()
        };
        let mut games = GamesSection {
            auto_record: true,
            ..Default::default()
        };
        games.watch[1].capture = Some(CaptureProfile {
            mode: CaptureMode::FullMatch,
            events: vec![],
        });
        events.validate_profiles(&games).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let sources = start_event_sources(dir.path(), &events);
        assert!(sources._gsi.is_none());
        let error =
            require_sources(&games, sources._lol.is_some(), sources._gsi.is_some()).unwrap_err();
        assert!(error.to_string().contains("Counter-Strike 2"));
    }

    #[test]
    fn per_game_clip_lengths_parse_and_reach_the_policy() {
        let events: EventsSection = toml::from_str(
            "lol_poll_enabled = true\ngsi_port = 0\n[lol]\npre_seconds = 25\npost_seconds = 8\n[gsi]\npre_seconds = 6\n",
        )
        .unwrap();
        let policy = Policy::new(&events, 30).unwrap();
        assert_eq!(
            policy.window_for(replayed_events::Source::Lol),
            ClipWindow::new(25, 8)
        );
        assert_eq!(
            policy.window_for(replayed_events::Source::Gsi),
            ClipWindow {
                pre_seconds: Some(6),
                post_seconds: None
            }
        );
        assert_eq!(
            policy.window_for(replayed_events::Source::Manual),
            ClipWindow::default()
        );
    }

    #[test]
    fn a_burst_of_kills_is_gathered_into_one_group() {
        let (tx, rx) = mpsc::channel();
        for _ in 0..4 {
            tx.send(kill()).unwrap();
        }
        let burst = gather_burst(
            timed(kill(), 0),
            stamp_on_receipt(&rx, &|| 0),
            &quick(),
            None,
            &AtomicBool::new(false),
        );
        assert_eq!(
            burst.len(),
            5,
            "the first plus the four that were already waiting"
        );
    }

    #[test]
    fn a_lone_event_ends_after_the_quiet_gap_and_not_the_max() {
        // With a `max` an hour away, only the quiet gap can end the burst: returning at all is
        // the proof, so no wall-clock bound is asserted (a loaded runner would flake on one).
        let mut policy = quick();
        policy.coalesce.max = Duration::from_secs(3_600);
        let (_tx, rx) = mpsc::channel::<GameEvent>();
        assert_eq!(
            gather_burst(
                timed(kill(), 0),
                stamp_on_receipt(&rx, &|| 0),
                &policy,
                None,
                &AtomicBool::new(false)
            )
            .len(),
            1
        );
    }

    #[test]
    fn a_burst_wait_ends_when_the_driver_is_stopped() {
        // Dropping the driver sets the flag and joins its thread; a wait of an hour must not hold
        // that join. The bound is generous (the wait is sliced at 250ms) so a loaded runner passes.
        let mut policy = quick();
        policy.coalesce = Coalesce {
            quiet: Duration::from_secs(3_600),
            max: Duration::from_secs(3_600),
        };
        let (_tx, rx) = mpsc::channel::<GameEvent>();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let setter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            flag.store(true, Ordering::Release);
        });
        let started = std::time::Instant::now();
        let burst = gather_burst(
            timed(kill(), 0),
            stamp_on_receipt(&rx, &|| 0),
            &policy,
            None,
            &stop,
        );
        assert_eq!(burst.len(), 1, "the burst so far is kept");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the wait did not end with the stop flag"
        );
        setter.join().unwrap();
    }

    #[test]
    fn a_continuous_stream_is_cut_at_the_max() {
        // The stream never goes quiet and never ends until the receiver is dropped, so the
        // only way `gather_burst` returns is the max cutting it. No elapsed-time bound: a
        // run-to-the-end implementation hangs here, which fails the test without a clock.
        let (tx, rx) = mpsc::channel();
        let feeder = std::thread::spawn(move || {
            while tx.send(kill()).is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let burst = gather_burst(
            timed(kill(), 0),
            stamp_on_receipt(&rx, &|| 0),
            &quick(),
            None,
            &AtomicBool::new(false),
        );
        assert!(
            burst.len() > 1,
            "the burst gathered the stream until the cut"
        );
        drop(rx);
        feeder.join().unwrap();
    }

    #[test]
    fn the_window_scales_with_the_pre_roll_and_stays_inside_it() {
        let c = Coalesce::for_pre_roll(30);
        assert_eq!(c.max, Duration::from_secs(18));
        assert_eq!(c.quiet, Duration::from_secs(6));
        let tiny = Coalesce::for_pre_roll(1);
        assert!(tiny.quiet >= Duration::from_secs(1));
        assert!(tiny.max >= tiny.quiet);
    }

    #[test]
    fn a_missing_events_section_means_the_example_values() {
        assert_eq!(
            EventsSection::default(),
            EventsSection {
                lol_poll_enabled: true,
                warcraft_logs: String::new(),
                gsi_port: 45671,
                gsi_ephemeral_port: false,
                mute_clips: Vec::new(),
                lol: GameClipSection::default(),
                gsi: GameClipSection::default(),
            }
        );
    }

    #[test]
    fn the_example_file_and_the_default_agree() {
        #[derive(Deserialize)]
        struct File {
            events: EventsSection,
        }
        let text = include_str!("../../../config.example.toml");
        let file: File = toml::from_str(text).expect("the example parses");
        assert_eq!(file.events, EventsSection::default());
    }

    /// `config.example.toml` says `gsi_port` may be omitted; the table used to refuse it as missing.
    #[test]
    fn an_events_table_may_omit_the_port_and_the_poll_switch() {
        #[derive(Deserialize)]
        struct File {
            events: EventsSection,
        }
        let file: File = toml::from_str("[events]\n").expect("an empty table parses");
        assert_eq!(file.events, EventsSection::default());
        let file: File = toml::from_str("[events]\ngsi_port = 0\n").unwrap();
        assert!(file.events.lol_poll_enabled, "the omitted switch is on");
        assert_eq!(file.events.gsi_port, 0, "a stated value is kept");
    }

    #[test]
    fn a_privileged_gsi_port_is_refused_and_zero_is_off() {
        let mut events = EventsSection::default();
        assert!(events.validate().is_ok());
        events.gsi_port = 0;
        assert!(events.validate().is_ok());
        events.gsi_port = 80;
        assert!(format!("{:#}", events.validate().unwrap_err()).contains("events.gsi_port"));
    }
}
