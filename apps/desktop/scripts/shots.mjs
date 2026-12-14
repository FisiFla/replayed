#!/usr/bin/env node
/**
 * `npm run shots` — render the built frontend headlessly and photograph it.
 *
 * WHAT THIS IS FOR
 * ----------------
 * The Rust half is tested, the frontend logic is unit-tested with vitest, and
 * `svelte-check` type-checks the
 * components — but none of that can tell you whether the clip list is legible, whether the
 * trim handles are on top of the playhead, or whether the storage panel's "this cap cannot
 * be met" verdict reads as a warning. Those are properties of pixels, so this script makes
 * pixels: it builds the frontend in `shots` mode, serves it over HTTP, loads it in headless Chromium
 * with the Tauri IPC replaced by a mock (the seam in `src/main.ts`, armed with
 * `?test-clip-source=1` plus a `globalThis.__replayedClipSource`), drives the real UI with
 * real pointer events, and writes PNGs to `<repo>/target/desktop-shots/`.
 *
 * Every PNG is then decoded (`./png-stats.mjs`) and asserted to be non-blank, and every
 * state's DOM is asserted to contain what the screenshot is supposed to show. A blank,
 * white, transparent or error-page screenshot fails the script — it does not pass quietly.
 *
 * WHAT THIS DOES NOT PROVE (say it out loud, or the screenshots will be read as more than
 * they are)
 *   * The Tauri shell. No window was opened and no webview was launched: this is Chromium
 *     loading a separate build with the test seam enabled. Window chrome, the OS title bar,
 *     `tauri.conf.json` sizing (1280x800 is imposed here), DPI scaling and the real
 *     WebKit/WebView2 engines are all unverified.
 *   * The asset protocol. The `<video>` and the thumbnails are served by a throwaway static
 *     server in this file from files it generates with ffmpeg; the real application serves
 *     them through Tauri's `asset:` protocol against a scoped path. Playback and range
 *     requests through *that* protocol are not demonstrated here.
 *   * Any Rust behaviour. Every command returns a fixture. A trim here is a mock mutating
 *     an array, not an ffmpeg stream copy.
 *
 * Pointer dragging IS exercised (`05-trim-partial`): Playwright drives real mouse input, so
 * the handle geometry and the pointer→millisecond mapping are genuinely checked. Keyboard
 * nudging of a focused handle is not.
 */

import { spawnSync } from 'node:child_process';
import { createServer } from 'node:http';
import { existsSync, mkdirSync, readFileSync, rmSync, statSync } from 'node:fs';
import { extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { pngStats } from './png-stats.mjs';

const appDir = resolve(fileURLToPath(new URL('..', import.meta.url))); // apps/desktop
const repoDir = resolve(appDir, '..', '..'); // the repository root
const shotsDir = join(repoDir, 'target', 'desktop-shots');
const mediaDir = join(shotsDir, 'media');
const browsersDir = join(shotsDir, 'browsers');
const distDir = join(shotsDir, 'dist');

/** The window the screenshots are taken at. Tauri's configured default, 1x scale. */
const VIEWPORT = { width: 1280, height: 800 };

/** Floors a real render clears by an order of magnitude; see `png-stats.mjs`. A blank pane
 * has one distinct colour, and the emptiest state this script photographs has ~550. */
const MIN_UNIQUE_COLORS = 200;
const MIN_BYTES = 8_000;
const MAX_MODAL_SHARE = 0.97;
const MAX_MEAN_LUMINANCE = 0.5;

const argv = new Set(process.argv.slice(2));
const installBrowserOnly = argv.has('--install-browser-only');
/** Set once `buildMedia` has run, because a missing ffmpeg makes the player checks advisory. */
let mediaAvailable = false;
// The browser cache lives under `target/` — gitignored, and inside the workspace, which is
// the only place this script is allowed to write.
process.env.PLAYWRIGHT_BROWSERS_PATH ||= browsersDir;

// ---------------------------------------------------------------------------------------
// reporting
// ---------------------------------------------------------------------------------------

const failures = [];
let checks = 0;

function log(line = '') {
  process.stdout.write(`${line}\n`);
}

function check(state, ok, description) {
  checks += 1;
  if (!ok) failures.push(`${state}: ${description}`);
  log(`    ${ok ? '✓' : '✗ FAIL'} ${description}`);
}

function report(state, description) {
  log(`    · ${description}`);
}

/**
 * Errors this script expects, each with the reason it cannot be avoided.
 *
 * A real trim runs ffmpeg and writes a file; the mock only mutates an array, so the clip it
 * returns names a file nothing wrote. The player for that clip is therefore black and its
 * thumbnail is missing — a gap in the *mock*, not a defect in the window. Everything else
 * is a failure.
 */
const EXPECTED_ERRORS = [
  {
    state: '06-trimmed-notice',
    pattern: /404.*\.trim-\d+-\d+\.[a-z0-9]+/i,
    why: 'the trimmed clip names the file a real ffmpeg stream copy would have written; the mock does not run ffmpeg, so that clip plays black',
  },
];

/** Split what the page reported into "explained" and "must not happen". */
function partitionErrors(state, errors) {
  const explained = [];
  const surprises = [];
  for (const error of errors) {
    const match = EXPECTED_ERRORS.find((expected) => expected.state === state && expected.pattern.test(error));
    if (match) explained.push({ error, why: match.why });
    else surprises.push(error);
  }
  return { explained, surprises };
}

// ---------------------------------------------------------------------------------------
// fixtures — the mock ClipSource's data
// ---------------------------------------------------------------------------------------

const CLIPS_DIR = 'C:\\Users\\player\\Videos\\replayed\\clips';
const THUMBS_DIR = `${CLIPS_DIR}\\thumbs`;
/** Fixed so two runs produce the same dates; the panel renders these in local time. */
const NEWEST_MS = Date.parse('2026-09-23T19:24:00Z');
const MINUTE = 60_000;
const GIB = 1024 ** 3;
const MIB = 1024 ** 2;

const CODECS = { h264: 'h264', h265: 'h265', vp8: 'vp8', vp9: 'vp9' };

/** One `ClipDto`, with the fields the fixtures do not care about filled in plausibly. */
function clip(id, file, durationMs, sizeBytes, codec, favourite, agoMs) {
  return {
    id,
    path: `${CLIPS_DIR}\\${file}`,
    started_at_ms: 12_000 + (id % 7) * 1_500,
    duration_ms: durationMs,
    size_bytes: sizeBytes,
    codec: CODECS[codec] ?? codec,
    favourite,
    created_at_ms: NEWEST_MS - agoMs,
    title: null,
    game: null,
    tags: [],
  };
}

/** The clip whose media this script actually generates; also the newest, so it is selected. */
const FEATURE_ID = 42;
const FEATURE_DURATION_MS = 12_960;

const listClips = [
  clip(FEATURE_ID, 'clip-2026-09-23_19-22-04_ace_clutch.webm', FEATURE_DURATION_MS, 1_782_336, 'vp8', true, 2 * MINUTE),
  clip(41, 'clip-2026-09-23_19-14-37_round_23_defuse.mp4', 42_300, 148_912_128, 'h264', false, 9 * MINUTE),
  clip(40, 'clip-2026-09-23_19-02-16_full_match_overtime.mp4', 4_265_000, 3_113_002_188, 'h265', false, 22 * MINUTE),
  clip(39, 'clip-2026-09-23_18-58-49_pistol_round.mp4', 12_960, 31_457_280, 'vp9', false, 25 * MINUTE),
  clip(38, 'clip-2026-09-22_23-41-02_bug_repro_scoped_shot_with_a_name_that_has_to_ellipsise_somewhere.mp4', 30_000, 87_000_000, 'h265', true, 16 * 60 * MINUTE),
  clip(37, 'clip-2026-09-22_22-07-33_last_second_whiff.mp4', 900, 780_000, 'h264', false, 17 * 60 * MINUTE),
];

/** Sum of the sizes above — computed so the panel's arithmetic and its rows agree. */
function totalBytes(clips) {
  return clips.reduce((sum, c) => sum + c.size_bytes, 0);
}

function statsFor(clips, overrides = {}) {
  const favourites = clips.filter((c) => c.favourite);
  return {
    clip_count: clips.length,
    total_bytes: totalBytes(clips),
    // Every fixture's clips are on disk; the one state that is about rows without files
    // overrides both counts.
    missing_count: 0,
    missing_sessions: 0,
    favourite_count: favourites.length,
    favourite_bytes: totalBytes(favourites),
    cap_bytes: 50 * GIB,
    max_age_days: 14,
    cap_met: true,
    over_cap_by_bytes: 0,
    planned_deletions: 0,
    bytes_after: totalBytes(clips),
    clips_dir: CLIPS_DIR,
    warnings: [],
    ...overrides,
  };
}

/**
 * The shell's background half, as `app_status` returns it: the clip hotkey, the file it was
 * read from, and the sentence that explains closing the window.
 *
 * The chord, the close hint and the failure text are the *Rust* side's own strings (see
 * `src-tauri/src/background.rs` and `crates/events/src/hotkey.rs`), which is exactly why
 * photographing them is worth doing: this is the text a user reads before pressing a key or
 * clicking the X of a window that does not quit when it closes.
 */
const APP_STATUS = {
  hotkey: { chord: 'Ctrl+F8', installed: true, error: null },
  config_path: 'C:\\Users\\player\\AppData\\Local\\replayed\\config.toml',
  config_exists: true,
  close_hint:
    'Closing this window hides replayed in the tray; recording keeps running. Quit from the ' +
    'tray menu when you are done.',
};

/**
 * The same, on a machine where the chord is already taken — the failure this feature exists
 * to make visible rather than silent. `config_exists: false` as well, so one screenshot
 * carries both facts: a dead hotkey, and no `config.toml` to change it in.
 */
const APP_STATUS_NO_HOTKEY = {
  ...APP_STATUS,
  hotkey: {
    chord: 'Ctrl+F8',
    installed: false,
    error:
      'the chord Ctrl+F8 could not be registered (RegisterHotKey failed: the hot key is ' +
      'already registered). Another application — or another replayed (the CLI and this app ' +
      'cannot both hold one chord) — already owns it. Nothing will happen when Ctrl+F8 is ' +
      'pressed. Close the other application, or set a different [hotkeys] clip in config.toml ' +
      'and restart.',
  },
  config_exists: false,
};

const EMPTY_FIXTURE = {
  clips: [],
  appStatus: APP_STATUS,
  clipsDir: CLIPS_DIR,
  thumbsDir: THUMBS_DIR,
  thumbnails: 'ok',
  nextTrimId: 43,
  trimmedAtMs: NEWEST_MS,
  stats: statsFor([]),
};

const LIST_FIXTURE = {
  clips: listClips,
  appStatus: APP_STATUS,
  clipsDir: CLIPS_DIR,
  thumbsDir: THUMBS_DIR,
  thumbnails: 'ok',
  nextTrimId: 43,
  trimmedAtMs: NEWEST_MS,
  stats: statsFor(listClips),
};

// The same library, but two favourite full-match recordings have pushed the favourites
// alone past the cap — the verdict that says no cleanup pass can help (§8.1).
const TWO_MATCHES = [
  // The newest clip stays the one this script has real media for, so the player in this
  // state is a picture rather than a 404.
  { ...listClips[0], id: 61, created_at_ms: NEWEST_MS },
  clip(60, 'clip-2026-09-23_21-10-55_ranked_match_one.mp4', 3_600_000, 26_500_000_000, 'h265', true, 2 * MINUTE),
  clip(59, 'clip-2026-09-23_20-04-12_ranked_match_two.mp4', 3_420_000, 28_500_000_000, 'h265', true, 6 * MINUTE),
  ...listClips.slice(1).map((c, i) => ({ ...c, id: 58 - i })),
];
const FAVOURITES_OVER_CAP_FIXTURE = {
  clips: TWO_MATCHES,
  clipsDir: CLIPS_DIR,
  thumbsDir: THUMBS_DIR,
  thumbnails: 'ok',
  nextTrimId: 90,
  trimmedAtMs: NEWEST_MS,
  stats: {
    ...statsFor(TWO_MATCHES),
    cap_met: false,
    // Derived, not invented: the verdict's "exceed it by …" has to agree with the
    // "favourite bytes" line above it, or the panel contradicts itself on screen.
    over_cap_by_bytes: totalBytes(TWO_MATCHES.filter((c) => c.favourite)) - 50 * GIB,
  },
};

// A state the index can be left in: it still held rows whose
// files a cleanup had deleted. The clips list filtered them out and the storage panel did
// not, so the panel read "Indexed clips 12 (0 favourite), In use 1.2 GiB" directly above
// "No clips are indexed yet". Both count the clips that are on disk now, and the rows they
// leave out are named rather than dropped.
const MISSING_FILES_FIXTURE = {
  clips: listClips.slice(0, 2),
  clipsDir: CLIPS_DIR,
  thumbsDir: THUMBS_DIR,
  thumbnails: 'ok',
  nextTrimId: 43,
  trimmedAtMs: NEWEST_MS,
  stats: statsFor(listClips.slice(0, 2), { missing_count: 9 }),
};

/**
 * A running recorder's status, exactly as `recording_status` publishes it.
 *
 * The numbers are the shape `replayed-recorder` gives (see its `RecorderStatus`): 12
 * completed one-second segments, 480 frames submitted, a rate measured over the last
 * second, and the 320 frames the pacer skipped *without* a GPU readback. `drift_ms` is
 * positive because media time lags real time on capture hardware — the reason the trigger
 * is taken from media time at all.
 */
const RECORDING_STATUS = {
  running: true,
  frames: 480,
  segments: 12,
  bytes: 41_943_040,
  span_ms: 12_000,
  dropped: 0,
  dropped_audio: 0, dropped_app_audio: 0, app_audio: false, game_audio_silent: false, app_audio_silent: false, missed_highlights: 0,
  skipped: 320,
  fps: 29.83,
  configured_fps: 30,
  effective_fps: 30,
  drift_ms: 1_258,
  clips: 1,
  pending_clips: 1,
  saving_session: false,
  error: null,
};

/**
 * The clip `clip_now` returns: the engine's own metadata plus the row it was indexed as.
 *
 * The path is Windows-shaped because that is the machine this application ships to; the id
 * is 43, which is in the thumbnail set this script generates, so the row the list gains has
 * a real picture in it.
 */
const NEW_CLIP = {
  id: 43,
  path: `${CLIPS_DIR}\\clip-2026-09-23_19-31-02_saved_from_the_window.mp4`,
  duration_ms: 12_021,
  size_bytes: 26_624,
  codec: 'h264_nvenc',
  started_at_ms: 42_000,
};

/** The library, with a recorder running and a clip ready to be taken. */
const RECORDING_FIXTURE = {
  ...LIST_FIXTURE,
  recording: { ...RECORDING_STATUS, app_audio: true, missed_highlights: 1 },
  clipNow: NEW_CLIP,
};

/** The same library, but the clip hotkey could not be registered. */
const NO_HOTKEY_FIXTURE = {
  ...LIST_FIXTURE,
  appStatus: APP_STATUS_NO_HOTKEY,
};

/** No ffmpeg: the placeholder thumbnails, the error banner and `warnings[]` all at once. */
const NO_FFMPEG_FIXTURE = {
  ...LIST_FIXTURE,
  thumbnails: 'placeholder',
  stats: {
    ...statsFor(listClips),
    planned_deletions: 2,
    bytes_after: totalBytes(listClips) - 300_000_000,
    warnings: ['ffmpeg was not found'],
  },
  warning: 'ffmpeg was not found',
};

/**
 * Two sessions for the review UI: a finished full-session recording with markers, and a
 * buffer-mode session with no saved end time and no current recorder.
 *
 * The clips are the first two of the list fixture, so their thumbnails are generated media
 * rather than 404s, and the bookmark points at the clip the hotkey press wrote.
 */
const SESSION_SESSIONS = [
  {
    id: 7,
    game: 'Dota 2',
    mode: 'session',
    started_at_ms: NEWEST_MS - 125 * MINUTE,
    ended_at_ms: NEWEST_MS - 63 * MINUTE,
    final_path: 'C:\\Users\\player\\AppData\\Local\\replayed\\sessions-out\\session-7.mp4',
    size_bytes: 2_254_000_000,
    favourite: false,
    scratch_dir: 'C:\\Users\\player\\AppData\\Local\\replayed\\sessions\\session-7',
    duration_ms: 3_723_000,
  },
  {
    id: 8,
    game: null,
    mode: 'buffer',
    started_at_ms: NEWEST_MS - 20 * MINUTE,
    ended_at_ms: null,
    final_path: null,
    size_bytes: 41_943_040,
    favourite: false,
    scratch_dir: 'C:\\Users\\player\\AppData\\Local\\replayed\\sessions\\session-8',
    duration_ms: 0,
  },
];
const SESSION_EVENTS = {
  7: [
    { id: 11, kind: 'round_start', offset_ms: 0, payload: null, clip_id: null },
    { id: 12, kind: 'death', offset_ms: 184_000, payload: '{"mentees":["axe"]}', clip_id: null },
    { id: 13, kind: 'bookmark', offset_ms: 402_000, payload: null, clip_id: 42 },
  ],
};

/** The library as the settings states see it: clips, plus armed-but-idle watching. */
const SETTINGS_FIXTURE = {
  ...LIST_FIXTURE,
  recording: {
    running: false,
    frames: 0,
    segments: 0,
    bytes: 0,
    span_ms: 0,
    dropped: 0,
    dropped_audio: 0, dropped_app_audio: 0, app_audio: false, game_audio_silent: false, app_audio_silent: false, missed_highlights: 0,
    skipped: 0,
    fps: 0,
    configured_fps: 0,
    effective_fps: 0,
    drift_ms: 0,
    clips: 0,
    error: null,
    watching_games: false,
    matched_game: null,
    recorder_mode: 'buffer',
    pending_clips: 0,
    saving_session: false,
    mic_enabled: false,
  },
  settings: {
    fps: 30,
    output_size: '',
    mic_enabled: false, mic_force_mono: false,
    save_session: false,
    auto_record: false,
    clip_hotkey: 'Ctrl+F8',
    toggle_recording_hotkey: '', bookmark_hotkey: '', screenshot_hotkey: '',
    start_with_system: false, watch_on_launch: false, warcraft_logs_enabled: false, clip_notifications: true, event_notifications: false,
    watch_games: [
      { name: 'League of Legends', exe: 'League of Legends.exe', signal: 'live_client_api' },
      { name: 'Counter-Strike 2', exe: 'cs2.exe', signal: 'process' },
      { name: 'Dota 2', exe: 'dota2.exe', signal: 'process' },
    ],
    defaulted: ['encode.output_size'],
    config_exists: true,
  },
};
/** The library as the session-review states see it: two clips, two sessions. */
const SESSION_FIXTURE = {
  clips: listClips.slice(0, 2),
  sessions: SESSION_SESSIONS,
  sessionEvents: SESSION_EVENTS,
  appStatus: APP_STATUS,
  clipsDir: CLIPS_DIR,
  thumbsDir: THUMBS_DIR,
  thumbnails: 'ok',
  nextTrimId: 43,
  trimmedAtMs: NEWEST_MS,
  stats: statsFor(listClips.slice(0, 2)),
};

/**
 * A library after months of play: thirty clips and ten sessions. The sidebar has to stay
 * usable — both lists scroll inside their own space, and the storage panel stays reachable
 * instead of being pushed below the fold.
 */
const LONG_CLIPS = Array.from({ length: 30 }, (_, i) => {
  const id = 200 + i;
  const long = i === 7;
  // The newest row is selected on load, so its file has to be one the mock's static
  // server can actually play — otherwise the player 404s and the state fails on noise.
  const file =
    i === 0
      ? 'clip-2026-09-23_19-22-04_ace_clutch.webm'
      : long
        ? 'clip-2026-08-02_17-11-53_ranked_overtime_loss_with_a_name_that_keeps_going_and_going.mp4'
        : `clip-2026-09-${String(23 - (i % 9)).padStart(2, '0')}_19-${String(i % 60).padStart(2, '0')}-00_play_${i}.mp4`;
  return clip(
    id,
    file,
    5_000 + i * 1_000,
    50_000_000 + i * 10_000_000,
    ['h264', 'h265', 'vp8', 'vp9'][i % 4],
    i % 5 === 0,
    i * 37 * MINUTE,
  );
});
const LONG_SESSIONS = Array.from({ length: 10 }, (_, i) => {
  const running = i === 9;
  return {
    id: 300 + i,
    game: i % 3 === 0 ? null : ['Dota 2', 'Counter-Strike 2'][i % 2],
    mode: i % 4 === 0 ? 'buffer' : 'session',
    started_at_ms: NEWEST_MS - (i + 1) * 5 * 60 * MINUTE,
    ended_at_ms: running ? null : NEWEST_MS - i * 5 * 60 * MINUTE,
    final_path: running || i % 4 === 0 ? null : `C:\\Users\\player\\AppData\\Local\\replayed\\sessions-out\\session-${300 + i}.mp4`,
    size_bytes: 500_000_000 + i * 100_000_000,
    favourite: i === 2,
    scratch_dir: `C:\\Users\\player\\AppData\\Local\\replayed\\sessions\\session-${300 + i}`,
    duration_ms: running ? 0 : 3_000_000 + i * 60_000,
  };
});
const LONG_FIXTURE = {
  clips: LONG_CLIPS,
  sessions: LONG_SESSIONS,
  sessionEvents: {},
  appStatus: APP_STATUS,
  clipsDir: CLIPS_DIR,
  thumbsDir: THUMBS_DIR,
  thumbnails: 'ok',
  nextTrimId: 400,
  trimmedAtMs: NEWEST_MS,
  stats: statsFor(LONG_CLIPS),
};

/**
 * The mock: an implementation of `ClipSource` that lives entirely in the page.
 *
 * It is serialised into the browser by `page.addInitScript`, so it may not close over
 * anything here — the fixture argument is all it gets. The mutation methods are real
 * mutations of the in-page array, so the UI's refresh-after-mutate path is exercised too.
 */
function installMockSource(fixture) {
  const clips = fixture.clips.map((c) => ({ ...c }));
  const sessions = (fixture.sessions ?? []).map((s) => ({ ...s }));
  const eventsBySession = fixture.sessionEvents ?? {};
  // The recorder's status is state, not a constant: `save_clip` bumps the clip counter and
  // a stop flips `running`, exactly as the engine's own counters would.
  let recording = {
    running: false,
    frames: 0,
    segments: 0,
    bytes: 0,
    span_ms: 0,
    dropped: 0,
    dropped_audio: 0, dropped_app_audio: 0, app_audio: false, game_audio_silent: false, app_audio_silent: false, missed_highlights: 0,
    skipped: 0,
    fps: 0,
    configured_fps: 0,
    effective_fps: 0,
    drift_ms: 0,
    clips: 0,
    error: null,
    watching_games: false,
    matched_game: null,
    recorder_mode: 'buffer',
    pending_clips: 0,
    saving_session: false,
    mic_enabled: false,
    ...(fixture.recording ?? {}),
  };
  // The effective settings, mutated by `updateSettings` the way the file would be.
  // (The install scope forbids closing over module constants, so the default clips
  // directory comes from the fixture's own stats, which every fixture carries.)
  const defaultClipsDir = (fixture.stats ?? {}).clips_dir ?? '';
  // The encoder settings, mutated by `updateEncoderSettings` the same way. The values are
  // the shipped defaults, so the settings view photographs a real configuration rather than
  // a row of blanks.
  let encoderSettings = {
    vendor: 'auto',
    codec: 'h264',
    bitrate_kbps: 20000,
    fps: 60,
    output_size: '',
    adapt_fps: true,
    zero_copy: null,
    rate_control: 'cbr',
    preset: '',
    audio_bitrate_kbps: 192,
    ...(fixture.encoderSettings ?? {}),
  };
  // What the backend would use: NVENC, chosen because it is the fastest encoder this
  // machine has. The capabilities are the chosen encoder's own, which is what the panel
  // filters its choices by.
  const encoderStatus = {
    requested_vendor: 'auto',
    selected_vendor: 'nvenc',
    selected_codec: 'h264',
    capabilities: {
      rate_control_modes: ['cbr', 'vbr', 'quality'],
      presets: ['p1', 'p2', 'p3', 'p4', 'p5', 'p6', 'p7'],
      supports_scaling: true,
      max_bitrate_kbps: 100000,
    },
    message: 'NVENC was chosen: it is the fastest encoder this machine has.',
    ...(fixture.encoderStatus ?? {}),
  };
  const settings = {
    clips_dir: '',
    clips_dir_resolved: defaultClipsDir,
    fps: 60,
    output_size: '',
    mic_enabled: false, mic_force_mono: false,
    mic_device: '',
    output_device: '', application_audio: '', game_audio: 'app', audio_enabled: true,
    save_session: false,
    clip_hotkey: 'Ctrl+F8',
    toggle_recording_hotkey: '', bookmark_hotkey: '', screenshot_hotkey: '',
    start_with_system: false, watch_on_launch: false, warcraft_logs_enabled: false, clip_notifications: true, event_notifications: false,
    bitrate_kbps: 20000,
    quality: 'balanced',
    capture_monitor: 0,
    capture_window: '',
    auto_record: false,
    watch_games: [
      { name: 'League of Legends', exe: 'League of Legends.exe', signal: 'live_client_api' },
      { name: 'Counter-Strike 2', exe: 'cs2.exe', signal: 'process' },
      { name: 'Dota 2', exe: 'dota2.exe', signal: 'process' },
    ],
    defaulted: [],
    config_exists: true,
    config_path: 'C:\\Users\\player\\replayed\\config.toml',
    ...(fixture.settings ?? {}),
  };
  const find = (id) => clips.find((c) => c.id === id);
  const notFound = (id) => ({ code: 'clip_not_found', message: `clip #${id} is not in the index` });
  const basename = (p) => String(p).split(/[\\/]/).pop() ?? '';

  let overlay = null;
  let transfer = null;
  globalThis.__replayedClipSource = {
    async overlayOptions() {
      return { displays: ['Display 1 · 3840×2160 (primary)', 'Display 2 · 1920×1080'], active: overlay };
    },
    async setOverlay(placement) { overlay = placement; },
    async dashboardInfo() {
      return { controls: overlay?.controls ?? false, run_id: null, clip_bytes: 0,
        clip_limit_bytes: 100_000_000_000, sources: 0, failed_sources: 0 };
    },
    async dashboardAction() { throw new Error('The review harness cannot submit a recording action.'); },
    async cameraOverlayReady() { throw new Error('The review harness cannot use the camera.'); },
    async cameraOverlayLost() { throw new Error('The review harness has no camera stream.'); },
    async listClips() {
      return clips.map((c) => ({ ...c }));
    },
    async storageStats() {
      return { ...fixture.stats, warnings: [...fixture.stats.warnings] };
    },
    async listMissing() {
      return [
        { kind: 'clip', id: 21, stamp_ms: 21, name: 'clip-2026-09-03-19-27.mp4', size_bytes: 97310312 },
        { kind: 'session', id: 4, stamp_ms: 81, name: 'session-4.mp4', size_bytes: 1634230171 },
      ];
    },
    async reconnectRecording(item) {
      globalThis.__reconnectItem = item;
      return false;
    },
    async importClip() { return null; },
    async transferLibrary(operation, id, progress) {
      if (!fixture.transfer || operation !== 'backup') return null;
      progress([1_500_000, 3_000_000]);
      return new Promise((resolve) => { transfer = { id, resolve }; });
    },
    async cancelTransfer(id) {
      if (transfer?.id !== id) throw new Error('Unrecognised transfer.');
      transfer.resolve(null);
      transfer = null;
    },
    async protectProjectSources(sources) {
      for (const [id, stamp] of sources) {
        const target = find(id);
        if (!target || target.created_at_ms !== stamp || target.trashed_at_ms) throw notFound(id);
      }
      for (const [id] of sources) find(id).favourite = true;
    },
    async setFavourite(id, createdAtMs, favourite) {
      const target = find(id);
      if (!target || target.created_at_ms !== createdAtMs) throw notFound(id);
      target.favourite = favourite;
      return { ...target };
    },
    async setClipTitle(id, createdAtMs, title) {
      const target = find(id);
      if (!target || target.created_at_ms !== createdAtMs) throw notFound(id);
      // A blank title clears it, exactly as the store does.
      const trimmed = String(title ?? '').trim();
      target.title = trimmed === '' ? null : trimmed;
      return { ...target };
    },
    async setClipTags(id, createdAtMs, tags) {
      const target = find(id);
      if (!target || target.created_at_ms !== createdAtMs) throw notFound(id);
      target.tags = [...tags];
      return { ...target };
    },
    async copyClipToClipboard(id, createdAtMs) {
      // A fixture cannot put a file on the system clipboard, and must not pretend to: the
      // window shows nothing of its own afterwards, so an empty promise is the honest answer.
      const target = find(id);
      if (!target || target.created_at_ms !== createdAtMs) throw notFound(id);
    },
    async revealClip(id, createdAtMs) {
      // Likewise: there is no file manager behind this harness, and opening one would
      // take the screenshot run outside the browser.
      const target = find(id);
      if (!target || target.created_at_ms !== createdAtMs) throw notFound(id);
    },
    async dragClipOut(id, createdAtMs) {
      // A native drag needs a real window and a real file; the harness has neither.
      const target = find(id);
      if (!target || target.created_at_ms !== createdAtMs) throw notFound(id);
    },
    async trimClip(id, createdAtMs, startMs, endMs) {
      const source = find(id);
      if (!source || source.created_at_ms !== createdAtMs) throw notFound(id);
      if (!Number.isFinite(startMs) || !Number.isFinite(endMs) || endMs <= startMs) {
        throw { code: 'invalid_range', message: 'The selection is empty.' };
      }
      const asked = endMs - startMs;
      // A stream copy cuts where the stream allows: the file comes out slightly short of
      // what was asked for, which is what the notice text has to report.
      const written = {
        ...source,
        id: fixture.nextTrimId,
        path: `${fixture.clipsDir}\\${basename(source.path).replace(/\.[^.]+$/, '')}.trim-${startMs}-${endMs}.webm`,
        duration_ms: asked - 240,
        size_bytes: Math.round((source.size_bytes * asked) / Math.max(1, source.duration_ms)),
        favourite: false,
        created_at_ms: fixture.trimmedAtMs,
      };
      fixture.nextTrimId += 1;
      clips.unshift(written);
      return { ...written };
    },
    async thumbnail(id, atMs) {
      if (fixture.thumbnails === 'placeholder') {
        throw { code: 'ffmpeg_unavailable', message: fixture.warning };
      }
      return {
        clip_id: id,
        // A Windows path, as the Rust side would return, run through `assetUrl` below.
        path: `${fixture.thumbsDir}\\thumb-${id}.png`,
        at_ms: atMs,
        cached: true,
      };
    },
    async setClipTrashed(id, createdAtMs, trashed) {
      const row = find(id);
      if (!row || row.created_at_ms !== createdAtMs) throw notFound(id);
      row.trashed_at_ms = trashed ? fixture.trimmedAtMs : null;
    },
    async updateCollection(sources, name, add) {
      for (const [id, stamp] of sources) {
        const row = find(id);
        if (!row || row.created_at_ms !== stamp) throw notFound(id);
        const names = new Set(row.collections ?? []);
        if (add) names.add(name);
        else names.delete(name);
        row.collections = [...names];
      }
    },
    async renderSequence(cuts, framing, id) {
      globalThis.__renderedProject = { cuts, framing };
      return new Promise((resolve) => { transfer = { id, resolve }; });
    },
    async assembleSequence(cuts) {
      globalThis.__lastSequence = cuts;
      const base = find(cuts[0]?.id);
      if (!base) throw notFound(cuts[0]?.id);
      const written = { ...base, id: fixture.nextTrimId++, title: 'Edited sequence',
        tags: ['sequence'], collections: [], favourite: false,
        duration_ms: cuts.reduce((total, cut) => total + cut.end_ms - cut.start_ms, 0) };
      clips.unshift(written);
      return { ...written };
    },
    async deleteClip(id, createdAtMs) {
      const index = clips.findIndex((c) => c.id === id && c.created_at_ms === createdAtMs && c.trashed_at_ms != null);
      const [removed] = index >= 0 ? clips.splice(index, 1) : [];
      return {
        id,
        row_deleted: index >= 0,
        file_removed: index >= 0,
        orphaned_path: null,
        already_missing: false,
        bytes_reclaimed: removed ? removed.size_bytes : 0,
        thumbnails_removed: removed ? 1 : 0,
      };
    },
    // Combining and the export presets: the harness has no ffmpeg, so a combine answers the
    // clip it would have produced (an in-memory row over the two source files) and an export
    // answers a path that does not exist yet. Both are the shapes the window reads, which is
    // what these screenshots are for; the media work is `crates/media`'s tests.
    async combineClips(refs) {
      const sources = refs.map(([id, stamp]) => {
        const clip = find(id);
        if (!clip || clip.created_at_ms !== stamp) throw notFound(id);
        return clip;
      });
      if (sources.length < 2) {
        throw { code: 'invalid_input', message: 'combining needs at least two different clips' };
      }
      const written = {
        ...sources[0],
        id: fixture.nextTrimId,
        path: `${fixture.clipsDir}\\combine-${fixture.trimmedAtMs}.mp4`,
        duration_ms: sources.reduce((sum, clip) => sum + clip.duration_ms, 0),
        size_bytes: sources.reduce((sum, clip) => sum + clip.size_bytes, 0),
        favourite: false,
        title: null,
        created_at_ms: fixture.trimmedAtMs,
      };
      fixture.nextTrimId += 1;
      clips.unshift(written);
      return { ...written };
    },
    async clipAudioLayout(id) {
      if (!find(id)) throw notFound(id);
      return fixture.audioLayout ?? 'separate';
    },
    async exportClip(id, createdAtMs, preset, audio, video) {
      globalThis.__lastExport = { id, preset, audio, video };
      if (!['original', 'discord', 'vertical', 'gif'].includes(preset)) {
        throw { code: 'invalid_input', message: `${preset} is not an export preset` };
      }
      const source = find(id);
      if (!source) throw notFound(id);
      const ext = preset === 'gif' ? 'gif' : 'mp4';
      const stem = basename(source.path).replace(/\.[^.]+$/, '');
      return {
        preset,
        path: `${fixture.clipsDir}\\${stem}-${preset === 'discord' ? '720p' : preset}.${ext}`,
        size_bytes: Math.round(source.size_bytes / 3),
        duration_ms: Math.round(source.duration_ms * 100 / (video?.speed ?? 100)),
      };
    },
    async pruneMissing() {
      // The fixture's phantom rows are exactly the ones the storage panel was told about:
      // they are not in `clips`, which is the whole point of the `missingfiles` scenario (the
      // two views count the same set). Removing them leaves every on-disk row alone.
      const stats = fixture.stats ?? {};
      return {
        clips_removed: stats.missing_count ?? 0,
        sessions_removed: stats.missing_sessions ?? 0,
        thumbnails_removed: 0,
        sessions_refused: 0,
        rows_already_gone: 0,
        failed: 0,
      };
    },
    // Sessions: the review UI the `d356b9b` feature added after this mock was written —
    // without these, `refresh()` rejects and every state photographs an error banner.
    async listSessions() {
      return sessions.map((s) => ({ ...s }));
    },
    async sessionDetail(id) {
      const session = sessions.find((s) => s.id === id);
      if (!session) throw { code: 'session_not_found', message: `no session with id ${id} is in the index` };
      return { ...session };
    },
    async sessionEvents(id) {
      return [...(eventsBySession[id] ?? [])];
    },
    // No fixture game splits into matches; an empty answer is what an untagged session returns.
    async sessionMatches() {
      return [];
    },
    async sessionVideo(sessionId, startedAtMs) {
      if (!sessions.some((row) => row.id === sessionId && row.started_at_ms === startedAtMs && row.final_path)) {
        throw new Error('Unrecognised session.');
      }
      return clips[0].path;
    },
    async sessionFrame() {
      const canvas = document.createElement('canvas');
      canvas.width = 640;
      canvas.height = 360;
      const ctx = canvas.getContext('2d');
      ctx.fillStyle = '#141826';
      ctx.fillRect(0, 0, canvas.width, canvas.height);
      ctx.fillStyle = '#c9e2ff';
      ctx.font = 'bold 24px sans-serif';
      ctx.textAlign = 'center';
      ctx.fillText('ROUND WON', 320, 180);
      const frame = await new Promise((resolve) => canvas.toBlob(resolve, 'image/jpeg'));
      return frame.arrayBuffer();
    },
    async sampleVisual(id, startedAtMs, atMs, region) {
      return { region, width: 8, height: 4, pixels: Array.from({ length: 32 }, (_, i) => (i % 3) * 112) };
    },
    async scanVisual(id, startedAtMs, jobId, templates, threshold, cooldownMs, progress) {
      progress(100);
      return [{ template_index: 0, offset_ms: 12500, confidence: 96 }];
    },
    async cancelVisual() {},
    async editMarkers(sessionId, startedAtMs, additions, removeIds) {
      const events = (eventsBySession[sessionId] ?? []).filter((e) => !removeIds.includes(e.id));
      for (const mark of additions) {
        const payload = mark.confidence === null ? { source: 'replayed_review' }
          : { source: 'replayed_visual', confidence: mark.confidence };
        events.push({ id: 10000 + events.length, ...mark, clip_id: null, payload: JSON.stringify(payload) });
      }
      eventsBySession[sessionId] = events.sort((a, b) => a.offset_ms - b.offset_ms);
      return additions.length + removeIds.length;
    },
    async extractHighlights(sessionId, startedAtMs, matchIndex, kinds, beforeSecs, afterSecs) {
      globalThis.__lastReel = { sessionId, matchIndex, kinds, beforeSecs, afterSecs };
      // The fixture uses disjoint windows and no match filter. Real cuts are tested in Rust.
      const count = eventsBySession[sessionId].filter((e) => kinds.includes(e.kind)).length;
      const written = { ...clips[0], id: fixture.nextTrimId++, tags: ['highlights'],
        path: `${fixture.clipsDir}\\highlights.mp4`, duration_ms: count * (beforeSecs + afterSecs) * 1000 };
      clips.unshift(written);
      return { ...written };
    },
    async extractMatch(sessionId, startedAtMs, matchIndex) {
      if (!sessions.some((s) => s.id === sessionId && s.started_at_ms === startedAtMs)) throw new Error('Unrecognised session.');
      // The fixture has no matches — `sessionMatches` above returns an empty list — so
      // there is nothing to cut, and the backend's answer is the honest one.
      throw { code: 'match_not_found', message: `session ${sessionId} has no match ${matchIndex}` };
    },
    async setSessionFavourite(id, startedAtMs, favourite) {
      const session = sessions.find((s) => s.id === id && s.started_at_ms === startedAtMs);
      if (!session) throw { code: 'session_not_found', message: `no session with id ${id} is in the index` };
      session.favourite = favourite;
      return { ...session };
    },
    async deleteSession(id, startedAtMs) {
      const index = sessions.findIndex((s) => s.id === id && s.started_at_ms === startedAtMs);
      const [removed] = index >= 0 ? sessions.splice(index, 1) : [];
      return {
        id,
        row_deleted: index >= 0,
        scratch_removed: index >= 0,
        final_file_removed: index >= 0 && removed.final_path !== null,
        bytes_reclaimed: removed ? removed.size_bytes : 0,
        orphaned: [],
      };
    },
    async extractClip(sessionId, startedAtMs, startMs, endMs) {
      const session = sessions.find((s) => s.id === sessionId && s.started_at_ms === startedAtMs);
      if (!session) throw { code: 'session_not_found', message: `no session with id ${sessionId} is in the index` };
      if (session.ended_at_ms === null || session.final_path === null) {
        throw { code: 'invalid_input', message: `session #${sessionId} has no finished file to cut from` };
      }
      if (!Number.isFinite(startMs) || !Number.isFinite(endMs) || endMs <= startMs) {
        throw { code: 'invalid_range', message: 'The selection is empty.' };
      }
      const written = {
        id: fixture.nextTrimId,
        path: `${fixture.clipsDir}\\${basename(session.final_path).replace(/\.[^.]+$/, '')}.extract-${startMs}-${endMs}.mp4`,
        started_at_ms: startMs,
        duration_ms: endMs - startMs,
        size_bytes: 12_000_000,
        codec: 'h264',
        favourite: false,
        created_at_ms: fixture.trimmedAtMs,
      };
      fixture.nextTrimId += 1;
      clips.unshift(written);
      return { ...written };
    },
    async health() {
      return {
        recorder_state: recording.running ? 'recording' : 'idle',
        recorder_error: null,
        encoder: 'h264_nvenc',
        ffmpeg_available: true,
        disk: { path: fixture.clipsDir, free_bytes: 200 * 1024 ** 3, total_bytes: 931 * 1024 ** 3 },
        event_sources: [],
        recent_errors: [],
        log_path: 'C:\\Users\\player\\AppData\\Local\\replayed\\logs\\replayed.log',
      };
    },
    async gsiTargets() {
      return [
        { game: 'cs2', label: 'Counter-Strike 2', install_dir: null, installed: false },
        { game: 'dota2', label: 'Dota 2', install_dir: null, installed: false },
      ];
    },
    async installGsiCfg(game) {
      return { game, path: 'unused in the harness', replaced: false };
    },
    async logFromFrontend() {
      return;
    },
    async startScreenRecording(desktopAudio) {
      if (recording.running || recording.watching_games || typeof desktopAudio !== 'boolean') {
        throw new Error('Invalid one-off recording.');
      }
      recording = { ...recording, running: true, saving_session: true, recorder_mode: 'session', mic_enabled: false };
      return { ...recording };
    },
    async startRecording() {
      // Nothing here starts a capture — a fixture cannot, and must not: the real
      // `start_recording` opens a session on the display. The state it would move to is
      // what this returns.
      recording = fixture.recordingAfterStart ?? {
        ...recording,
        running: !settings.auto_record,
        watching_games: settings.auto_record,
        saving_session: !settings.auto_record && settings.save_session,
      };
      return { ...recording };
    },
    async stopRecording() {
      recording = { ...recording, running: false, watching_games: false, saving_session: false, pending_clips: 0 };
      return { ...recording };
    },
    async recordingStatus() {
      return { ...recording };
    },
    // Read once, when the window opens: the chord is registered at startup and the config
    // path does not move while the process runs.
    async appStatus() {
      return { ...fixture.appStatus, hotkey: { ...fixture.appStatus.hotkey } };
    },
    async listAudioDevices() {
      const long = 'Speakers (Realtek High Definition Audio(R) with a very long vendor name)';
      return {
        inputs: [{ id: 'mic-1', name: 'Microphone (USB Audio Device with an equally long name)', is_default: true }],
        outputs: [{ id: 'out-1', name: long, is_default: true }],
      };
    },
    async exportSetup() { return 'replayed-settings.json'; },
    async previewSetup() {
      return {
        version: 1, fps: 60, output_size: '1920x1080', quality: 'high',
        clip_hotkey: 'Ctrl+F8', toggle_recording_hotkey: '', bookmark_hotkey: 'Ctrl+F10', screenshot_hotkey: '',
        watch_games: [
          { name: 'League of Legends', exe: 'League of Legends.exe', signal: 'live_client_api' },
          { name: 'Rocket League', exe: 'RocketLeague.exe', signal: 'process',
            capture: { mode: 'highlights', events: [{ kind: 'goal', pre_seconds: 10, post_seconds: 5 }] } },
        ],
      };
    },
    async getSettings() {
      return {
        ...settings,
        watch_games: settings.watch_games.map((game) => ({ ...game })),
        defaulted: [...settings.defaulted],
      };
    },
    async updateSettings(update) {
      // Mirror the backend's contract: validation first (a rejection writes nothing),
      // then the merge, then the restart verdict for a running recorder.
      if (update.fps !== undefined && !(Number.isInteger(update.fps) && update.fps >= 1 && update.fps <= 240)) {
        throw { code: 'invalid_input', message: `encode.fps is ${update.fps}, but the capture rate must be between 1 and 240` };
      }
      const before = { ...settings };
      const applied = [];
      if (update.quality !== undefined) {
        const bitrate = { low: 8000, balanced: 20000, high: 40000 }[update.quality];
        if (!Number.isInteger(bitrate)) throw { code: 'invalid_input', message: 'Unknown quality preset' };
        settings.quality = update.quality;
        settings.bitrate_kbps = bitrate;
        applied.push('encode.bitrate_kbps');
      }
      for (const [field, key] of [['clips_dir', 'storage.clips_dir'], ['fps', 'encode.fps'], ['output_size', 'encode.output_size'], ['mic_enabled', 'mic.enabled'], ['mic_force_mono', 'mic.force_mono'], ['save_session', 'recorder.save_session'], ['auto_record', 'games.auto_record'], ['warcraft_logs_enabled', 'events.warcraft_logs'], ['start_with_system', 'app.start_with_system'], ['watch_on_launch', 'app.watch_on_launch'], ['clip_notifications', 'app.clip_notifications'], ['event_notifications', 'app.event_notifications'], ['clip_hotkey', 'hotkeys.clip'],
        ['toggle_recording_hotkey', 'hotkeys.toggle_recording'], ['bookmark_hotkey', 'hotkeys.bookmark'],
        ['screenshot_hotkey', 'hotkeys.screenshot'], ['watch_games', 'games.watch']]) {
        if (update[field] !== undefined) {
          settings[field] = update[field];
          applied.push(key);
        }
      }
      if (settings.clips_dir === '') {
        settings.clips_dir_resolved = defaultClipsDir;
      } else {
        settings.clips_dir_resolved = settings.clips_dir;
      }
      const engineChanged = [];
      if (update.fps !== undefined && settings.fps !== before.fps) engineChanged.push('encode.fps');
      if (settings.bitrate_kbps !== before.bitrate_kbps) engineChanged.push('encode.bitrate_kbps');
      if (update.output_size !== undefined && settings.output_size !== before.output_size) {
        engineChanged.push('encode.output_size');
      }
      if (update.mic_enabled !== undefined && settings.mic_enabled !== before.mic_enabled) {
        engineChanged.push('mic.enabled');
      }
      if (update.mic_force_mono !== undefined && settings.mic_force_mono !== before.mic_force_mono) {
        engineChanged.push('mic.force_mono');
      }
      if (update.auto_record !== undefined && settings.auto_record !== before.auto_record) {
        engineChanged.push('games.auto_record');
      }
      if (update.save_session !== undefined && settings.save_session !== before.save_session) {
        engineChanged.push('recorder.save_session');
      }
      if (update.watch_games !== undefined) {
        // Compared by value, as the backend does: the panel sends the list only when it differs.
        const a = JSON.stringify(update.watch_games);
        const b = JSON.stringify(before.watch_games);
        if (a !== b) engineChanged.push('games.watch');
      }
      const restartRequired = (recording.running || recording.watching_games) && engineChanged.length > 0;
      return {
        settings: await this.getSettings(),
        applied,
        restart_required: restartRequired,
        restart_reason: restartRequired
          ? `a recording is running: ${engineChanged.join(', ')} takes effect when the next recording starts`
          : null,
        // The harness is not Windows either: the file is saved and the registry is untouched,
        // which is exactly the sentence the real backend produces off Windows.
        hotkey:
          update.clip_hotkey === undefined
            ? null
            : `the clip hotkey is saved as ${update.clip_hotkey}; Ctrl+F8 stays in force until replayed restarts`,
        autostart:
          update.start_with_system === undefined
            ? null
            : {
                applied: false,
                detail: `[app] start_with_system is a Windows feature; this build targets ${process.platform} and has nothing to register`,
              },
      };
    },
    async screenshotNow() {
      const written = {
        ...clips[0],
        id: fixture.nextTrimId,
        kind: 'screenshot',
        path: `${fixture.clipsDir}\\screenshot-${fixture.trimmedAtMs}.png`,
        duration_ms: 0,
        codec: 'png',
        size_bytes: 240_000,
        favourite: false,
        title: null,
        created_at_ms: fixture.trimmedAtMs,
      };
      fixture.nextTrimId += 1;
      clips.unshift(written);
      return { ...written };
    },
    async openDataDir() {
      // No file manager behind the harness; the command's real job is to spawn one.
      return undefined;
    },
    async chooseGameExe() { return 'RocketLeague.exe'; },
    async chooseClipsDir() {
      // The backend runs the native picker; there is no OS dialog behind this harness, so
      // the pick is dismissed. The panel treats that as "no directory" and leaves its
      // draft alone, which is what the panel's own contract says a cancelled picker does.
      throw { code: 'cancelled', message: 'the folder picker was dismissed' };
    },
    // The encoder section's three commands. The settings are state, like the panel's
    // other settings: `updateEncoderSettings` writes them the way the backend does.
    async encoderSettings() {
      return { ...encoderSettings };
    },
    async encoderStatus() {
      return { ...encoderStatus, capabilities: { ...encoderStatus.capabilities } };
    },
    async updateEncoderSettings(settings) {
      encoderSettings = { ...encoderSettings, ...settings };
      return { ...encoderSettings };
    },
    // The displays this machine has, and the one the capture is pointed at. The fixture
    // machine has a single 60 Hz screen, so the framerate picker has one display's rate to
    // be made against.
    async captureDisplays() {
      return {
        displays: [{ index: 0, width: 1920, height: 1080, refresh_hz: 60 }],
        selected: 0,
      };
    },
    // The diagnostics export. A harness cannot put anything on the system clipboard, but
    // it can answer with the report the backend would have assembled — which is what the
    // panel shows the user.
    async copyDiagnostics() {
      return {
        version: '0.2.0',
        platform: 'windows 11 x86_64',
        generated_at: '2026-09-23T19:24:00Z',
        config: '[encode]\nvendor = "auto"\ncodec = "h264"\nbitrate_kbps = 20000\nfps = 60',
        problems: ['ffmpeg was not found on PATH'],
        log_tail: 'INFO the recorder started\nWARN the encoder was asked for 60 fps and can hold 45',
      };
    },
    async clipNow() {
      const written = { ...fixture.clipNow };
      // The engine writes the file and indexes it, so the list gains a row — which is what
      // makes the window's refresh-after-mutate path visible in the screenshot.
      clips.unshift({
        id: written.id,
        path: written.path,
        started_at_ms: written.started_at_ms,
        duration_ms: written.duration_ms,
        size_bytes: written.size_bytes,
        codec: written.codec,
        favourite: false,
        created_at_ms: fixture.trimmedAtMs,
        title: null,
        game: null,
        tags: [],
      });
      recording = { ...recording, clips: recording.clips + 1, pending_clips: 0 };
      return { ...written };
    },
    // Where Tauri would hand back an `asset:` URL, this hands back the static server's.
    assetUrl: (path) => `/media/${basename(path)}`,
  };
}

// ---------------------------------------------------------------------------------------
// ffmpeg fixtures — a real video, so the player and the thumbnails are real pictures
// ---------------------------------------------------------------------------------------

function hasFfmpeg() {
  return spawnSync('ffmpeg', ['-version'], { stdio: 'ignore' }).status === 0;
}

function ffmpeg(args) {
  const run = spawnSync('ffmpeg', ['-hide_banner', '-v', 'error', '-y', ...args], {
    stdio: 'inherit',
  });
  if (run.status !== 0) throw new Error(`ffmpeg ${args.join(' ')} failed`);
}

const FEATURE_MEDIA = 'clip-2026-09-23_19-22-04_ace_clutch.webm';

/**
 * Generate the media the mock serves.
 *
 * `testsrc` is chosen for a reason: it draws a burnt-in frame counter and a moving pattern,
 * so a screenshot of the player at 5.1s is visibly *that frame* rather than a black
 * rectangle that could equally be a broken element.
 *
 * Without ffmpeg on PATH the script still runs — the player stays black and the list shows
 * placeholders — and says so loudly, because a screenshot of a failed load must not be
 * mistaken for a design decision.
 */
function buildMedia() {
  if (!hasFfmpeg()) {
    log('  ! ffmpeg is not on PATH: no media or thumbnails will be generated.');
    log('    The player will render black and the list will show placeholders.');
    return false;
  }

  mkdirSync(mediaDir, { recursive: true });
  const video = join(mediaDir, FEATURE_MEDIA);
  if (!existsSync(video)) {
    log(`  generating ${FEATURE_MEDIA} (13s VP8, 640x360, burnt-in frame counter)`);
    ffmpeg([
      '-f', 'lavfi',
      '-i', `testsrc=size=640x360:rate=25:duration=13`,
      '-c:v', 'libvpx',
      '-b:v', '600k',
      '-pix_fmt', 'yuv420p',
      '-an',
      video,
    ]);
  }

  const inset = join(mediaDir, 'inset.webm');
  if (!existsSync(inset)) {
    ffmpeg([
      '-f', 'lavfi', '-i', 'testsrc2=size=320x180:rate=25:duration=2',
      '-c:v', 'libvpx', '-pix_fmt', 'yuv420p', '-an', inset,
    ]);
  }

  // One still per clip id in every fixture, taken from the same source at a different
  // offset so no two rows show the same picture. The trimmed clip's id is included because
  // `06-trimmed-notice` asks the mock for a thumbnail for the row the trim just created.
  const ids = new Set([
    ...listClips.map((c) => c.id),
    ...TWO_MATCHES.map((c) => c.id),
    ...LONG_CLIPS.map((c) => c.id),
    LIST_FIXTURE.nextTrimId,
  ]);
  for (const id of ids) {
    const still = join(mediaDir, `thumb-${id}.png`);
    if (existsSync(still)) continue;
    ffmpeg([
      '-f', 'lavfi',
      '-i', `testsrc=size=128x72:rate=1:duration=1`,
      '-vf', `select='eq(n\\,0)'`,
      '-frames:v', '1',
      still,
    ]);
  }
  log(`  media ready: ${FEATURE_MEDIA} + ${ids.size} thumbnails in target/desktop-shots/media`);
  return true;
}

// ---------------------------------------------------------------------------------------
// a throwaway static server for dist/ (with Range support, so <video> can seek)
// ---------------------------------------------------------------------------------------

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.map': 'application/json; charset=utf-8',
  '.png': 'image/png',
  '.webm': 'video/webm',
  '.mp4': 'video/mp4',
  '.json': 'application/json; charset=utf-8',
};

function startServer() {
  const server = createServer((request, response) => {
    const url = new URL(request.url, 'http://127.0.0.1');
    if (url.pathname === '/favicon.ico') {
      response.writeHead(204).end();
      return;
    }

    const wantsMedia = url.pathname.startsWith('/media/');
    const relative = wantsMedia ? url.pathname.slice('/media/'.length) : url.pathname.slice(1);
    const root = wantsMedia ? mediaDir : distDir;
    const file = resolve(root, relative === '' ? 'index.html' : relative);

    if (!file.startsWith(root) || !existsSync(file) || statSync(file).isDirectory()) {
      response.writeHead(404, { 'content-type': 'text/plain' }).end(`not found: ${url.pathname}`);
      return;
    }

    const type = MIME[extname(file)] ?? 'application/octet-stream';
    const body = readFileSync(file);
    const range = /^bytes=(\d*)-(\d*)$/.exec(request.headers.range ?? '');

    if (range) {
      const start = range[1] === '' ? undefined : Number(range[1]);
      const end = range[2] === '' ? undefined : Number(range[2]);
      const from = start ?? Math.max(0, body.length - (end ?? 0));
      const to = Math.min(end ?? body.length - 1, body.length - 1);
      response.writeHead(206, {
        'content-type': type,
        'content-range': `bytes ${from}-${to}/${body.length}`,
        'accept-ranges': 'bytes',
        'content-length': to - from + 1,
      });
      response.end(body.subarray(from, to + 1));
      return;
    }

    response.writeHead(200, {
      'content-type': type,
      'content-length': body.length,
      'accept-ranges': 'bytes',
    });
    response.end(body);
  });

  return new Promise((ok) => {
    server.listen(0, '127.0.0.1', () => ok({ server, port: server.address().port }));
  });
}

// ---------------------------------------------------------------------------------------
// audits: DOM geometry, colour contrast
// ---------------------------------------------------------------------------------------

/**
 * Everything the timeline paints, in page coordinates.
 *
 * The grab bar of a handle is its `::before` — a real painted rectangle that can be measured
 * through `getComputedStyle(el, '::before')`. That matters: the handle *button* is a 14px
 * hit area that deliberately overflows the track, so measuring the button would hide the one
 * defect worth catching at the ends of the trim range, which is a bar half outside the
 * track.
 */
async function timelineGeometry(page) {
  return page.evaluate(() => {
    const rectOf = (el) => {
      const r = el.getBoundingClientRect();
      return { left: r.left, right: r.right, top: r.top, bottom: r.bottom, width: r.width, height: r.height };
    };
    const track = document.querySelector('.track');
    if (!track) return null;

    const handleOf = (el) => {
      const r = rectOf(el);
      const style = getComputedStyle(el, '::before');
      const offset = parseFloat(style.left) || 0;
      const width = parseFloat(style.width) || 0;
      return {
        label: el.getAttribute('aria-label'),
        value: Number(el.getAttribute('aria-valuenow')),
        disabled: el.disabled,
        box: r,
        bar: { left: r.left + offset, right: r.left + offset + width, width },
        barColor: style.backgroundColor,
      };
    };

    const playhead = document.querySelector('.playhead');
    const selection = document.querySelector('.selection');
    return {
      viewport: { width: window.innerWidth, height: window.innerHeight },
      track: rectOf(track),
      handles: [...document.querySelectorAll('.handle')].map(handleOf),
      playhead: playhead
        ? { ...rectOf(playhead), color: getComputedStyle(playhead).backgroundColor }
        : null,
      selection: selection
        ? { ...rectOf(selection), color: getComputedStyle(selection).backgroundColor }
        : null,
      trackBackground: getComputedStyle(track).backgroundColor,
      trackGradient: getComputedStyle(track).backgroundImage,
    };
  });
}

/** Contrast ratios for the text that has to be readable on this dark surface. */
async function contrastAudit(page, labels) {
  return page.evaluate((labelMap) => {
    const parse = (value) => {
      const match = /rgba?\(([^)]+)\)/.exec(value ?? '');
      if (!match) return null;
      const parts = match[1].split(/[,\s/]+/).filter((p) => p !== '').map(Number);
      if (parts.length < 3 || parts.some((n) => Number.isNaN(n))) return null;
      return { r: parts[0], g: parts[1], b: parts[2], a: parts.length > 3 ? parts[3] : 1 };
    };
    // What actually paints behind the text: every translucent layer composited down to
    // the first opaque one. Reading only the nearest layer with alpha > 0 would grade a
    // 7%-tint verdict as white-on-amber, when the eye sees near-white on near-black.
    const effectiveBackground = (el) => {
      const paints = [];
      for (let node = el; node; node = node.parentElement) {
        const style = getComputedStyle(node);
        // background-image paints above background-color, so within one node the image
        // comes later in paint order.
        const gradient = /gradient\(([^)]+)\)/.exec(style.backgroundImage ?? '');
        if (gradient) {
          const stop = parse(gradient[1]);
          if (stop) paints.push(stop);
        }
        const flat = parse(style.backgroundColor);
        if (flat && flat.a > 0) paints.push(flat);
      }
      // Collected leaf-first; composite root-first over transparency.
      let out = { r: 0, g: 0, b: 0, a: 0 };
      for (let i = paints.length - 1; i >= 0; i--) {
        const layer = paints[i];
        const a = layer.a ?? 1;
        out = {
          r: layer.r * a + out.r * (1 - a),
          g: layer.g * a + out.g * (1 - a),
          b: layer.b * a + out.b * (1 - a),
          a: a + out.a * (1 - a),
        };
      }
      return out.a <= 0 ? { r: 255, g: 255, b: 255, a: 1 } : out;
    };
    const luminance = ({ r, g, b }) => {
      const channel = (v) => {
        const c = v / 255;
        return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
      };
      return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
    };
    const ratio = (a, b) => {
      const la = luminance(a);
      const lb = luminance(b);
      return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
    };

    const out = [];
    for (const [selector, label] of Object.entries(labelMap)) {
      const el = document.querySelector(selector);
      if (!el) {
        out.push({ selector, label, missing: true });
        continue;
      }
      const style = getComputedStyle(el);
      const foreground = parse(style.color) ?? { r: 0, g: 0, b: 0, a: 1 };
      const background = effectiveBackground(el);
      const size = parseFloat(style.fontSize);
      const weight = Number(style.fontWeight) || 400;
      const large = size >= 24 || (size >= 18.66 && weight >= 700);
      out.push({
        selector,
        label,
        foreground: `rgb(${foreground.r}, ${foreground.g}, ${foreground.b})`,
        background: `rgb(${background.r}, ${background.g}, ${background.b})`,
        fontSize: size,
        ratio: Number(ratio(foreground, background).toFixed(2)),
        threshold: large ? 3 : 4.5,
        text: (el.textContent ?? '').trim().slice(0, 48),
      });
    }
    return out;
  }, labels);
}

/** The page's own layout arithmetic: anything overflowing, scrolled or zero-sized. */
async function layoutAudit(page) {
  return page.evaluate(() => {
    const rect = (selector) => {
      const el = document.querySelector(selector);
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return { top: r.top, bottom: r.bottom, left: r.left, right: r.right, height: r.height, width: r.width };
    };
    const scroller = (selector) => {
      const el = document.querySelector(selector);
      if (!el) return null;
      return {
        clientHeight: el.clientHeight,
        scrollHeight: el.scrollHeight,
        clientWidth: el.clientWidth,
        scrollWidth: el.scrollWidth,
        scrollsVertically: el.scrollHeight > el.clientHeight + 1,
        scrollsHorizontally: el.scrollWidth > el.clientWidth + 1,
      };
    };
    return {
      viewport: { width: window.innerWidth, height: window.innerHeight },
      document: {
        scrollWidth: document.documentElement.scrollWidth,
        scrollHeight: document.documentElement.scrollHeight,
      },
      // Every region is addressed by its `data-region` hook, never by a layout class, so a
      // view can be restyled without this audit (or any state below) noticing. A region is
      // `null` while its view is not the open one.
      rail: rect('[data-region=rail]'),
      view: rect('.view'),
      viewScroll: scroller('.view'),
      clipList: scroller('[data-region=clip-grid] ul'),
      sessionList: scroller('[data-region=session-list] ul'),
      sessionPage: rect('[data-region=session-page]'),
      // `.storage`, not `.panel`: the view's root is the storage panel, and this audit is
      // about its arithmetic.
      storage: rect('[data-region=storage] .storage'),
      storageScroll: scroller('[data-region=storage] .storage'),
      recorder: rect('[data-region=recorder]'),
      timeline: rect('.timeline'),
      track: rect('.track'),
      player: rect('.player'),
      trimSection: rect('[data-region=clip-page] .panel.trim'),
      trimButton: rect('[data-region=clip-page] .panel.trim button.primary'),
    };
  });
}

const insideViewport = (r, viewport) =>
  r !== null && r.top >= -0.5 && r.bottom <= viewport.height + 0.5 && r.left >= -0.5 && r.right <= viewport.width + 0.5;

// ---------------------------------------------------------------------------------------
// the states
// ---------------------------------------------------------------------------------------

const DETAIL_GROUP = 'detail';
const featureName = 'clip-2026-09-23_19-22-04_ace_clutch.webm';

/** Where a fraction of the track lands, in client coordinates. */
const xAt = (track, fraction) => track.left + track.width * fraction;

/** Rail label → the `data-region` its view carries. */
const VIEW_REGIONS = {
  Library: 'library',
  Sessions: 'sessions',
  Storage: 'storage',
  Health: 'health',
  Settings: 'settings',
};

/** Open a rail destination the way a user does: click its item, wait for its view. */
async function showView(page, label) {
  await page.locator('[data-region=rail]').getByRole('button', { name: label }).click();
  await page.locator(`[data-region=${VIEW_REGIONS[label]}]`).waitFor({ state: 'visible' });
}

/** From the library, open the first (newest) clip's page. */
async function openFirstClip(page) {
  await showView(page, 'Library');
  await page.locator('[data-region=clip-grid] button.row').first().click();
  await page.locator('[data-region=clip-page]').waitFor({ state: 'visible' });
}

/** The clip page's Back button, to the library. */
async function backToLibrary(page) {
  await page.locator('[data-region=clip-page]').getByRole('button', { name: 'Library' }).click();
  await page.locator('[data-region=library]').waitFor({ state: 'visible' });
}

const states = [
  {
    name: '00-no-tauri-ipc',
    title: 'the production default: no seam, no Tauri runtime',
    group: 'nomock',
    url: '/',
    note: 'the two halves of the seam are absent, so `main.ts` mounts with its default `tauriIpc`',
    async verify(page) {
      const banner = page.locator('.banner.error');
      await banner.waitFor({ state: 'visible', timeout: 10_000 });
      check(this.name, true, 'an error banner (role=alert) is shown after `invoke` fails');
      check(this.name, (await page.locator('.banner.error').getAttribute('role')) === 'alert', 'the banner carries role=alert');
      const text = (await banner.textContent()) ?? '';
      report(this.name, `banner text: ${JSON.stringify(text.replace(/\s+/g, ' ').trim().slice(0, 110))}`);
      check(this.name, /Error\./.test(text), 'the banner names the failure');
      check(
        this.name,
        await page.getByRole('heading', { name: 'Nothing recorded yet' }).isVisible(),
        'the clip list is empty rather than absent',
      );
      // The rail is the app's frame: it is there even when every command failed.
      check(this.name, await page.locator('[data-region=rail]').isVisible(), 'the navigation rail is still rendered');
      await showView(page, 'Storage');
      check(
        this.name,
        (await page.locator('[data-region=storage] .storage').count()) === 0,
        'no storage panel: `storage_stats` failed too, and the panel is not invented',
      );
      await showView(page, 'Library');
      // The recorder panel is structural (it is where recording is driven the moment the
      // IPC answers), and with no status it says so rather than showing invented numbers.
      const recorder = page.locator('[data-region=recorder]');
      check(this.name, await recorder.isVisible(), 'the recorder bar is still rendered');
      check(
        this.name,
        ((await recorder.locator('.badge').textContent()) ?? '').trim() === 'not recording',
        'and reports that nothing is recording',
      );
    },
  },
  {
    name: '01-empty',
    title: 'empty state: nothing indexed yet',
    group: 'empty',
    fixture: EMPTY_FIXTURE,
    async verify(page) {
      const checklist = page.locator('[data-region=first-run-checklist]');
      check(
        this.name,
        (await checklist.getByText('Press Start recording').isVisible()) &&
          (await checklist.getByText('Save clip', { exact: true }).isVisible()),
        'the list explains how to record a clip',
      );
      check(
        this.name,
        (await page.locator('[data-region=library] .view-head').getByText('0 items', { exact: true }).count()) === 1,
        'the library header counts zero',
      );
      await showView(page, 'Sessions');
      check(this.name, (await page.getByText('0 indexed').count()) === 1, 'and so does the sessions header');
      check(
        this.name,
        await page.getByText('Select a session to see its markers').isVisible(),
        'the sessions detail pane says what to do instead of showing a blank pane',
      );
      await showView(page, 'Storage');
      // Storage is a full view, not a disclosure: the numbers and the arithmetic are both on
      // screen the moment the view opens.
      check(
        this.name,
        await page.locator('.storage .figures').getByText('0 B / 50 GiB').isVisible(),
        'the storage header carries the numbers',
      );
      check(this.name, await page.locator('.storage dl').isVisible(), 'and the arithmetic is on screen with them');
      check(this.name, await page.getByText('50 GiB').first().isVisible(), 'the storage panel names the cap');
      // The default view is the library; the screenshot is of it.
      await showView(page, 'Library');
    },
  },
  {
    name: '02-clip-list',
    title: 'clip list: six clips, varied durations, sizes and codecs',
    group: 'list',
    fixture: LIST_FIXTURE,
    async verify(page) {
      const names = await page.locator('.name').allTextContents();
      check(this.name, names.length === 6, `six rows are rendered (${names.length})`);
      check(
        this.name,
        names[0] === featureName,
        'the newest clip is first',
      );
      check(
        this.name,
        (await page.locator('.row[aria-current="true"]').count()) === 0,
        'no row is marked as selected: the library is a list, a clip opens on its own page',
      );
      const pressed = await page.locator('[data-region=clip-grid] .star').evaluateAll((els) =>
        els.map((el) => el.getAttribute('aria-pressed')),
      );
      check(this.name, pressed.filter((p) => p === 'true').length === 2, 'two rows are favourited');
      check(this.name, pressed.filter((p) => p === 'false').length === 4, 'four rows are not');
      const body = (await page.locator('[data-region=clip-grid] ul').textContent()) ?? '';
      for (const expected of ['1:11:05.0', '0:00.9', '142 MiB', '2.9 GiB']) {
        check(this.name, body.includes(expected), `the list shows ${expected}`);
      }

      await waitForThumbnails(page, 6);
      const images = await page.locator('.thumb').evaluateAll((els) =>
        els.map((el) => ({ tag: el.tagName, width: el.naturalWidth ?? 0 })),
      );
      const real = images.filter((i) => i.tag === 'IMG' && i.width > 0).length;
      if (mediaAvailable) {
        check(this.name, real === 6, `six thumbnails decoded to real pixels (${real}); none is a broken image`);
      } else {
        report(this.name, `ffmpeg was missing, so ${real} of ${images.length} thumbnails decoded`);
      }

      const layout = await layoutAudit(page);
      check(
        this.name,
        layout.document.scrollWidth <= layout.viewport.width,
        `the library does not overflow horizontally (${layout.document.scrollWidth} of ${layout.viewport.width})`,
      );
      if (layout.clipList.scrollsVertically) {
        report(this.name, `the clip list scrolls (${layout.clipList.scrollHeight}px of rows in ${layout.clipList.clientHeight}px)`);
      }

      // Opening the newest clip: its page, and its favourite button agrees with its row.
      await openFirstClip(page);
      check(
        this.name,
        (await page.locator('[data-region=clip-page] .star').getAttribute('aria-pressed')) === 'true',
        "the clip page's favourite button agrees with the row it was opened from",
      );
      check(
        this.name,
        (await page.locator('[data-region=rail]').getByRole('button', { name: 'Library' }).getAttribute('aria-current')) === 'page',
        'the clip page lights the Library item on the rail',
      );
      await backToLibrary(page);
      check(this.name, (await page.locator('[data-region=clip-grid] .name').count()) === 6, 'Back returns to the full list');
      const columns = () =>
        page.locator('[data-region=clip-grid] ul').evaluate((el) => getComputedStyle(el).gridTemplateColumns.split(' ').length);
      check(this.name, (await columns()) === 5, `the grid has five columns at 1280 (${await columns()})`);
      // Keyboard path: the card's menu opens from the keyboard, Escape closes it and returns focus.
      const more = page.locator('[data-region=clip-grid] .more').first();
      await more.focus();
      await page.keyboard.press('Enter');
      check(this.name, (await page.getByRole('menuitem', { name: 'Show in folder' }).count()) === 1, 'the card menu opens from the keyboard');
      await page.keyboard.press('Escape');
      check(this.name, (await page.locator('[role=menu]').count()) === 0, 'Escape closes the card menu');
      check(this.name, await more.evaluate((el) => el === document.activeElement), 'and focus returns to the menu button');
      await page.setViewportSize({ width: 940, height: 600 });
      await page.waitForTimeout(150);
      check(this.name, (await columns()) === 3, `the grid has three columns at 940 (${await columns()})`);
      await page.setViewportSize({ width: 1280, height: 800 });
      await page.waitForTimeout(150);
      // The library at rest is where the heading, count, name and metadata labels live.
      await auditContrast(page, this.name);
    },
  },
  {
    name: '03-detail-full-range',
    title: 'clip detail: player, timeline, playhead and both handles at the full range',
    group: DETAIL_GROUP,
    fixture: LIST_FIXTURE,
    async verify(page, context) {
      await waitForThumbnails(page, 6);
      await openFirstClip(page);
      await waitForMedia(page);
      check(this.name, await page.getByRole('heading', { name: featureName }).isVisible(), 'the detail header names the clip');
      const chips = await page.locator('.facts .chip').allTextContents();
      check(this.name, chips.length === 4, `four fact chips are rendered (${chips.join(' | ')})`);

      const geometry = await timelineGeometry(page);
      context.geometry = geometry;
      check(this.name, geometry !== null, 'the timeline is in the DOM');
      check(this.name, geometry.handles.length === 2, 'two trim handles exist');
      check(
        this.name,
        geometry.handles[0]?.value === 0 && geometry.handles[1]?.value === FEATURE_DURATION_MS,
        `the range starts as the whole clip (${geometry.handles[0]?.value} → ${geometry.handles[1]?.value} of ${FEATURE_DURATION_MS}ms)`,
      );
      check(
        this.name,
        geometry.handles.every((h) => !h.disabled),
        'both handles are enabled',
      );
      check(
        this.name,
        geometry.handles.every((h) => h.bar.width >= 3.5 && h.bar.width <= 4.5),
        `both grab bars are painted 4px wide (${geometry.handles.map((h) => h.bar.width).join(', ')})`,
      );
      check(
        this.name,
        geometry.handles.every((h) => h.barColor !== 'rgba(0, 0, 0, 0)'),
        `both grab bars have a colour, not transparent (${geometry.handles.map((h) => h.barColor).join(', ')})`,
      );
      check(
        this.name,
        geometry.handles.every((h) => h.bar.left < geometry.track.right && h.bar.right > geometry.track.left),
        'both grab bars overlap the track rather than sitting outside it',
      );
      // 1.5px of tolerance: the handles are positioned against the track's *padding* box,
      // so a bar at 0% overhangs the track's own 1px border. Anything larger is a bar that
      // is genuinely half outside the track.
      for (const handle of geometry.handles) {
        const overhang = Math.max(geometry.track.left - handle.bar.left, handle.bar.right - geometry.track.right);
        check(
          this.name,
          overhang <= 1.5,
          `the ${handle.label} grab bar is inside the track (overhang ${overhang.toFixed(1)}px; ` +
            `bar ${handle.bar.left.toFixed(1)}..${handle.bar.right.toFixed(1)} of track ${geometry.track.left.toFixed(1)}..${geometry.track.right.toFixed(1)})`,
        );
      }
      check(
        this.name,
        geometry.playhead !== null && geometry.playhead.height > geometry.track.height * 0.8,
        `the playhead is painted at full track height (${geometry.playhead?.height.toFixed(1)}px of ${geometry.track.height.toFixed(1)}px)`,
      );
      const startGap = geometry.playhead && geometry.handles[0]
        ? Math.abs(geometry.handles[0].box.left + geometry.handles[0].box.width / 2 - (geometry.playhead.left + geometry.playhead.width / 2))
        : null;
      report(this.name, `playhead centre is ${startGap.toFixed(1)}px from the trim-start handle at position 0`);
      check(
        this.name,
        insideViewport(geometry.track, geometry.viewport),
        `the track is fully inside the window (top ${geometry.track.top.toFixed(0)}, bottom ${geometry.track.bottom.toFixed(0)})`,
      );

      const media = await page.locator('video').evaluate((el) => ({
        videoWidth: el.videoWidth,
        videoHeight: el.videoHeight,
        readyState: el.readyState,
        controls: el.controls,
        rect: el.getBoundingClientRect().toJSON(),
      }));
      if (mediaAvailable) {
        check(this.name, media.videoWidth > 0, `the player decoded real media (${media.videoWidth}x${media.videoHeight}, ${FEATURE_MEDIA})`);
      } else {
        report(this.name, `no generated media: the player is at readyState ${media.readyState}`);
      }
      check(this.name, media.rect.width > 200 && media.rect.height > 100, `the player has a real box (${media.rect.width.toFixed(0)}x${media.rect.height.toFixed(0)})`);
      check(this.name, media.controls, 'the player keeps its native controls');

      const layout = await layoutAudit(page);
      context.layout = layout;
      check(this.name, layout.document.scrollWidth <= layout.viewport.width, `the window does not overflow horizontally (${layout.document.scrollWidth} of ${layout.viewport.width})`);
      if (layout.viewScroll.scrollsVertically) {
        report(
          this.name,
          `the clip page scrolls: ${layout.viewScroll.scrollHeight}px of content in ${layout.viewScroll.clientHeight}px ` +
            `(trim section bottom ${layout.trimSection?.bottom.toFixed(0)}, trim button bottom ${layout.trimButton?.bottom.toFixed(0)})`,
        );
      }
      check(
        this.name,
        insideViewport(layout.player, layout.viewport) || layout.player.top >= 0,
        `the player starts inside the window (top ${layout.player.top.toFixed(0)})`,
      );
    },
  },
  {
    name: '04-detail-seeked',
    title: 'clip detail: scrubbed, so the playhead is off the start of the track',
    group: DETAIL_GROUP,
    async verify(page, context) {
      await waitForMedia(page);
      const track = (await timelineGeometry(page)).track;
      const fraction = 0.4;
      await page.mouse.click(xAt(track, fraction), track.top + track.height / 2);
      await waitForFrame(page);

      const geometry = await timelineGeometry(page);
      const readout = (await page.locator('.playhead-readout').textContent()) ?? '';
      const expected = Math.round(fraction * FEATURE_DURATION_MS);
      check(this.name, /^\d:\d\d\.\d{3}$/.test(readout.trim()), `the playhead readout is a timestamp (${readout.trim()})`);
      const readoutMs = msFromStamp(readout);
      check(
        this.name,
        Math.abs(readoutMs - expected) <= 200,
        `clicking ${(fraction * 100).toFixed(0)}% of the track seeks to about ${expected}ms (readout says ${readoutMs}ms)`,
      );
      const currentTime = await page.locator('video').evaluate((el) => el.currentTime * 1000);
      if (mediaAvailable) {
        const ready = await page.locator('video').evaluate((el) => el.readyState);
        check(this.name, ready >= 2, `the player has the seeked frame (readyState ${ready})`);
        check(
          this.name,
          Math.abs(currentTime - readoutMs) <= 120,
          `the video element followed the playhead to ${currentTime.toFixed(0)}ms`,
        );
      } else {
        report(this.name, 'no generated media to seek');
      }
      const playheadCentre = geometry.playhead.left + geometry.playhead.width / 2;
      check(
        this.name,
        Math.abs(playheadCentre - xAt(geometry.track, fraction)) <= 3,
        `the playhead is painted where it was clicked (${playheadCentre.toFixed(1)} vs ${xAt(geometry.track, fraction).toFixed(1)})`,
      );
      const start = geometry.handles[0];
      const gap = Math.abs(start.box.left + start.box.width / 2 - playheadCentre);
      check(this.name, gap > 12, `the playhead is distinguishable from the trim-start handle (${gap.toFixed(1)}px apart)`);
      check(this.name, geometry.playhead.width <= 3, `the playhead stays a thin line (${geometry.playhead.width.toFixed(1)}px)`);
      check(
        this.name,
        geometry.playhead.color !== geometry.selection.color,
        `the playhead and the selection band are different colours (${geometry.playhead.color} vs ${geometry.selection.color})`,
      );
      context.seekedSeconds = currentTime / 1000;
    },
  },
  {
    name: '05-trim-partial',
    title: 'trim in progress: both handles dragged in, partial range in the readout',
    group: DETAIL_GROUP,
    async verify(page, context) {
      const before = await timelineGeometry(page);
      const start = before.handles[0];
      const end = before.handles[1];
      const midY = before.track.top + before.track.height / 2;

      // Real mouse input: pointerdown on the handle, move, up — the same events a hand
      // produces. The handles capture the pointer on the track, so the drag is delivered
      // even once it leaves the handle.
      await page.mouse.move(start.box.left + start.box.width / 2, midY);
      await page.mouse.down();
      await page.mouse.move(xAt(before.track, 0.25), midY, { steps: 12 });
      await page.mouse.up();

      await page.mouse.move(end.box.left + end.box.width / 2, midY);
      await page.mouse.down();
      await page.mouse.move(xAt(before.track, 0.72), midY, { steps: 12 });
      await page.mouse.up();
      await page.waitForTimeout(50); // let Svelte flush the range to the DOM

      const after = await timelineGeometry(page);
      const tolerance = (FEATURE_DURATION_MS * 3) / before.track.width + 20;
      const expectedStart = Math.round(0.25 * FEATURE_DURATION_MS);
      const expectedEnd = Math.round(0.72 * FEATURE_DURATION_MS);

      check(
        this.name,
        Math.abs(after.handles[0].value - expectedStart) <= tolerance,
        `dragging the start handle to 25% of the track set start=${after.handles[0].value}ms (expected ~${expectedStart}ms, ±${tolerance.toFixed(0)})`,
      );
      check(
        this.name,
        Math.abs(after.handles[1].value - expectedEnd) <= tolerance,
        `dragging the end handle to 72% set end=${after.handles[1].value}ms (expected ~${expectedEnd}ms, ±${tolerance.toFixed(0)})`,
      );
      check(
        this.name,
        after.handles[0].value > 0 && after.handles[1].value < FEATURE_DURATION_MS,
        'both handles are off the ends',
      );

      const band = after.selection;
      const bandLeftFraction = (band.left - after.track.left) / after.track.width;
      const bandWidthFraction = band.width / after.track.width;
      check(
        this.name,
        Math.abs(bandLeftFraction - 0.25) < 0.03 && Math.abs(bandWidthFraction - 0.47) < 0.04,
        `the selection band covers the dragged range (left ${(bandLeftFraction * 100).toFixed(1)}%, width ${(bandWidthFraction * 100).toFixed(1)}%)`,
      );

      const legend = (await page.locator('.legend .mono').first().textContent()) ?? '';
      // The export section shares the trim panel's styling and has its own muted note.
      const trim = page.locator('.panel.trim').filter({ has: page.getByRole('heading', { name: 'Trim', exact: true }) });
      const panel = (await trim.locator('.selection .mono').textContent()) ?? '';
      const selected = (await trim.locator('.selection .muted').textContent()) ?? '';
      check(this.name, /^\d:\d\d\.\d{3} → \d:\d\d\.\d{3}$/.test(legend.trim()), `the timeline legend shows the partial range (${legend.trim()})`);
      check(this.name, legend.trim() === panel.trim(), `the trim panel agrees with the legend (${panel.trim()})`);
      check(this.name, !legend.trim().startsWith('0:00.000 → 0:12.960'), 'the readout is a partial range, not the whole clip');
      check(this.name, /0:0[6-7]\.\d/.test(selected), `the panel states the length of the selection (${selected.trim()})`);
      check(
        this.name,
        await page.locator('.panel.trim button.primary').isEnabled(),
        'the trim button is enabled for a valid range',
      );
      check(
        this.name,
        (await page.locator('.panel.trim .invalid').count()) === 0,
        'no validation complaint is shown',
      );
      context.range = { startMs: after.handles[0].value, endMs: after.handles[1].value };
    },
  },
  {
    name: '06-trimmed-notice',
    title: 'after a trim: the notice, the new clip and its own detail view',
    group: DETAIL_GROUP,
    async verify(page, context) {
      const button = page.locator('.panel.trim button.primary');
      await button.click();
      const notice = page.locator('.banner.notice');
      await notice.waitFor({ state: 'visible', timeout: 10_000 });
      const text = ((await notice.textContent()) ?? '').replace(/\s+/g, ' ').trim();
      report(this.name, `notice: ${JSON.stringify(text.slice(0, 150))}`);
      check(this.name, text.includes('Trimmed to'), 'the notice reports the trim');
      check(
        this.name,
        text.includes('.trim-'),
        'the notice names the file that was written',
      );
      check(
        this.name,
        /asked for .*, the file is /.test(text),
        'the notice reports both the asked-for and the written length when they differ',
      );
      const heading = (await page.getByRole('heading', { level: 1 }).textContent()) ?? '';
      check(this.name, heading.includes('.trim-'), `the clip page switched to the new clip (${heading})`);
      const chips = await page.locator('.facts .chip').allTextContents();
      check(this.name, chips.every((c) => !/^row \d+$/.test(c.trim())), 'no chip names the index row: that was a debugging leftover, not clip metadata');
      const trimmedRange = await timelineGeometry(page);
      check(
        this.name,
        trimmedRange.handles[0]?.value === 0,
        'the new clip opens with the full range selected',
      );
      // The list gained the new clip; then back on its page, which is what the shot shows.
      await backToLibrary(page);
      const names = await page.locator('.name').allTextContents();
      check(this.name, names.length === 7, `the new clip was added to the list (${names.length} rows)`);
      check(this.name, names[0]?.includes('.trim-') === true, `the new clip is the newest row (${names[0]})`);
      await openFirstClip(page);
    },
  },
  {
    name: '07-storage-favourites-over-cap',
    title: 'storage panel: the favourites alone exceed the cap',
    group: 'overcap',
    fixture: FAVOURITES_OVER_CAP_FIXTURE,
    extraShots: [{ name: '07-storage-panel-closeup', selector: '[data-region=storage] .storage' }],
    async verify(page) {
      await waitForThumbnails(page, 8);
      check(
        this.name,
        (await page.locator('[data-region=clip-grid] ul li').count()) === 8,
        'all eight clips are indexed',
      );
      await showView(page, 'Storage');
      const verdict = page.locator('.panel .verdict.bad');
      check(this.name, (await verdict.count()) === 1, 'exactly one bad verdict is rendered');
      const text = ((await verdict.first().textContent()) ?? '').replace(/\s+/g, ' ').trim();
      report(this.name, `verdict: ${JSON.stringify(text.slice(0, 190))}`);
      check(this.name, text.includes('This cap cannot be met.'), 'the verdict says the cap cannot be met');
      check(this.name, /exceed it by 1\.\d GiB/.test(text), 'the verdict quantifies the overshoot');
      check(this.name, text.includes('un-protect'), 'the verdict tells the user what to do');
      const border = await verdict.first().evaluate((el) => getComputedStyle(el).borderLeftColor);
      report(this.name, `verdict accent colour: ${border}`);

      const bar = await page.locator('.panel .bar').evaluate((el) => {
        const used = el.querySelector('.used');
        const favourites = el.querySelector('.favourites');
        return {
          track: el.getBoundingClientRect().width,
          used: used ? used.getBoundingClientRect().width : null,
          favourites: favourites ? favourites.getBoundingClientRect().width : null,
          usedColor: used ? getComputedStyle(used).backgroundColor : null,
          favouriteColor: favourites ? getComputedStyle(favourites).backgroundColor : null,
        };
      });
      report(
        this.name,
        `cap bar: ${bar.favourites?.toFixed(0)}px favourites + ${bar.used?.toFixed(0)}px other in ${bar.track.toFixed(0)}px ` +
          `(${bar.favouriteColor} / ${bar.usedColor})`,
      );
      check(this.name, bar.favourites > 0, 'the favourites portion of the bar is drawn');
      check(
        this.name,
        (await page.locator('.stats-grid, dl > div').count()) >= 5,
        'the panel lists its figures',
      );

      const layout = await layoutAudit(page);
      check(
        this.name,
        insideViewport(layout.storage, layout.viewport),
        `the whole storage panel is inside the window (top ${layout.storage.top.toFixed(0)}, bottom ${layout.storage.bottom.toFixed(0)})`,
      );
      check(
        this.name,
        !layout.storageScroll.scrollsVertically,
        `the storage panel's own content fits its box (${layout.storageScroll.scrollHeight}px in ${layout.storageScroll.clientHeight}px)`,
      );
    },
  },
  {
    name: '08-ffmpeg-missing',
    title: 'ffmpeg absent: placeholder thumbnails, error banner and startup warning',
    group: 'noffmpeg',
    fixture: NO_FFMPEG_FIXTURE,
    async verify(page) {
      // The startup warning is one of the three things this state photographs, and it is
      // rendered in the storage panel, so it is read from the Storage view.
      const banner = page.locator('.banner.error');
      await banner.waitFor({ state: 'visible', timeout: 10_000 });
      const text = ((await banner.textContent()) ?? '').replace(/\s+/g, ' ').trim();
      check(this.name, text.includes('ffmpeg was not found'), `the error banner carries the command error (${JSON.stringify(text.slice(0, 80))})`);
      const placeholders = await page.locator('.thumb.placeholder').count();
      check(this.name, placeholders === 6, `every row falls back to the placeholder (${placeholders} of 6)`);
      await showView(page, 'Storage');
      const warnings = page.locator('.verdict.bad');
      check(this.name, (await warnings.count()) === 1, 'the startup warning is rendered in the storage panel');
      check(
        this.name,
        ((await warnings.first().textContent()) ?? '').includes('ffmpeg was not found'),
        'the warning text is the one the Rust side sent',
      );
      const okVerdict = ((await page.locator('.panel .verdict.ok').first().textContent()) ?? '')
        .replace(/\s+/g, ' ')
        .trim();
      check(this.name, okVerdict.includes('The cap can be met'), 'the cap verdict is still the good one');
      check(this.name, okVerdict.includes('delete 2 clips'), `the planned deletion count is stated (${JSON.stringify(okVerdict)})`);
    },
  },
  {
    name: '09-recording',
    title: 'recording: the REC badge, the live counters and Save clip',
    group: 'recording',
    fixture: RECORDING_FIXTURE,
    async verify(page) {
      const panel = page.locator('[data-region=recorder]');
      check(this.name, await panel.isVisible(), 'the recorder bar is on screen');
      check(
        this.name,
        ((await panel.locator('.badge').textContent()) ?? '').trim() === 'REC',
        'the badge says REC while the engine runs',
      );
      check(this.name, (await panel.locator('.dot').count()) === 1, 'and carries the marker dot');
      check(
        this.name,
        await panel.getByRole('button', { name: 'Stop recording' }).isVisible(),
        'the primary action is Stop while recording',
      );
      check(
        this.name,
        (await panel.getByRole('button', { name: 'Start recording' }).count()) === 0,
        'and Start is not offered on top of a running recording',
      );
      check(
        this.name,
        await panel.getByRole('button', { name: 'Save clip' }).isEnabled(),
        'Save clip is enabled — the trigger is reachable',
      );

      await page.setViewportSize({ width: 940, height: 600 });
      check(this.name, await panel.locator('.bar').evaluate((el) => el.scrollWidth <= el.clientWidth + 1),
        'the missed highlight and audio warnings fit beside the controls');
      await page.setViewportSize({ width: 1280, height: 800 });

      // The readout, field by field, against the status the engine published.
      const readout = ((await panel.textContent()) ?? '').replace(/\s+/g, ' ');
      for (const expected of [
        'Stop discards unsaved footage',
        'Saving 1 clip…',
        'Application audio on',
        '1 highlight could not be saved',
        '0:12.0 of media',
        '12 (40 MiB)',
        '480',
        '29.8 / 30 fps',
        '1258ms behind real time',
      ]) {
        check(this.name, readout.includes(expected), `the readout shows ${expected}`);
      }
      check(
        this.name,
        readout.includes('320 frames skipped without a GPU readback'),
        'the skipped frames are accounted for rather than silent',
      );
      check(
        this.name,
        !readout.includes('dropped at'),
        'and no encoder drop is claimed: there is none',
      );

      await waitForThumbnails(page, 6);
      const layout = await layoutAudit(page);
      check(
        this.name,
        insideViewport(layout.recorder, layout.viewport),
        `the recorder panel fits the window (bottom ${layout.recorder.bottom.toFixed(0)} of ${layout.viewport.height})`,
      );
      check(
        this.name,
        layout.view.top >= layout.recorder.bottom - 0.5,
        `and the active view starts below it (view top ${layout.view.top.toFixed(0)}, bar bottom ${layout.recorder.bottom.toFixed(0)})`,
      );

      // The half of the shell that is not a window, in the one place a user can read it:
      // the chord (and the fact that it works with this window hidden) and what closing the
      // window does — the sentence that stops "my app disappeared" being a mystery.
      const panelText = ((await panel.textContent()) ?? '').replace(/\s+/g, ' ');
      check(
        this.name,
        panelText.includes('Press Ctrl+F8 to take a clip'),
        `the panel names the chord to press (${JSON.stringify((await panel.locator('.hotkey').textContent())?.trim().slice(0, 70))})`,
      );
      check(
        this.name,
        panelText.includes('with this window hidden'),
        'and says it works with the window hidden',
      );
      check(
        this.name,
        panelText.includes('hides replayed in the tray'),
        'and says what closing the window does',
      );
      check(
        this.name,
        panelText.includes('Config: C:\\Users\\player\\AppData\\Local\\replayed\\config.toml'),
        'and names the config file this process read',
      );

      // The engine counters are a popover: open it so the contrast audit reads real, painted text.
      await panel.getByRole('button', { name: 'Engine counters' }).click();
      check(this.name, await panel.locator('.engine-pop').isVisible(), 'the engine counters open from the bar');
      await auditContrast(page, this.name, {
        '.recorder .badge.recording': 'REC badge',
        '.recorder .hotkey': 'hotkey line',
        '.recorder dt': 'recorder label',
        '.recorder dd': 'recorder value',
        '.recorder .footnote': 'recorder footnote',
        '.recorder .shell-notes .config': 'config path',
      });
    },
  },
  {
    name: '10-clip-saved',
    title: 'recording: Save clip writes a clip, reports it and lists it',
    group: 'recording',
    fixture: RECORDING_FIXTURE,
    async verify(page) {
      // A real pointer event on the button the panel renders; the mock answers with the
      // clip `clip_now` would return, and the list is refreshed exactly as it is after a
      // real trigger.
      await page.locator('[data-region=recorder]').getByRole('button', { name: 'Save clip' }).click();

      const notice = page.locator('.banner.notice');
      await notice.waitFor({ state: 'visible', timeout: 10_000 });
      const text = ((await notice.textContent()) ?? '').replace(/\s+/g, ' ').trim();
      check(
        this.name,
        text.includes('Saved clip-2026-09-23_19-31-02_saved_from_the_window.mp4'),
        `the notice names the file that was written (${JSON.stringify(text.slice(0, 90))})`,
      );
      check(this.name, text.includes('(0:12.0, 26 KiB, h264_nvenc)'), 'and its length, size and codec');
      check(this.name, text.includes('as clip #43'), 'and the row it was indexed as');

      const names = await page.locator('.name').allTextContents();
      check(this.name, names.length === 7, `the list gained the clip (${names.length} rows)`);
      check(
        this.name,
        names[0] === 'clip-2026-09-23_19-31-02_saved_from_the_window.mp4',
        'the clip that was just saved is the newest row',
      );
      check(
        this.name,
        await page.locator('.name').first().isVisible(),
        'and the row is on screen, not below the fold',
      );
      const errorBanner = await page.locator('.banner.error').count();
      check(this.name, errorBanner === 0, 'saving a clip reports no error');
    },
  },
  {
    name: '11-hotkey-not-installed',
    title: 'no hotkey: the chord that failed is on screen, and the app still works',
    group: 'nohotkey',
    fixture: NO_HOTKEY_FIXTURE,
    extraShots: [{ name: '11-hotkey-not-installed-closeup', selector: '.recorder .engine-pop' }],
    async verify(page) {
      // The whole reason this panel exists in the shape it does. A hotkey that silently does
      // nothing is the worst outcome this feature has, so the failure is an alert above the
      // buttons — not a log line, and not a footnote under the numbers.
      const panel = page.locator('[data-region=recorder]');
      check(
        this.name,
        await panel.locator('.hotkey-alert').isVisible(),
        'the bar itself flags the dead hotkey, without being opened',
      );
      await panel.getByRole('button', { name: 'Engine counters' }).click();
      const alert = panel.locator('.hotkey.bad');
      check(this.name, await alert.isVisible(), 'the hotkey failure is spelled out in the recorder popover');

      const text = ((await alert.textContent()) ?? '').replace(/\s+/g, ' ');
      check(this.name, text.includes('Ctrl+F8'), `it names the chord that failed (${JSON.stringify(text.slice(0, 80))})`);
      check(this.name, text.includes('NOT installed'), 'and says that nothing is listening');
      check(this.name, text.includes('already registered'), 'and carries the reason the registration failed');
      check(
        this.name,
        text.includes('another replayed'),
        'including the second-instance case: the CLI and the app cannot both hold one chord',
      );

      const panelText = ((await panel.textContent()) ?? '').replace(/\s+/g, ' ');
      check(
        this.name,
        panelText.includes('No config.toml at'),
        'and the config line says the example values are in force, naming the path',
      );
      check(
        this.name,
        panelText.includes('config.example.toml are'),
        'so the defaults are not presented as configured values',
      );

      // Without a hotkey this is still a recording application — the alert is why it is not
      // a refusal to start.
      check(
        this.name,
        await panel.getByRole('button', { name: 'Start recording' }).isEnabled(),
        'Start recording is still offered: the window works without the hotkey',
      );
      check(
        this.name,
        (await panel.locator('.badge').textContent())?.trim() === 'not recording',
        'and the recorder is honestly idle',
      );

      await waitForThumbnails(page, 6);
      await auditContrast(page, this.name, {
        '.recorder .hotkey': 'hotkey alert',
        '.recorder .hotkey-alert': 'hotkey flag in the bar',
        '.recorder .shell-notes .config': 'config path',
      });
    },
  },
  {
    name: '12-session-review',
    title: 'session review of completed and unfinished recordings',
    group: 'session',
    fixture: SESSION_FIXTURE,
    async verify(page) {
      await waitForThumbnails(page, 2);
      await showView(page, 'Sessions');
      check(
        this.name,
        await page.getByText('No sessions are indexed yet').isHidden(),
        'the sessions list is populated, not empty',
      );
      const running = await page.getByRole('button', { name: /Manual recording/ }).textContent();
      check(this.name, (running ?? '').includes('not finalized') && !(running ?? '').includes('· recording'),
        'an unfinished session has no live indicator without an active recorder');
      check(this.name, (running ?? '').includes('length unknown'), 'and that its length is unknown, not zero');

      await page.getByRole('button', { name: /Dota 2/ }).click();
      // The row actions fade in over 150ms; wait for them settled rather than reading
      // mid-transition (an opacity read during the fade is a fraction, not the verdict).
      await page.waitForFunction(
        () => {
          const actions = document.querySelector('[data-region=session-list] ul li.selected .actions');
          return actions !== null && getComputedStyle(actions).opacity === '1';
        },
        null,
        { timeout: 5_000 },
      );
      check(
        this.name,
        await page.locator('[data-region=session-list] ul li.selected .actions').first().isVisible(),
        'the selected row reveals its actions once the fade settles',
      );
      check(
        this.name,
        await page.getByRole('heading', { name: 'Dota 2' }).isVisible(),
        'selecting the session shows its detail, not a clip',
      );
      check(this.name, (await page.locator('.banner.error').count()) === 0, 'opening a session reports no error');
      check(
        this.name,
        (await page.locator('.markers tbody tr').count()) === 3,
        'all three markers are tabled in media time',
      );
      check(
        this.name,
        ((await page.locator('.markers').textContent()) ?? '').includes('#42'),
        'the bookmark names the clip it produced',
      );
      check(
        this.name,
        await page.getByRole('button', { name: 'Extract clip' }).isEnabled(),
        'a finished session offers the extract',
      );

      const layout = await layoutAudit(page);
      check(
        this.name,
        layout.sessionPage !== null && layout.sessionPage.right <= layout.viewport.width + 0.5,
        `the session page fits beside the list (right edge ${layout.sessionPage?.right.toFixed(0)} of ${layout.viewport.width})`,
      );
      check(
        this.name,
        layout.document.scrollWidth <= layout.viewport.width,
        `nothing overflows horizontally (${layout.document.scrollWidth} of ${layout.viewport.width})`,
      );
      await auditContrast(page, this.name);
    },
  },
  {
    name: '13-long-lists',
    title: 'long library: thirty clips and ten sessions stay inside their views',
    group: 'long',
    fixture: LONG_FIXTURE,
    async verify(page) {
      await waitForThumbnails(page, 30);
      check(this.name, (await page.locator('.name').count()) === 30, 'all thirty clip rows render');
      const layout = await layoutAudit(page);
      check(
        this.name,
        layout.document.scrollWidth <= layout.viewport.width,
        `nothing overflows horizontally (${layout.document.scrollWidth} of ${layout.viewport.width})`,
      );
      if (layout.clipList.scrollsVertically) {
        report(this.name, `the clip list scrolls (${layout.clipList.scrollHeight}px of rows in ${layout.clipList.clientHeight}px)`);
      } else {
        report(this.name, 'the clip list fits without scrolling');
      }
      check(
        this.name,
        layout.view.bottom <= layout.viewport.height + 0.5,
        `the library ends inside the window (bottom ${layout.view.bottom.toFixed(0)} of ${layout.viewport.height})`,
      );
      await showView(page, 'Sessions');
      const sessions = await layoutAudit(page);
      check(
        this.name,
        (await page.locator('[data-region=session-list] ul li').count()) === 10,
        'all ten session rows render',
      );
      check(
        this.name,
        sessions.sessionList !== null && !sessions.sessionList.scrollsHorizontally,
        'session rows do not scroll sideways',
      );
      check(
        this.name,
        sessions.view.bottom <= sessions.viewport.height + 0.5,
        `the sessions view ends inside the window (bottom ${sessions.view.bottom.toFixed(0)} of ${sessions.viewport.height})`,
      );
      await showView(page, 'Library');
    },
  },
  {
    name: '14-settings',
    title: 'settings: values, the auto-record toggle, and a rejected framerate',
    group: 'settings',
    fixture: SETTINGS_FIXTURE,
    extraShots: [{ name: '14-settings-encoder-closeup', selector: '#settings-encoder' }],
    async verify(page) {
      await waitForThumbnails(page, 6);
      check(
        this.name,
        ((await page.locator('.recorder .auto').textContent()) ?? '').includes('Automatic recording is off.'),
        'the recorder says nothing is armed while auto-record is off',
      );

      await showView(page, 'Settings');
      const panel = page.locator('.settings');
      check(this.name, await panel.getByRole('heading', { name: 'Library' }).isVisible(), 'the library section opens');
      check(
        this.name,
        (await panel.locator('input[type="number"]').first().inputValue()) === '30',
        'the framerate shows the configured value',
      );
      check(
        this.name,
        ((await panel.textContent()) ?? '').includes('League of Legends'),
        'the watched titles are listed',
      );

      // Narrow windows: the device pickers must wrap, never push a scrollbar into view.
      for (const width of [940, 700]) {
        await page.setViewportSize({ width, height: 600 });
        await page.waitForTimeout(150);
        const over = await page.evaluate(() =>
          [...document.querySelectorAll('.view, .settings, .settings select')].filter(
            (el) => el.scrollWidth > el.clientWidth + 1,
          ).length,
        );
        check(this.name, over === 0, `nothing scrolls sideways at ${width}px (${over} overflowing)`);
      }
      await page.setViewportSize({ width: 1280, height: 800 });
      await page.waitForTimeout(150);

      await panel.getByLabel(/Record watched games automatically/).check();
      await panel.getByRole('button', { name: 'Apply automatic' }).click();
      const notice = page.locator('.banner.notice');
      await notice.waitFor({ state: 'visible', timeout: 10_000 });
      check(
        this.name,
        ((await notice.textContent()) ?? '').includes('Saved automatic recording.'),
        'the notice names the saved setting in plain language',
      );
      // Saving the preference alone leaves the recorder idle. Start arms the watcher.
      const recorder = page.locator('[data-region=recorder]');
      check(this.name, (await recorder.locator('.auto').textContent()).includes('Press Start recording'),
        'the idle bar explains how to activate the saved watch list');
      await recorder.getByRole('button', { name: 'Start recording' }).click();
      const stop = recorder.getByRole('button', { name: 'Stop watching' });
      await stop.waitFor({ state: 'visible', timeout: 5_000 });
      check(
        this.name,
        (await stop.isEnabled()) && ((await recorder.locator('.auto').textContent()) ?? '').includes('Watching for a game'),
        'Start arms the configured watcher and the recorder offers Stop watching',
      );

      await panel.locator('input[type="number"]').first().fill('999');
      check(
        this.name,
        await panel.getByText('Framerate must be 1–240.').isVisible(),
        'an out-of-range framerate is refused inline',
      );
      check(
        this.name,
        await panel.getByRole('button', { name: 'Apply capture' }).isDisabled(),
        'and cannot be applied',
      );

      // The native picker has no Tauri runtime here: Browse must fail silent, not loud.
      await panel.getByRole('button', { name: 'Browse', exact: true }).click();
      check(
        this.name,
        (await page.locator('.banner.error').count()) === 0,
        'browsing without a runtime reports no error',
      );
      check(
        this.name,
        (await panel.locator('input[type="text"]').first().inputValue()) === '',
        'and leaves the draft alone',
      );

      // The encoder section: the encoder that was chosen is named, and the pickers offer
      // the chosen encoder's own choices rather than the union of every vendor's.
      const encoder = panel.locator('#settings-encoder');
      check(this.name, await encoder.isVisible(), 'the encoder section is on the page');
      const encoderText = ((await encoder.textContent()) ?? '').replace(/\s+/g, ' ');
      check(
        this.name,
        encoderText.includes('Selected: NVIDIA (NVENC), H.264'),
        'and names the encoder that will actually run',
      );
      const modes = await encoder
        .getByLabel('Rate control')
        .locator('option')
        .evaluateAll((options) => options.map((option) => option.value));
      check(
        this.name,
        modes.join(',') === 'cbr,vbr,quality',
        `the rate control offers only the chosen encoder's modes (${modes.join(', ')})`,
      );
      const presets = await encoder
        .getByLabel('Preset')
        .locator('option')
        .evaluateAll((options) => options.map((option) => option.value));
      check(
        this.name,
        presets.join(',') === ',p1,p2,p3,p4,p5,p6,p7',
        `and the presets are the encoder's own (${presets.join(', ')})`,
      );
      check(
        this.name,
        encoderText.includes('applied on the next recording start'),
        'and the panel says when the change takes effect',
      );

      await auditContrast(page, this.name, {
        '.settings .subnav button': 'settings sub-nav',
        '.settings input[type="text"]': 'settings field',
      });
    },
  },
  {
    name: '15-short-window',
    title: 'short window (940x600, the minimum): every view scrolls itself, nothing is unreachable',
    group: 'short',
    fixture: LONG_FIXTURE,
    async verify(page) {
      await page.setViewportSize({ width: 940, height: 600 });
      await page.waitForTimeout(150);
      await waitForThumbnails(page, 30);
      const layout = await layoutAudit(page);
      check(
        this.name,
        layout.document.scrollWidth <= layout.viewport.width,
        `nothing overflows horizontally (${layout.document.scrollWidth} of ${layout.viewport.width})`,
      );
      check(
        this.name,
        (await page.locator('.name').count()) === 30,
        'the clip rows still render in a short window',
      );
      check(
        this.name,
        insideViewport(layout.recorder, layout.viewport),
        `the recorder bar stays on screen (bottom ${layout.recorder.bottom.toFixed(0)} of ${layout.viewport.height})`,
      );
      check(
        this.name,
        insideViewport(layout.rail, layout.viewport),
        'and so does the rail, with every destination on it',
      );

      // Every destination is reachable: its content is on screen, or its own view scrolls to
      // it. (The window never scrolls as a whole: that is the old sidebar's last resort, gone.)
      for (const [label, selector] of [
        ['Storage', '[data-region=storage] .storage'],
        ['Health', '[data-region=health] .health'],
        ['Settings', '[data-region=settings] .settings'],
      ]) {
        await showView(page, label);
        const target = page.locator(selector);
        await target.scrollIntoViewIfNeeded();
        check(this.name, await target.isVisible(), `${label} is reachable in a 600px window`);
        const after = await layoutAudit(page);
        check(
          this.name,
          after.document.scrollWidth <= after.viewport.width && after.view.bottom <= after.viewport.height + 0.5,
          `${label} fits the window width and its view ends inside it`,
        );
      }
      await showView(page, 'Sessions');
      check(
        this.name,
        await page.locator('[data-region=session-list] ul li').first().isVisible(),
        'Sessions lists its rows with the detail pane beside them',
      );

      // The diagnostics button: one click, and the panel says what was copied — and that
      // nothing was sent anywhere.
      await showView(page, 'Health');
      const health = page.locator('[data-region=health] .health');
      await health.getByRole('button', { name: 'Copy diagnostics' }).click();
      const copied = page.locator('.copied');
      await copied.waitFor({ state: 'visible', timeout: 10_000 });
      const copiedText = ((await copied.textContent()) ?? '').replace(/\s+/g, ' ');
      check(
        this.name,
        copiedText.includes('0.2.0') && copiedText.includes('windows 11 x86_64'),
        'the copied report names the build and the machine',
      );
      check(
        this.name,
        ((await health.textContent()) ?? '').replace(/\s+/g, ' ').includes('Nothing is sent anywhere'),
        'and the panel says that nothing left the machine',
      );

      await showView(page, 'Library');
    },
  },
  {
    name: '16-storage-missing-files',
    title: 'storage panel: rows whose files are gone are named, not counted',
    group: 'missingfiles',
    fixture: MISSING_FILES_FIXTURE,
    extraShots: [{ name: '16-storage-missing-closeup', selector: '[data-region=storage] .storage' }],
    async verify(page) {
      await waitForThumbnails(page, 2);
      // The other half of the contradiction: the clips list must show the same set the
      // storage panel counts, or the two views are disagreeing again.
      check(
        this.name,
        (await page.locator('[data-region=clip-grid] ul li').count()) === 2,
        'the clips list shows the two clips the panel will count',
      );
      await showView(page, 'Storage');
      const panel = page.locator('[data-region=storage] .storage');
      const text = ((await panel.locator('dl').textContent()) ?? '').replace(/\s+/g, ' ').trim();
      report(this.name, `storage figures: ${JSON.stringify(text)}`);
      check(this.name, /Clips on disk\s*2/.test(text), 'the count is the clips that are on disk');
      check(this.name, /Missing files\s*9/.test(text), 'and the rows left out are named');
      check(this.name, text.includes('Missing files stay in the index') && text.includes('use no space in the totals above'),
        'the panel explains why missing entries stay out of both totals');
    },
  },
  {
    name: '17-game-profiles',
    title: 'game capture modes and individual event windows',
    group: 'profiles',
    fixture: SETTINGS_FIXTURE,
    async verify(page) {
      await showView(page, 'Settings');
      const section = page.locator('#settings-automatic');
      const launch = section.getByLabel('Watch for games when replayed opens');
      check(this.name, await launch.isDisabled() && !await launch.isChecked(), 'watching on launch requires an explicit opt-in');
      await section.getByLabel('Record watched games automatically').check();
      await launch.check();
      await section.getByLabel('Capture mode for League of Legends').selectOption('highlights');
      await section.getByLabel('Save pentakill for League of Legends').check();
      const lead = section.getByLabel('Seconds before pentakill for League of Legends');
      await lead.fill('121');
      const apply = section.getByRole('button', { name: 'Apply automatic recording' });
      check(this.name, await apply.isDisabled(), 'an invalid pre-roll cannot be saved');
      await lead.fill('40');
      await section.getByLabel('Capture mode for Counter-Strike 2').selectOption('full_match');
      await section.getByRole('button', { name: 'Browse for game…' }).click();
      check(this.name, await section.getByPlaceholder('RainbowSix.exe').inputValue() === 'RocketLeague.exe',
        'the game picker returns the name only and leaves the draft list unchanged');
      const csClips = section.getByLabel('Save automatic clips for Counter-Strike 2');
      check(this.name, !await csClips.isChecked(), 'full matches keep automatic clipping off by default');
      await csClips.check();
      await section.getByLabel('Save headshot for Counter-Strike 2').check();
      await section.getByLabel('Seconds after headshot for Counter-Strike 2').fill('12');
      await section.getByLabel('Capture mode for Dota 2').selectOption('manual');
      await apply.click();
      await page.locator('.banner.notice').waitFor();
      const saved = await page.evaluate(() => globalThis.__replayedClipSource.getSettings());
      check(this.name, saved.watch_on_launch === true, 'the startup watcher setting is saved');
      check(this.name, saved.watch_games.map((g) => g.capture.mode).join(',') === 'highlights,full_match,manual',
        'each executable sends its own mode');
      check(this.name, saved.watch_games[1].capture.events.some((event) => event.kind === 'headshot' && event.post_seconds === 12),
        'full matches can also save selected clips with their own duration');
      check(this.name, saved.watch_games[0].capture.events.find((e) => e.kind === 'penta_kill')?.pre_seconds === 40,
        'the custom pentakill length reaches settings');
      await page.setViewportSize({ width: 940, height: 600 });
      await lead.scrollIntoViewIfNeeded();
      check(this.name, await section.evaluate((el) => el.scrollWidth <= el.clientWidth + 1),
        'the profile controls fit the minimum window width');
      await page.setViewportSize({ width: 1280, height: 800 });
      await page.getByRole('button', { name: 'Dismiss' }).first().click();
      await section.locator('.watch').first().evaluate((el) => el.scrollIntoView({block:'start'}));
    },
  },
  {
    name: '18-highlight-reel',
    title: 'assemble selected markers from a finished session',
    group: 'reel',
    fixture: SESSION_FIXTURE,
    async verify(page) {
      await showView(page, 'Sessions');
      await page.getByRole('button', { name: /Dota 2/ }).click();
      const builder = page.locator('[data-region=highlight-builder]');
      const create = builder.getByRole('button', { name: 'Create highlight reel' });
      await builder.getByRole('button', { name: 'Clear selection' }).click();
      check(this.name, await create.isDisabled(), 'a reel needs a selected event');
      await builder.getByLabel('bookmark').check();
      await builder.getByLabel('Seconds before').fill('12');
      await create.click();
      await page.getByText(/Saved highlight reel/).waitFor();
      const request = await page.evaluate(() => globalThis.__lastReel);
      check(this.name, request.sessionId === 7 && request.matchIndex === null &&
        request.kinds.join(',') === 'bookmark' && request.beforeSecs === 12 && request.afterSecs === 5,
        'only the requested session, markers and times are sent');
      await builder.scrollIntoViewIfNeeded();
    },
  },
  {
    name: '19-export-audio',
    title: 'game-only export with the microphone and secondary application removed',
    group: 'export-audio',
    fixture: { ...LIST_FIXTURE, audioLayout: 'game_mic_app' },
    async verify(page) {
      await waitForThumbnails(page, 6);
      await openFirstClip(page);
      const panel = page.locator('[data-region=clip-export]');
      await panel.getByLabel('Export audio').selectOption('levels');
      await panel.getByRole('button', { name: 'Mute microphone' }).click();
      await panel.getByRole('button', { name: 'Mute application' }).click();
      await panel.getByRole('button', { name: 'Export MP4' }).click();
      await page.getByText(/Exported as/).waitFor();
      const request = await page.evaluate(() => globalThis.__lastExport);
      check(this.name, request.preset === 'original' && request.audio.game === 100
        && request.audio.mic === 0 && request.audio.application === 0,
        'the game-only original-size request reaches the export command');
      await page.getByRole('button', { name: 'Dismiss' }).first().click();
      await panel.scrollIntoViewIfNeeded();
    },
  },
  {
    name: '20-organize',
    title: 'collections and reversible removal',
    group: 'organize',
    fixture: LIST_FIXTURE,
    async verify(page) {
      await waitForThumbnails(page, 6);
      const grid = page.locator('[data-region=clip-grid]');
      const picks = grid.locator('input.pick');
      await picks.first().check();
      await picks.nth(1).check();
      const collection = page.getByLabel('Collection name');
      await collection.fill('Tournament finals');
      await page.getByRole('button', { name: 'Add', exact: true }).click();
      const scope = page.getByLabel('Library view');
      await scope.selectOption('collection:Tournament finals');
      check(this.name, await grid.locator('button.row').count() === 2, 'the collection holds the selection');
      await grid.getByRole('button', { name: 'More actions' }).first().click();
      await grid.getByRole('menuitem', { name: 'Move to Recently deleted' }).click();
      await scope.selectOption('deleted');
      const restore = grid.getByRole('button', { name: 'Restore' });
      await restore.waitFor();
      check(this.name, await grid.locator('button.row').count() === 1, 'only the removed item can be restored');
      await restore.click();
      await scope.selectOption('collection:Tournament finals');
      await grid.locator('button.row').nth(1).waitFor();
      check(this.name, await grid.locator('button.row').count() === 2, 'the restored item keeps its collection');
      await page.getByRole('button', { name: 'Dismiss' }).first().click();
      await picks.first().check();
      await picks.nth(1).check();
      await collection.fill('Tournament finals');
      await page.setViewportSize({ width: 700, height: 600 });
      check(this.name, await page.locator('.library').evaluate((el) => el.scrollWidth <= el.clientWidth + 1),
        'selection tools wrap in a narrow library');
      await page.setViewportSize({ width: 1280, height: 800 });
    },
  },
  {
    name: '21-sequence',
    title: 'arrange and preview independent cuts of a clip',
    group: 'sequence',
    fixture: LIST_FIXTURE,
    async verify(page) {
      await waitForThumbnails(page, 6);
      await page.locator('input.pick').first().check();
      await page.getByRole('button', { name: 'Edit sequence' }).click();
      const editor = page.locator('[data-region=sequence-editor]');
      await editor.getByLabel('Out (seconds)').fill('3');
      await editor.getByRole('slider', { name: 'Project volume' }).fill('80');
      await editor.getByRole('button', { name: 'Duplicate' }).click();
      await editor.getByRole('slider', { name: 'Cut volume' }).fill('50');
      check(this.name, await editor.locator('video').evaluate((player) => Math.abs(player.volume - 0.4) < 0.001),
        'the preview uses both volume controls');
      await editor.getByRole('button', { name: 'Mute cut' }).click();
      check(this.name, await editor.locator('video').evaluate((player) => player.volume === 0),
        'muting the cut silences preview playback');
      await editor.getByRole('button', { name: 'Undo' }).click();
      await editor.getByLabel('In (seconds)').fill('7');
      check(this.name, await editor.getByRole('button', { name: 'Save as new clip' }).isDisabled(),
        'a reversed cut cannot be saved');
      await editor.getByLabel('Out (seconds)').fill('10');
      await editor.getByRole('button', { name: 'Move cut up' }).click();
      check(this.name, await editor.getByLabel('In (seconds)').inputValue() === '7',
        'the active cut follows a move');
      if (mediaAvailable) {
        await page.waitForFunction(() => {
          const player = document.querySelector('.sequence video');
          return player?.readyState >= 1 && !player.seeking;
        });
        await editor.locator('video').evaluate((player) => { player.currentTime = 8.25; });
        await editor.getByRole('button', { name: 'Set out here' }).click();
        check(this.name, await editor.getByLabel('Out (seconds)').inputValue() === '8.25',
          'the player sets the boundary of the active cut');
      }
      await page.setViewportSize({ width: 700, height: 600 });
      check(this.name, await editor.evaluate((el) => el.scrollWidth <= el.clientWidth + 1),
        'the editor fits at 700px');
      await page.setViewportSize({ width: 1280, height: 800 });
    },
  },
  {
    name: '22-export-video',
    title: 'muted edit preview, independent inset video and output timing',
    group: 'export-video',
    fixture: {
      ...LIST_FIXTURE,
      clips: [listClips[0], clip(41, 'inset.webm', 2000, 60_000, 'vp8', false, 9 * MINUTE)],
    },
    async verify(page) {
      await waitForThumbnails(page, 2);
      await openFirstClip(page);
      const panel = page.locator('[data-region=clip-export]');
      await panel.getByRole('button', { name: 'Edit video' }).click();
      const editor = panel.locator('[data-region=video-editor]');
      await editor.getByLabel('Playback speed').selectOption('75');
      await editor.getByLabel('Zoom').fill('150');
      await editor.getByLabel('Horizontal position').fill('65');
      await editor.getByLabel('Colour').selectOption('mono');
      await editor.getByLabel('Fade in and out').selectOption('250');
      await editor.getByLabel('Inset clip').selectOption('41');
      await editor.getByLabel('Inset corner').selectOption('top_left');
      if (mediaAvailable) {
        await page.waitForFunction(() => document.querySelector('[data-region=video-editor] .inset')?.readyState >= 2);
        await editor.getByRole('button', { name: 'Play preview' }).click();
        await page.waitForFunction(() => document.querySelector('[data-region=video-editor] .base')?.currentTime > 0.3);
        await editor.getByRole('button', { name: 'Pause preview' }).click();
        const previews = editor.locator('video');
        check(this.name, await previews.evaluateAll((videos) => videos.length === 2 &&
          videos.every((v) => v.muted && v.playbackRate === 0.75 && v.videoWidth > 0)),
          'both preview tracks decode muted at the chosen speed');
        await editor.getByLabel('Preview position').fill('3000');
        await editor.locator('.inset').waitFor({ state: 'hidden' });
        await editor.getByLabel('Preview position').fill('1000');
        await editor.locator('.inset').waitFor({ state: 'visible' });
        await page.waitForFunction(() => [...document.querySelectorAll('[data-region=video-editor] video')]
          .every((v) => Math.abs(v.currentTime - 1) < 0.1 && !v.seeking));
      }
      await panel.getByRole('button', { name: 'Export MP4' }).click();
      await page.getByText(/Exported as/).waitFor();
      const request = await page.evaluate(() => globalThis.__lastExport);
      check(this.name, request.video.zoom === 150 && request.video.speed === 75 &&
        request.video.pan_x === 65 && request.video.overlay.clip_id === 41 &&
        request.video.overlay.corner === 'top_left' && request.video.fade_ms === 250,
        'the request includes framing, playback speed, fades and a library id');
      await page.getByRole('button', { name: 'Dismiss' }).first().click();
      await page.setViewportSize({ width: 700, height: 600 });
      check(this.name, await panel.evaluate((el) => el.scrollWidth <= el.clientWidth + 1),
        'the video editor fits a narrow window');
      await page.setViewportSize(VIEWPORT);
      await panel.scrollIntoViewIfNeeded();
    },
  },
  {
    name: '23-visual-review',
    title: 'select a saved-frame cue, verify matches and undo annotations',
    group: 'visual',
    fixture: SESSION_FIXTURE,
    async verify(page) {
      await showView(page, 'Sessions');
      await page.getByRole('button', { name: /Dota 2/ }).click();
      const visual = page.locator('[data-region=visual-review]');
      const markers = page.locator('table.markers');
      await visual.locator('summary').first().click();
      const picture = visual.getByRole('group', { name: 'Frame selection' });
      await picture.scrollIntoViewIfNeeded();
      const box = await picture.boundingBox();
      await page.mouse.move(box.x + box.width * 0.34, box.y + box.height * 0.40);
      await page.mouse.down();
      await page.mouse.move(box.x + box.width * 0.66, box.y + box.height * 0.57, { steps: 6 });
      await page.mouse.up();
      await visual.getByRole('combobox', { name: 'Event', exact: true }).selectOption('round_won');
      await visual.getByRole('button', { name: 'Save cue' }).click();
      await visual.getByLabel(/Add visual markers automatically/).check();
      await visual.getByLabel(/Also save a reel/).check();
      const profile = await page.evaluate(() => JSON.parse(localStorage.getItem('replayed.visual.v1."Dota 2"')));
      const cue = profile.cues[0];
      check(this.name, cue.kind === 'round_won' && Math.abs(3200 - cue.template.region.width) < 80 &&
        Math.abs(4000 - cue.template.region.y) < 80 && profile.autoFrom > 0 && profile.saveReel,
        'the drawn region and explicit future-session choices are stored per game');
      await visual.getByRole('button', { name: 'Scan session' }).click();
      await visual.getByRole('button', { name: /Preview 0:12/ }).click();
      check(this.name, await visual.getByLabel('Frame time').inputValue() === '12500',
        'the preview cursor seeks to the selected candidate');
      const commit = visual.getByRole('button', { name: 'Add selected markers' });
      await visual.getByRole('button', { name: 'Clear selection' }).click();
      check(this.name, await commit.isDisabled(), 'no markers can be committed after clearing');
      await visual.getByRole('button', { name: 'Select all' }).click();
      await commit.click();
      await markers.getByText('Visual · 96%').waitFor();
      check(this.name, await markers.getByRole('button', { name: /Remove/ }).count() === 1,
        'only the annotation, not game or clip markers, can be removed');
      await markers.getByRole('button', { name: /Remove/ }).click();
      await markers.getByText('Visual · 96%').waitFor({ state: 'hidden' });
      await visual.getByRole('button', { name: 'Add marker here' }).click();
      await markers.getByText('Manual', { exact: true }).waitFor();
      await markers.getByRole('button', { name: /Remove/ }).click();
      await markers.getByText('Manual', { exact: true }).waitFor({ state: 'hidden' });
      await page.setViewportSize({ width: 700, height: 600 });
      check(this.name, await visual.evaluate((el) => el.scrollWidth <= el.clientWidth + 1),
        'visual review fits the minimum desktop width');
      await page.setViewportSize(VIEWPORT);
      await visual.getByRole('button', { name: 'Scan session' }).click();
      await visual.getByText('96%').waitFor();
      await visual.locator('summary').first().evaluate((el) => el.scrollIntoView({block: 'start'}));
    },
  },
  {
    name: '24-recording-overlay',
    title: 'explicit display and corner with consent confined to the camera window',
    group: 'overlay',
    fixture: SESSION_FIXTURE,
    async verify(page) {
      const toggle = page.getByRole('button', { name: /^Overlay/ });
      await toggle.click();
      const panel = page.locator('[data-region=overlay-options]');
      await panel.getByRole('combobox', { name: 'Show', exact: true }).selectOption('camera_status');
      const show = panel.getByRole('button', {name: 'Show overlay'});
      check(this.name, await show.isDisabled(), 'a webcam cannot open on an idle recorder');
      await panel.getByRole('combobox', { name: 'Size', exact: true }).selectOption('compact');
      await panel.getByRole('combobox', { name: 'Show', exact: true }).selectOption('dashboard_landscape');
      check(this.name, await show.isEnabled() && await panel.getByLabel('Size', { exact: true }).count() === 0,
        'the second-screen dashboard can open without a camera or a running recording');
      await panel.getByLabel('Display').selectOption({ index: 1 });
      await panel.getByLabel('Corner').selectOption('bottom_left');
      const controls = panel.getByLabel('Enable clip and bookmark buttons');
      check(this.name, !await controls.isChecked(), 'dashboards start click-through');
      await controls.check();
      await show.click();
      await toggle.click();
      await panel.getByRole('button', { name: 'Hide overlay' }).waitFor();
      const placement = await page.evaluate(() => globalThis.__replayedClipSource.overlayOptions());
      check(this.name, placement.active.display === 1 && placement.active.corner === 'bottom_left'
        && placement.active.mode === 'dashboard_landscape' && placement.active.controls === true,
      'the native call gets the chosen dashboard, controls, display and corner');
      await panel.getByRole('button', { name: 'Hide overlay' }).click();
      await toggle.click();
      await page.keyboard.press('Escape');
      check(this.name, await panel.count() === 0 && await toggle.evaluate((el) => el === document.activeElement),
        'Escape dismisses the popover and returns focus to the toolbar');
      await toggle.click();
      await panel.getByRole('combobox', { name: 'Show', exact: true }).selectOption('camera');
      await page.setViewportSize({ width: 700, height: 600 });
      const rect = await panel.boundingBox();
      check(this.name, rect.x >= 0 && rect.x + rect.width <= 701 && rect.y + rect.height <= 601,
        'overlay controls stay on screen at compact width');
      await page.setViewportSize(VIEWPORT);
    },
  },
  {
    name: '25-local-project',
    title: 'project protection, edit history and reopening from the library',
    group: 'local-project',
    fixture: { ...LIST_FIXTURE, clips: listClips.map((clip, index) => ({
      ...clip, favourite: false,
      ...(index === 1 ? { path: CLIPS_DIR + '\\inset.webm', duration_ms: 2000, codec: 'vp8' } : {}),
    })) },
    async verify(page) {
      await waitForThumbnails(page, 6);
      await page.locator('input.pick').first().check();
      await page.getByRole('button', { name: 'Edit sequence' }).click();
      const editor = page.locator('[data-region=sequence-editor]');
      const button = (name) => editor.getByRole('button', { name, exact: true });
      await editor.getByLabel('Out (seconds)').fill('3');
      await button('Duplicate').click();
      await button('Undo').click();
      check(this.name, await editor.locator('ol button').count() === 1, 'undo restores one cut');
      await button('Redo').click();
      await button('Projects').click();
      await editor.getByLabel('Project name').fill('Review cuts');
      await button('Save project').click();
      await editor.getByText(/Saved “Review cuts”/).waitFor();
      await button('Cancel').click();
      const projects = page.getByRole('button', { name: 'Projects', exact: true });
      await projects.click();
      await button('Open project').click();
      check(this.name, await editor.locator('ol button').count() === 2 &&
        await editor.getByLabel('Out (seconds)').inputValue() === '3',
        'the named project reopens with its own sequence and saved boundaries');
      await editor.getByLabel('Library clip').selectOption({ index: 2 });
      await button('Add clip').click();
      check(this.name, await editor.locator('ol button').count() === 3, 'a reopened project can add a new library source');
      const history = editor.getByLabel('Action history');
      await history.selectOption({ index: 0 });
      check(this.name, await editor.locator('ol button').count() === 2, 'action history restores the saved cuts');
      await history.selectOption({ index: 1 });
      await button('Undo').click();
      const sources = await page.evaluate(() => globalThis.__replayedClipSource.listClips());
      check(this.name, sources[0].favourite, 'saved project sources survive automatic cleanup');
      await editor.getByLabel('Out (seconds)').fill('1');
      await page.keyboard.press('Tab');
      await page.keyboard.press('Escape');
      check(this.name, await editor.getByText(/Discard|unsaved edits/i).count() > 0, 'leaving an edited project asks before discarding it');
      if (mediaAvailable) await page.waitForFunction(() => {
        const video = document.querySelector('.sequence video');
        return video?.readyState >= 2 && !video.seeking;
      });
    },
  },
  {
    name: '26-session-player',
    title: 'session playback, marker jumps and range boundaries on one clock',
    group: 'session-player',
    fixture: {
      ...SESSION_FIXTURE,
      sessions: [{ ...SESSION_SESSIONS[0], duration_ms: FEATURE_DURATION_MS }],
      sessionEvents: { 7: SESSION_EVENTS[7].map((event, index) => ({ ...event, offset_ms: 2_500 + index * 3_000 })) },
    },
    async verify(page) {
      await showView(page, 'Sessions');
      await page.getByRole('button', { name: /Dota 2/ }).click();
      const video = page.locator('video[aria-label="Session recording"]');
      const watch = page.getByRole('button', { name: 'Watch session' });
      await watch.waitFor();
      check(this.name, await video.count() === 0, 'the session is opened only on request');
      if (!mediaAvailable) return;
      await watch.click();
      await page.waitForFunction(() => document.querySelector("video")?.readyState >= 1);
      const markers = page.locator('table.markers button');
      await markers.nth(0).click();
      await page.waitForFunction(() => {
        const video = document.querySelector('video');
        return video?.readyState >= 2 && !video.seeking && Math.abs(video.currentTime - 2.5) < 0.05;
      });
      check(this.name, await video.evaluate((v) => v.muted && v.paused), 'marker clicks seek the muted player and leave it paused');
      await page.getByRole('button', { name: 'Set start here' }).click();
      await video.evaluate((v) => v.play());
      await page.waitForFunction(() => document.querySelector('video').currentTime > 2.8);
      await markers.nth(1).click();
      await page.waitForFunction(() => {
        const video = document.querySelector('video');
        return video.paused && !video.seeking && Math.abs(video.currentTime - 5.5) < 0.05;
      });
      await page.getByRole('button', { name: 'Set end here' }).click();
      const range = await page.locator('.range').filter({ hasText: /0:02\.500/ }).allTextContents();
      check(this.name, range.some((s) => s.includes('0:05.500') && s.includes('0:03.000')),
        'start and end come from the selected video frames');
      await page.getByRole('button', { name: 'Close player' }).click();
      check(this.name, await video.count() === 0, 'closing the player releases its video');
      await watch.click();
      await page.waitForFunction(() => {
        const video = document.querySelector('video');
        return video?.readyState >= 2 && !video.seeking && Math.abs(video.currentTime - 5.5) < 0.05;
      });
      await video.evaluate((el) => el.scrollIntoView({ block: 'center' }));
    },
  },
  {
    name: '27-screen-recording',
    title: 'one-off recording with explicit target and audio choice',
    group: 'screen-recording',
    fixture: { ...SESSION_FIXTURE, settings: { auto_record: true, mic_enabled: true, capture_monitor: 2 } },
    async verify(page) {
      const toggle = page.getByRole('button', { name: 'Record screen' });
      const panel = page.locator('[data-region=screen-options]');
      await page.setViewportSize({ width: 700, height: 600 });
      await toggle.click();
      const sound = panel.getByRole('checkbox');
      check(this.name, !(await sound.isChecked()) && await panel.getByText('Monitor 2').isVisible(),
        'the selected target is visible and the first recording is silent by default');
      const bounds = await panel.boundingBox();
      check(this.name, bounds.x >= 0 && bounds.y >= 0 && bounds.x + bounds.width <= 701 && bounds.y + bounds.height <= 601,
        'the record screen menu fits the smallest supported window');
      await sound.check();
      await panel.getByRole('button', { name: 'Record with sound' }).click();
      await page.getByRole('button', { name: 'Stop recording' }).click();
      await page.setViewportSize(VIEWPORT);
      await toggle.click();
      check(this.name, !(await sound.isChecked()), 'desktop audio is never carried into the next recording');
    },
  },
  {
    name: '28-library-backup',
    title: 'cancel a local backup without changing the library',
    group: 'backup',
    fixture: { ...SESSION_FIXTURE, transfer: true },
    async verify(page) {
      await showView(page, 'Storage');
      const panel = page.locator('[data-region=backups]');
      await panel.locator('summary').click();
      const backup = panel.getByRole('button', { name: /Create backup/ });
      check(this.name, (await panel.innerText()).includes('Backups are unencrypted'),
        'the backup warning is visible before a folder is chosen');
      await backup.click();
      const transfer = page.getByRole('region', { name: 'Library transfer' });
      await transfer.waitFor();
      check(this.name, await transfer.locator('progress').evaluate((el) => el.position === 0.5) &&
        await page.getByRole('button', { name: 'Start recording' }).isDisabled(),
        'progress is visible and the recorder stays idle while copying');
      await transfer.getByRole('button', { name: 'Cancel transfer' }).click();
      await transfer.waitFor({ state: 'hidden' });
      check(this.name, await backup.isEnabled() && await panel.getByRole('button', { name: /Restore from/ }).isDisabled(),
        'cancel returns to an intact nonempty library');
      await backup.click();
      await transfer.waitFor();
      await panel.scrollIntoViewIfNeeded();
    },
  },
  {
    name: '29-global-hotkeys',
    title: 'set optional shortcuts and resolve conflicts',
    group: 'hotkeys',
    fixture: SETTINGS_FIXTURE,
    async verify(page) {
      await showView(page, 'Settings');
      const area = page.locator('#settings-hotkey');
      const save = area.getByRole('button', { name: 'Apply hotkeys' });
      await area.getByLabel('Add bookmark').fill('Ctrl+F8');
      check(this.name, await save.isDisabled(), 'a conflicting global shortcut cannot be saved');
      await area.getByLabel('Add bookmark').fill('Ctrl+F10');
      await area.getByLabel('Take screenshot').fill('Ctrl+F7');
      await area.getByLabel('Start or stop recording').fill('Ctrl+F9');
      await save.click();
      await page.locator('.banner.notice').waitFor();
      const saved = await page.evaluate(() => globalThis.__replayedClipSource.getSettings());
      check(this.name, saved.toggle_recording_hotkey === 'Ctrl+F9' && saved.bookmark_hotkey === 'Ctrl+F10'
        && saved.screenshot_hotkey === 'Ctrl+F7' && saved.clip_hotkey === 'Ctrl+F8',
        'settings preserve the active shortcut and save all three optional bindings');
      await area.evaluate((el) => el.scrollIntoView({ block: 'center' }));
    },
  },
  {
    name: '34-settings-backup',
    title: 'compare a local recording setup and apply a single category',
    group: 'settings-backup',
    fixture: SETTINGS_FIXTURE,
    async verify(page) {
      await showView(page, 'Settings');
      await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('button', { name: 'Settings backup' }).click();
      const panel = page.locator('#settings-setup');
      await panel.getByRole('button', { name: 'Back up settings…' }).click();
      await panel.getByText('Saved replayed-settings.json').waitFor();
      await panel.getByRole('button', { name: 'Review backup…' }).click();
      const apply = panel.getByRole('button', { name: 'Apply selected' });
      check(this.name, await apply.isDisabled(), 'opening a backup selects no changes');
      await panel.getByLabel('Video').check();
      await apply.click();
      await page.waitForFunction(async () => (await globalThis.__replayedClipSource.getSettings()).fps === 60);
      const saved = await page.evaluate(() => globalThis.__replayedClipSource.getSettings());
      check(this.name, saved.quality === 'high' && saved.bitrate_kbps === 40000 && saved.output_size === '1920x1080'
        && !saved.auto_record && !saved.mic_enabled && saved.watch_games.length === 3 && !saved.bookmark_hotkey,
        'only video settings were restored');
      const feedback = page.locator('.banner.notice');
      await feedback.waitFor();
      check(this.name, !/encode\./.test(await feedback.innerText()) && await feedback.evaluate(el =>
        el.getBoundingClientRect().top >= document.querySelector('main').getBoundingClientRect().bottom - 1),
        'confirmation uses setting names and reserves space outside the controls');
      const bitrate = page.getByLabel('Video bitrate (kbit/s)');
      await page.locator('.banner.notice').waitFor();
      check(this.name, (await bitrate.inputValue()) === '40000', 'the encoder reflects the restored quality preset');
      await panel.getByRole('button', { name: 'Review backup…' }).click();
      await panel.getByLabel('Hotkeys').check();
      check(this.name, await apply.isEnabled() && (await panel.innerText()).includes('10s before'),
        'the profile preview includes the lead time and hotkey differences can be applied');
      await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('button', { name: 'Settings backup' }).click();
    },
  },
  {
    name: '33-locate',
    title: 'choose a missing recording and cancel without changing the library',
    group: 'locate',
    fixture: { ...MISSING_FILES_FIXTURE, stats: statsFor(listClips.slice(0, 2), { missing_count: 1, missing_sessions: 1 }) },
    async verify(page) {
      await waitForThumbnails(page, 2);
      await showView(page, 'Storage');
      await page.getByRole('button', { name: 'Locate missing files…' }).click();
      const panel = page.locator('[data-region="locate"]');
      const select = panel.locator('select');
      await select.selectOption({ index: 1 });
      await panel.getByRole('button', { name: 'Choose original…' }).click();
      await page.waitForFunction(() => globalThis.__reconnectItem?.kind === 'session');
      const chosen = await page.evaluate(() => globalThis.__reconnectItem);
      check(this.name, chosen.id === 4 && chosen.stamp_ms === 81 && !('path' in chosen),
        'the selected recording uses its original identity and no webview path');
      check(this.name, await panel.isVisible() && (await select.locator('option').count()) === 2,
        'cancelling the file picker leaves both entries available');
      await panel.evaluate((el) => el.scrollIntoView({ block: 'center' }));
    },
  },
  {
    name: '32-encounters',
    title: 'choose a local log source separately from the game profile',
    group: 'encounters',
    fixture: SETTINGS_FIXTURE,
    async verify(page) {
      await showView(page, 'Settings');
      const section = page.locator('#settings-automatic');
      await section.getByRole('button', { name: 'Add World of Warcraft' }).click();
      const mode = section.getByLabel('Capture mode for World of Warcraft');
      await mode.selectOption('highlights');
      const integration = page.locator('#settings-games');
      await integration.getByRole('button', { name: 'Choose Logs folder' }).click();
      await integration.getByRole('button', { name: 'Disconnect logs' }).waitFor();
      check(this.name, await mode.inputValue() === 'highlights',
        'selecting the log folder preserves an unsaved profile');
      await section.getByRole('button', { name: 'Apply automatic recording' }).click();
      await page.waitForFunction(async () => (await globalThis.__replayedClipSource.getSettings()).watch_games.some(
        (game) => game.exe === 'Wow.exe'));
      const saved = await page.evaluate(() => globalThis.__replayedClipSource.getSettings());
      const game = saved.watch_games.find((g) => g.exe === 'Wow.exe');
      check(this.name, saved.warcraft_logs_enabled && game.capture.events.length === 1
        && game.capture.events[0].kind === 'boss_kill', 'encounter failures stay opt-in');
      await mode.evaluate((el) => el.scrollIntoView({ block: 'center' }));
    },
  },
  {
    name: '31-render-project',
    title: 'select a canvas, frame each cut, and cancel a render without losing edits',
    group: 'render-project',
    fixture: LIST_FIXTURE,
    async verify(page) {
      await waitForThumbnails(page, 6);
      await page.locator('input.pick').first().check();
      await page.getByRole('button', { name: 'Edit sequence' }).click();
      const editor = page.locator('[data-region=sequence-editor]');
      await editor.getByRole('button', { name: 'Duplicate' }).click();
      await editor.getByLabel('Output', { exact: true }).selectOption('portrait');
      await editor.getByLabel('Cut framing').selectOption('fill');
      const video = editor.locator('video');
      const preview = await video.evaluate((v) => ({ ratio: v.clientWidth / v.clientHeight, fit: getComputedStyle(v).objectFit }));
      check(this.name, Math.abs(preview.ratio - 9 / 16) < 0.01 && preview.fit === 'cover',
        'the selected cut previews a centered crop inside the portrait canvas');
      await editor.getByRole('button', { name: 'Render MP4' }).click();
      const stop = page.getByRole('button', { name: 'Cancel render' });
      await stop.waitFor();
      check(this.name, await page.evaluate(() => {
        const { cuts, framing } = globalThis.__renderedProject;
        return cuts.length === 2 && framing.aspect === 'portrait'
          && JSON.stringify(framing.fill) === '[false,true]';
      }), 'the full cut list and individual crop choices reach the renderer');
      await stop.click();
      await stop.waitFor({ state: 'hidden' });
      check(this.name, await editor.getByRole('button', { name: 'Render MP4' }).isEnabled()
        && await editor.getByLabel('Cut framing').inputValue() === 'fill',
        'cancelling keeps the edits available for another render');
      await page.setViewportSize({ width: 700, height: 600 });
      check(this.name, await editor.evaluate((el) => el.scrollWidth <= el.clientWidth + 1),
        'portrait controls fit a narrow desktop window');
      await page.setViewportSize({ width: 1280, height: 800 });
      await editor.evaluate((el) => { el.scrollTop = 0; });
    },
  },
  {
    name: '30-notifications',
    title: 'independent game event alerts and clip notifications',
    group: 'notifications',
    fixture: SETTINGS_FIXTURE,
    async verify(page) {
      await showView(page, 'Settings');
      const capture = page.locator('#settings-capture');
      await capture.getByLabel(/Record microphone/).check();
      await capture.getByLabel(/Force mono/).check();
      await capture.getByRole('button', { name: 'Apply capture' }).click();
      await page.locator('.banner.notice').waitFor();
      const area = page.locator('#settings-notifications');
      const clips = area.getByLabel(/when a clip is saved/);
      const events = area.getByLabel(/Show captured game events/);
      check(this.name, await clips.isChecked() && !(await events.isChecked()), 'game events start private');
      await clips.uncheck();
      await events.check();
      await area.getByRole('button', { name: 'Apply notifications' }).click();
      await page.waitForFunction(async () => (await globalThis.__replayedClipSource.getSettings()).event_notifications);
      const saved = await page.evaluate(() => globalThis.__replayedClipSource.getSettings());
      check(this.name, saved.mic_force_mono && saved.mic_enabled && !saved.clip_notifications && saved.event_notifications,
        'applying alerts keeps the chosen microphone settings');
      const nav = page.getByRole('navigation', { name: 'Settings sections' });
      for (const name of ['Hotkeys', 'Updates', 'Notifications']) {
        const button = nav.getByRole('button', { name, exact: true });
        await button.click();
        await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
        check(this.name, (await button.getAttribute('aria-current')) === 'true',
          `sub-navigation keeps ${name} selected after the page stops scrolling`);
      }
    },
  },
];

/**
 * Wait for the clip list's thumbnails to finish decoding, so a screenshot is never taken
 * with half a strip of pictures in it. A missing ffmpeg means they never arrive, which is
 * reported rather than waited on for ever.
 */
async function waitForThumbnails(page, count) {
  if (!mediaAvailable) return;
  await page
    .waitForFunction(
      (expected) => {
        const images = [...document.images];
        return images.length >= expected && images.every((image) => image.complete);
      },
      count,
      { timeout: 15_000 },
    )
    .catch(() => {});
}

/** Wait for the `<video>` to have decoded metadata, so `videoWidth` is not read too early. */
async function waitForMedia(page) {
  if (!mediaAvailable) return;
  await page
    .waitForFunction(() => (document.querySelector('video')?.readyState ?? 0) >= 1, null, {
      timeout: 15_000,
    })
    .catch(() => {});
}

/** Wait for the seek to have produced a frame; the check that it did happens in `verify`. */
async function waitForFrame(page) {
  if (!mediaAvailable) return;
  await page
    .waitForFunction(() => (document.querySelector('video')?.readyState ?? 0) >= 2, null, {
      timeout: 15_000,
    })
    .catch(() => {});
}

/** `0:05.184` → 5184. */
function msFromStamp(stamp) {
  const match = /(\d+):(\d\d)\.(\d{3})/.exec(stamp.trim());
  if (!match) return Number.NaN;
  return Number(match[1]) * 60_000 + Number(match[2]) * 1_000 + Number(match[3]);
}

// ---------------------------------------------------------------------------------------
// run
// ---------------------------------------------------------------------------------------

/** Exercise the real window-label entry point at each native logical size.
 * The fake IPC has no access to Tauri or devices. No camera permission is requested. */
async function checkOverlayWindows(browser, base) {
  log('\nRecording overlay sizes');
  for (const [label, width, height, controls = false] of [
    ['status-overlay', 300, 56],
    ['camera-overlay', 320, 180], ['camera-overlay', 256, 144],
    ['camera-status-overlay', 320, 236], ['camera-status-overlay', 256, 200],
    ['dashboard-portrait-overlay', 288, 392], ['dashboard-portrait-overlay', 288, 440, true],
    ['dashboard-landscape-overlay', 516, 240], ['dashboard-landscape-overlay', 516, 288, true],
  ]) {
    const page = await browser.newPage({ viewport: { width, height }, reducedMotion: 'reduce' });
    const name = `${label} ${width} × ${height}`;
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    try {
      await page.addInitScript(({ label, controls, status }) => {
        Object.defineProperty(navigator, 'mediaDevices', { value: undefined });
        globalThis.isTauri = true;
        globalThis.__TAURI_INTERNALS__ = {
          metadata: { currentWindow: { label } },
          async invoke(command, args) {
            if (command === 'recording_status') return status;
            if (command === 'dashboard_info') return {
              run_id: 8, controls, sources: 3, failed_sources: 0,
              clip_bytes: 41_943_040, clip_limit_bytes: 100_000_000_000,
            };
            if (command === 'dashboard_action' && controls) {
              globalThis.__dashboardAction = args;
              return;
            }
            throw new Error('Unexpected overlay command ' + command);
          },
        };
      }, { label, controls, status: {
        ...RECORDING_STATUS, matched_game: 'World of Warcraft', recorder_mode: 'buffer',
        pending_clips: 0, recent_events: ['boss_kill', 'bookmark', 'dragon', 'kill'].map((kind, i) =>
          ({ kind, offset_ms: 9000 - i * 1000 })),
      } });
      await page.goto(base);
      await page.locator('main[aria-label="Recording overlay"]').waitFor({ timeout: 5000 });
      if (label.startsWith('dashboard')) await page.getByText('Feeds 3 on').waitFor({ timeout: 5000 });
      if (controls) {
        await page.getByRole('button', { name: 'Bookmark' }).click();
        check(name, await page.evaluate(() => globalThis.__dashboardAction?.action === 'bookmark'
          && globalThis.__dashboardAction?.run_id === 8), 'the dashboard acts on the displayed run');
      }
      const overflow = await page.evaluate(async () => {
        await document.fonts.ready;
        return [...document.querySelectorAll('main, .strip, section, .recent, .info, .shortcuts, button')].some((el) => {
          const box = el.getBoundingClientRect();
          return el.scrollWidth > el.clientWidth + 1 || el.scrollHeight > el.clientHeight + 1
            || box.x < -1 || box.y < -1 || box.right > innerWidth + 1 || box.bottom > innerHeight + 1;
        });
      });
      check(name, !overflow && !errors.length, `${name} fits without clipping or page errors`);
    } catch (e) {
      check(name, false, `${name} failed: ${String(e)}`);
    } finally { await page.close(); }
  }
}

async function main() {
  log('replayed desktop — headless render');
  log(`  shots go to ${shotsDir}`);

  if (installBrowserOnly) {
    log('  --install-browser-only: downloading the headless Chromium shell');
    const install = spawnSync(
      process.execPath,
      [join(appDir, 'node_modules', 'playwright', 'cli.js'), 'install', 'chromium', '--only-shell'],
      { stdio: 'inherit', env: process.env },
    );
    process.exit(install.status ?? 1);
  }

  log('  building the screenshot frontend (vite build --mode shots)');
  const build = spawnSync(
    process.execPath,
    [join(appDir, 'node_modules', 'vite', 'bin', 'vite.js'), 'build', '--mode', 'shots', '--outDir', distDir, '--emptyOutDir'],
    { cwd: appDir, stdio: 'inherit' },
  );
  if (build.status !== 0) {
    log('  ! vite build failed');
    process.exit(build.status ?? 1);
  }

  mkdirSync(shotsDir, { recursive: true });
  mediaAvailable = buildMedia();

  log('  starting the static server for dist/ and the generated media');
  const { server, port } = await startServer();
  const base = `http://127.0.0.1:${port}`;

  const { chromium } = await import('playwright');
  let browser;
  try {
    browser = await chromium.launch({ timeout: 60_000 });
  } catch (error) {
    if (!/Executable doesn't exist/.test(String(error))) throw error;
    log('  the headless Chromium shell is not downloaded yet — installing it into target/');
    const install = spawnSync(
      process.execPath,
      [join(appDir, 'node_modules', 'playwright', 'cli.js'), 'install', 'chromium', '--only-shell'],
      { stdio: 'inherit', env: process.env },
    );
    if (install.status !== 0) {
      log('  ! the browser install failed; retry with `npm run shots -- --install-browser-only`');
      process.exit(install.status ?? 1);
    }
    browser = await chromium.launch({ timeout: 60_000 });
  }
  log(`  chromium: ${browser.version()}`);

  const groups = new Map();
  const shots = [];

  try {
    await checkOverlayWindows(browser, base);
    for (const state of states) {
      log('');
      log(`${state.name} — ${state.title}`);
      try {
        await runState(state);
      } catch (error) {
        // One broken state must not cost the screenshots of the others: photograph what is
        // there, record the failure, and carry on.
        check(state.name, false, `the state threw: ${String(error?.message ?? error).split('\n')[0]}`);
        const page = groups.get(state.group)?.page;
        if (page) {
          const file = join(shotsDir, `${state.name}.png`);
          try {
            await page.screenshot({ path: file });
            shots.push(file);
            log(`    → ${state.name}.png (taken after the failure, for diagnosis)`);
          } catch {
            log('    (the page is unusable; no screenshot)');
          }
        }
      }
    }

    async function runState(state) {
      const fresh = !groups.has(state.group);
      let freshPage = null;
      if (fresh) {
        const context = await browser.newContext({
          viewport: VIEWPORT,
          deviceScaleFactor: 1,
          colorScheme: 'dark',
          reducedMotion: 'reduce',
        });
        if (state.fixture) {
          await context.addInitScript(installMockSource, state.fixture);
        }
        const page = await context.newPage();
        const consoleErrors = [];
        page.on('console', (message) => {
          if (message.type() === 'error') {
            const url = message.location()?.url ?? '';
            consoleErrors.push(`${message.text()}${url ? ` (${url})` : ''}`);
          }
        });
        page.on('pageerror', (error) => consoleErrors.push(`pageerror: ${error.message}`));
        page.on('response', (response) => {
          if (response.status() >= 400) {
            consoleErrors.push(`${response.status()} ${response.url()}`);
          }
        });
        groups.set(state.group, { context, page, consoleErrors, shared: {} });
        freshPage = page;
      }

      const { page, consoleErrors, shared } = groups.get(state.group);
      if (freshPage) {
        // A group is one page load: the detail states have to run as one session, because
        // state 5 drags the handles and state 6 trims the range it made. Reloading between
        // them would reset the range to the whole clip and quietly test something else.
        await page.goto(`${base}${state.url ?? '/?test-clip-source=1'}`, { waitUntil: 'load' });
        // The window's first paint is whatever the components do on mount; wait for the
        // list's own text so a screenshot cannot be taken mid-render.
        await page.locator('[data-region=rail]').waitFor({ state: 'visible' });
        await page.waitForFunction(() => {
          const images = [...document.images];
          return images.length === 0 || images.every((image) => image.complete);
        });
        await page.waitForTimeout(150);
      }
      if (!mediaAvailable && state.group !== 'nomock') {
        report(state.name, 'ffmpeg was missing: the player is black and thumbnails are placeholders');
      }

      await state.verify.call(state, page, shared);

      const file = join(shotsDir, `${state.name}.png`);
      await page.screenshot({ path: file });
      shots.push(file);
      log(`    → ${state.name}.png`);

      for (const extra of state.extraShots ?? []) {
        const extraFile = join(shotsDir, `${extra.name}.png`);
        await page.locator(extra.selector).screenshot({ path: extraFile });
        shots.push(extraFile);
        log(`    → ${extra.name}.png`);
      }

      const { explained, surprises } = partitionErrors(state.name, consoleErrors);
      for (const { error, why } of explained) {
        report(state.name, `expected: ${error} — ${why}`);
      }
      if (surprises.length > 0) {
        check(state.name, false, `the page logged ${surprises.length} error(s): ${surprises[0].slice(0, 140)}`);
      } else {
        check(state.name, true, 'no console, page or HTTP errors beyond the ones the mock explains');
      }

      if (state.group === DETAIL_GROUP && state.name === '05-trim-partial') {
        await auditContrast(page, state.name);
      }
      if (state.group === 'overcap') {
        await auditContrast(page, state.name);
      }
    }
  } finally {
    await browser.close();
    server.close();
  }

  // -------------------------------------------------------------------------------------
  // did any of it actually render?
  // -------------------------------------------------------------------------------------

  log('');
  log('blank-detection (decoded pixels, not file sizes)');
  log(
    '  ' +
      'file'.padEnd(34) +
      'bytes'.padStart(9) +
      'dims'.padStart(11) +
      'unique'.padStart(8) +
      'modal'.padStart(7) +
      'lum'.padStart(7) +
      '  verdict',
  );

  for (const file of shots) {
    const name = file.slice(shotsDir.length + 1);
    let stats;
    try {
      stats = pngStats(file);
    } catch (error) {
      failures.push(`${name}: ${error.message}`);
      log(`  ${name.padEnd(34)}unreadable: ${error.message}`);
      continue;
    }
    const problems = [];
    if (stats.bytes < MIN_BYTES) problems.push(`only ${stats.bytes} bytes`);
    if (stats.uniqueColors < MIN_UNIQUE_COLORS) problems.push(`only ${stats.uniqueColors} distinct colours (a uniform pane has 1)`);
    if (stats.modalShare > MAX_MODAL_SHARE) problems.push(`${(stats.modalShare * 100).toFixed(1)}% of pixels are one colour`);
    if (stats.meanLuminance > MAX_MEAN_LUMINANCE) problems.push(`mean luminance ${stats.meanLuminance.toFixed(3)} is not a dark window`);
    if (stats.transparentPixels > 0) problems.push(`${stats.transparentPixels} transparent pixels`);

    const verdict = problems.length === 0 ? 'OK' : `BLANK/SUSPECT: ${problems.join('; ')}`;
    if (problems.length > 0) failures.push(`${name}: ${problems.join('; ')}`);
    log(
      '  ' +
        name.padEnd(34) +
        `${(stats.bytes / 1024).toFixed(0)} KiB`.padStart(9) +
        `${stats.width}x${stats.height}`.padStart(11) +
        String(stats.uniqueColors).padStart(8) +
        `${(stats.modalShare * 100).toFixed(1)}%`.padStart(7) +
        stats.meanLuminance.toFixed(3).padStart(7) +
        `  ${verdict}`,
    );
    log(`    ${' '.repeat(34)}dominant colour ${stats.modalColor}`);
  }

  log('');
  log(`${shots.length} screenshots, ${checks} checks, ${failures.length} failure(s)`);
  for (const failure of failures) log(`  ✗ ${failure}`);
  log('');
  log('what these screenshots do NOT prove: the Tauri shell (no window was opened), the');
  log('asset protocol (media came from this script\'s static server), or any Rust behaviour');
  log('(every command returned a fixture). See the header of scripts/shots.mjs.');

  process.exit(failures.length === 0 ? 0 : 1);
}

/** Print the contrast table and fail on anything that is not readable. */
/**
 * The text every state has to keep readable, and which panel each piece lives in.
 *
 * The selectors are scoped to the panel they describe rather than to `.panel` alone: the
 * sidebar's first panel is the recorder (added with the recording UI), and
 * `document.querySelector` would otherwise have measured the recorder's footnote where the
 * label says "storage warning" — an audit that silently checks the wrong element.
 */
const CONTRAST_LABELS = {
  '[data-region=library] .view-head h2': 'view heading',
  '[data-region=library] .view-head .muted': 'clip count',
  '.name': 'clip name',
  '.sub.muted': 'clip metadata',
  '.chip': 'fact chip',
  '.storage .verdict.bad': 'storage warning',
  '.storage .verdict.ok': 'storage verdict',
  '.storage dt': 'panel label',
  '.storage dd': 'panel value',
  '.storage .footnote': 'panel footnote',
  '.timeline .legend .muted': 'selection length',
  '.timeline .playhead-readout': 'playhead readout',
  '.timeline .hint': 'timeline hint',
  '.panel.trim .selection .mono': 'trim range',
  '.panel.trim .lossless': 'lossless note',
};

/** Print the contrast table and fail on anything that is not readable. */
async function auditContrast(page, state, extra = {}) {
  const table = await contrastAudit(page, { ...CONTRAST_LABELS, ...extra });
  log('    contrast audit (WCAG 2.1 AA: 4.5 normal text, 3.0 large)');
  for (const row of table) {
    if (row.missing) {
      report(state, `${row.label}: not present in this state`);
      continue;
    }
    const ok = row.ratio >= row.threshold;
    check(
      state,
      ok,
      `${row.label}: ${row.ratio}:1 (${row.foreground} on ${row.background}, ${row.fontSize}px) — needs ${row.threshold}`,
    );
  }
}

main().catch((error) => {
  log(`  ! ${error?.stack ?? error}`);
  process.exit(1);
});
