/**
 * The one place the frontend talks to the Rust side.
 *
 * Two things are worth knowing about this file:
 *
 * 1. **Arrow arguments are snake_case.** The commands are declared
 *    `#[tauri::command(rename_all = "snake_case")]`, so `trim_clip`'s parameters arrive as
 *    `start_ms` / `end_ms` — not the camelCase Tauri would use by default. A mismatch here
 *    is a runtime error ("missing required key start_ms") rather than a compile error on
 *    either side, which is why `ipc.test.ts` asserts the exact key names against a mocked
 *    `invoke`.
 * 2. **Playback goes through the asset protocol, not through a command.** `convertFileSrc`
 *    turns an absolute path into the `asset:` URL that `<video>` can play, and Tauri's
 *    protocol handler checks it against the scope configured in `tauri.conf.json` (and
 *    extended at runtime in `src/lib.rs`). There is no file server in this application,
 *    and opening a finished session grants only that validated video file.
 * 3. **Every failed command is written to the application's log here**, by the one wrapper
 *    below, before the rejection reaches the caller. The components turn failures into a
 *    banner for whoever is in front of the window; the log is for whoever is not, and a
 *    shipped window has no console anyone can read.
 */

import type { Annotation, VisualRegion, VisualHit, VisualTemplate } from './visual';
import { Channel, convertFileSrc, invoke as tauriInvoke } from '@tauri-apps/api/core';
import type {
  AppStatus,
  ClipDto,
  SequenceCut,
  SequenceFraming,
  CommandError,
  DeleteOutcome,
  DeleteSessionOutcome,
  ErrorCode,
  ClipAudioLayout,
  ExportAudioMix,
  ExportVideoEdits,
  ExportOutcome,
  GsiGame,
  GsiInstallOutcome,
  AudioDevices,
  GsiTarget,
  Health,
  MatchDto,
  PruneOutcome,
  RecordedClip,
  RecordingStatus,
  UpdatePreparation,
  SessionDto,
  SessionEvent,
  PortableSetup,
  SettingsDto,
  SettingsUpdate,
  StorageStats,
  ThumbnailRef,
  UpdateSettingsOutcome,
} from './types';

/**
 * The encoder settings, as `encoder_settings` and `update_encoder_settings` return them.
 *
 * Mirrors the Rust side's `[encode]` table (see `config.example.toml`): the vendor asked
 * for, the codec, the bitrate and the frame-rate ceiling, the output size, whether the frame
 * rate adapts to what the machine can sustain, whether the zero-copy path is wanted, and the
 * rate control and preset.
 *
 * `zero_copy` is three-valued on purpose: `null` is "use the hardware path when it is
 * there", which is not the same as `false` ("never use it"). The difference is the difference
 * between a default that works on every machine and one that refuses to start.
 */
export interface EncoderSettings {
  /** `"auto"`, `"nvenc"`, `"qsv"` or `"amf"`. */
  vendor: string;
  /** `"h264"` or `"hevc"`. */
  codec: string;
  bitrate_kbps: number;
  /** A ceiling, not a promise: `adapt_fps` may record at less. */
  fps: number;
  /** `""` for the native capture size, else `"WIDTHxHEIGHT"`. */
  output_size: string;
  adapt_fps: boolean;
  /** `null` means "use the hardware path when it is there". */
  zero_copy: boolean | null;
  rate_control: string;
  /** `""` for the encoder's own default. */
  preset: string;
  audio_bitrate_kbps: number;
}

/**
 * What the encoder that was selected can actually do.
 *
 * The panel reads this instead of offering the union of every vendor's knobs: an encoder
 * that has no CRF has no CRF, and a control that offers one and quietly drops it is worse
 * than no control at all.
 */
export interface EncoderCapabilities {
  /** The rate-control modes this encoder has: `cbr`, `vbr`, `crf`, `quality`. */
  rate_control_modes: string[];
  /** The presets this encoder has. Empty means it has none of its own. */
  presets: string[];
  /** False when the chosen path cannot scale — the output is the capture size. */
  supports_scaling: boolean;
  max_bitrate_kbps: number;
}

export interface MissingRecording {
  kind: 'clip' | 'session' | 'screenshot';
  id: number;
  stamp_ms: number;
  name: string;
  size_bytes: number;
}

export type TransferOperation = 'backup' | 'restore';
export interface TransferReport {
  folder: string | null;
  summary: {
    bytes: number;
    clips: number;
    screenshots: number;
    sessions: number;
    session_files: number;
    events: number;
  };
}

/** Which encoder the backend would use, and what it can do. */
export interface EncoderStatus {
  /** The vendor the settings ask for — `"auto"` means "probe this machine". */
  requested_vendor: string;
  /** The vendor that was actually chosen; `null` when none is available. */
  selected_vendor: string | null;
  /** The codec that was actually chosen; `null` when none is available. */
  selected_codec: string | null;
  capabilities: EncoderCapabilities;
  /** The backend's own explanation of the choice, in words. */
  message: string;
}

/**
 * One display the machine has, in `[capture] monitor` order.
 *
 * `refresh_hz` is `null` when the OS does not report a real rate — Windows answers 0 or 1
 * for a mode that inherits the display's default rate — and that is "unknown", not a rate
 * a person could pick from.
 */
export interface CaptureDisplay {
  index: number;
  width: number;
  height: number;
  /** The mode's refresh rate in Hz, or null when the OS does not report a real one. */
  refresh_hz: number | null;
}

/** The displays this machine has, and the one the capture is pointed at. */
export interface CaptureDisplays {
  displays: CaptureDisplay[];
  /** The index the capture is pointed at, or null when the settings could not be read. */
  selected: number | null;
}

/**
 * A diagnostics report, as `copy_diagnostics` returns it.
 *
 * `config` is the effective configuration with the secrets already redacted by the backend;
 * `log_tail` is the end of the application's log. The report is put on the clipboard by the
 * same command and is never sent anywhere: this application has no telemetry, and the point
 * of the button is that the user decides where it goes.
 */
export interface DiagnosticsReport {
  version: string;
  platform: string;
  generated_at: string;
  config: string;
  problems: string[];
  log_tail: string;
}

export type OverlayMode = 'status' | 'dashboard_portrait' | 'dashboard_landscape' | 'camera' | 'camera_status';
export interface OverlayPlacement {
  mode: OverlayMode;
  display: number;
  corner: 'top_left' | 'top_right' | 'bottom_left' | 'bottom_right';
  camera_size?: 'standard' | 'compact';
  controls?: boolean;
}
export interface DashboardInfo {
  controls: boolean;
  run_id: number | null;
  clip_bytes: number | null;
  clip_limit_bytes: number;
  sources: number;
  failed_sources: number;
}
export type DashboardAction = 'clip' | 'bookmark';

export interface OverlayOptions { displays: string[]; active: OverlayPlacement | null }

/** The commands this window can call, as an interface. */
export interface ClipSource {
  overlayOptions(): Promise<OverlayOptions>;
  setOverlay(placement: OverlayPlacement | null): Promise<void>;
  dashboardInfo(): Promise<DashboardInfo>;
  dashboardAction(runId: number, action: DashboardAction): Promise<void>;
  cameraOverlayReady(): Promise<void>;
  cameraOverlayLost(): Promise<void>;
  listClips(): Promise<ClipDto[]>;
  setClipTrashed(id: number, createdAtMs: number, trashed: boolean): Promise<void>;
  updateCollection(sources: [number, number][], name: string, add: boolean): Promise<void>;
  assembleSequence(cuts: SequenceCut[]): Promise<ClipDto>;
  renderSequence(cuts: SequenceCut[], framing: SequenceFraming, jobId: number): Promise<ClipDto | null>;
  protectProjectSources(sources: [number, number][]): Promise<void>;
  importClip(jobId: number): Promise<ClipDto | null>;
  transferLibrary(operation: TransferOperation, jobId: number, progress: (bytes: [number, number]) => void): Promise<TransferReport | null>;
  cancelTransfer(jobId: number): Promise<void>;
  storageStats(): Promise<StorageStats>;
  listMissing(): Promise<MissingRecording[]>;
  reconnectRecording(item: MissingRecording, jobId: number, progress: (bytes: [number, number]) => void): Promise<boolean>;
  setFavourite(id: number, createdAtMs: number, favourite: boolean): Promise<ClipDto>;
  /** Set the clip's display title (blank clears it). The file keeps its name. */
  setClipTitle(id: number, createdAtMs: number, title: string): Promise<ClipDto>;
  /** Replace the clip's tags. */
  setClipTags(id: number, createdAtMs: number, tags: string[]): Promise<ClipDto>;
  /** Put the clip's file on the system clipboard, as a file. */
  copyClipToClipboard(id: number, createdAtMs: number): Promise<void>;
  /** Show the clip's file in the system file manager. */
  revealClip(id: number, createdAtMs: number): Promise<void>;
  /** Start a native drag of the clip's file out of the window. */
  dragClipOut(id: number, createdAtMs: number): Promise<void>;
  trimClip(id: number, createdAtMs: number, startMs: number, endMs: number): Promise<ClipDto>;
  thumbnail(id: number, atMs: number): Promise<ThumbnailRef>;
  deleteClip(id: number, createdAtMs: number): Promise<DeleteOutcome>;
  /**
   * Remove the index rows whose files are gone, from both libraries. This is the one command
   * that rewrites the index from the filesystem's evidence, so the Storage panel asks for
   * confirmation first; the row's files are already gone and nothing here deletes anything.
   *
   * Refused when the clips directory cannot be read (an offline or unmounted directory looks
   * exactly like a library whose clips were all deleted), and a session that is still recording
   * is never removed.
   */
  pruneMissing(): Promise<PruneOutcome>;
  /**
   * Combine whole clips into one, losslessly. At least two, each once; every one must be on disk
   * and inside the library, and they must share a stream layout — mixed codecs or sizes are
   * refused rather than concatenated into a file with a truncated track.
   */
  combineClips(sources: [number, number][]): Promise<ClipDto>;
  /**
   * Export a new file beside the clip. This copy stays outside the library storage cap.
   * The IPC request contains only clip identities and typed edits.
   */
  exportClip(
    id: number, createdAtMs: number, preset: string, audio?: ExportAudioMix, video?: ExportVideoEdits,
  ): Promise<ExportOutcome>;
  clipAudioLayout(id: number, createdAtMs: number): Promise<ClipAudioLayout>;
  /**
   * Take one frame of the configured capture target and save it as a PNG in the library.
   *
   * Async on the backend side: it waits for the display to present a frame. A target that never
   * presents (a minimised window, a display that went away) fails after a bounded wait.
   */
  screenshotNow(): Promise<ClipDto>;
  /**
   * Show the application's data directory in the system file manager — the folder holding the
   * clips, the sessions, the index, the log and `config.toml`.
   */
  openDataDir(): Promise<void>;
  /**
   * Sessions: one recording, the file it was concatenated into, and the markers on its
   * timeline. Read-only apart from the favourite flag and deletion — the engine that writes
   * a session is the recorder, not this window.
   */
  listSessions(): Promise<SessionDto[]>;
  sessionDetail(sessionId: number): Promise<SessionDto>;
  /**
   * A session's markers, in media-time order. `offset_ms` is media time from the session's
   * start, computed by the store; nothing here recomputes it against the wall clock.
   * An empty list is a real answer — a session nobody tagged has no markers.
   */
  sessionEvents(sessionId: number): Promise<SessionEvent[]>;
  /**
   * A session split into its matches (Full Match segments), each with its markers and, for
   * League, the end-of-game scoreboard. Empty for a session with no game markers.
   */
  sessionMatches(sessionId: number): Promise<MatchDto[]>;
  sessionVideo(sessionId: number, startedAtMs: number): Promise<string>;
  sessionFrame(sessionId: number, startedAtMs: number, atMs: number): Promise<ArrayBuffer>;
  sampleVisual(sessionId: number, startedAtMs: number, atMs: number, region: VisualRegion): Promise<VisualTemplate>;
  scanVisual(sessionId: number, startedAtMs: number, jobId: number, templates: VisualTemplate[], threshold: number,
    cooldownMs: number, onProgress: (progress: number) => void): Promise<VisualHit[]>;
  cancelVisual(jobId: number): Promise<void>;
  editMarkers(sessionId: number, startedAtMs: number, additions: Annotation[], removeIds: number[]): Promise<number>;
  /** Cut one match out of a **finished** session as a clip. */
  extractMatch(sessionId: number, startedAtMs: number, matchIndex: number): Promise<ClipDto>;
  extractHighlights(sessionId: number, startedAtMs: number, matchIndex: number | null, kinds: string[], beforeSecs: number, afterSecs: number): Promise<ClipDto>;
  setSessionFavourite(sessionId: number, startedAtMs: number, favourite: boolean): Promise<SessionDto>;
  /** Delete a session: its row, then its segments and its recorded file. */
  deleteSession(sessionId: number, startedAtMs: number): Promise<DeleteSessionOutcome>;
  /** Cut a clip out of a **finished** session, losslessly. Refused while it is recording. */
  extractClip(sessionId: number, startedAtMs: number, startMs: number, endMs: number): Promise<ClipDto>;
  /**
   * The settings the window shows and edits (`config.toml`, read at startup everywhere
   * else). Read-only apart from `updateSettings` — the engine that writes a session is
   * the recorder, not this window.
   */
  getSettings(): Promise<SettingsDto>;
  exportSetup(): Promise<string | null>;
  previewSetup(): Promise<PortableSetup | null>;
  /**
   * Validate and write edited keys. Every field optional; absent fields are left alone.
   * `storage.clips_dir` applies immediately (future writes); fps, output size, mic and
   * auto-record persist and take effect on the next recorder start.
   */
  updateSettings(update: SettingsUpdate): Promise<UpdateSettingsOutcome>;
  /**
   * The native folder picker, run by the backend, for the clips directory.
   *
   * The backend runs it rather than the window so that the folder it returns is one it
   * has *approved*: only a directory the user picked in the OS dialog is ever added to
   * the asset-protocol read scope, so a path typed into the panel cannot widen what the
   * webview may read. The chosen path comes back for the panel to show and apply.
   */
  chooseClipsDir(): Promise<string>;
  /** A native picker returns a file name only. Cancel leaves the draft unchanged. */
  chooseGameExe(): Promise<string | null>;
  /**
   * Recording, through the same engine the CLI drives (`replayed-recorder`). These four
   * are the only commands that make the shell capture anything, and none of them is
   * called by this window on its own initiative: the user presses the button.
   */
  startRecording(): Promise<RecordingStatus>;
  startScreenRecording(desktopAudio: boolean): Promise<RecordingStatus>;
  stopRecording(): Promise<RecordingStatus>;
  recordingStatus(): Promise<RecordingStatus>;
  clipNow(): Promise<RecordedClip>;
  /**
   * The half of the shell that is not a window: the clip hotkey (the chord, and whether a
   * listener is really installed), where `config.toml` was read from, and what closing the
   * window does. Read once when the window opens — none of it changes while it runs.
   */
  appStatus(): Promise<AppStatus>;
  /**
   * Write a frontend error into the application's log, beside the backend's own.
   *
   * It is on this surface rather than called through `invoke` directly because the suite below
   * cross-checks these methods against the handler list in `lib.rs`: a command reached one way on
   * one side and another way on the other is exactly what that guard exists to catch.
   */
  /** Recorder, encoder, disk, event sources and the log's recent problems. */
  health(): Promise<Health>;
  /**
   * The encoder settings, as the backend reads them (`[encode]` in `config.toml`).
   *
   * Read-only apart from `updateEncoderSettings`: the engine that writes a recording is the
   * recorder, not this window.
   */
  encoderSettings(): Promise<EncoderSettings>;
  /**
   * Validate and write the encoder settings, and answer with the values that were written.
   *
   * The shell merges these edits with the latest settings under the config lock,
   * then validates the whole combination. Restore defaults sends every field.
   */
  updateEncoderSettings(settings: Partial<EncoderSettings>): Promise<EncoderSettings>;
  /**
   * Which encoder the backend would use, and what it can do.
   *
   * The capabilities belong to the encoder that was *selected*, not to the union of every
   * vendor's: the panel offers only the modes and presets this one has.
   */
  encoderStatus(): Promise<EncoderStatus>;
  /**
   * The displays this machine has, and the one the capture is pointed at.
   *
   * Read so the framerate setting can be made against the display's own refresh rate: a
   * capture rate above the display's rate buys nothing, because the display has nothing
   * new to show. The list is empty off Windows, where there is no screen to enumerate.
   */
  captureDisplays(): Promise<CaptureDisplays>;
  /**
   * Assemble a diagnostics report, put it on the clipboard, and answer with it.
   *
   * Nothing is sent anywhere: the report is on the clipboard and the user pastes it wherever
   * they want to. This application has no telemetry, and the report says so.
   */
  copyDiagnostics(): Promise<DiagnosticsReport>;
  /** Which of CS2 / Dota 2 Steam has installed, and whether the cfg is already there. */
  gsiTargets(): Promise<GsiTarget[]>;
  /** The active microphones and outputs, for the settings pickers. */
  listAudioDevices(): Promise<AudioDevices>;
  /**
   * Write the Game State Integration cfg into that game's detected folder. Only the game is
   * sent: the backend finds and validates the directory itself.
   */
  installGsiCfg(game: GsiGame): Promise<GsiInstallOutcome>;
  logFromFrontend(level: 'error' | 'warn' | 'info', message: string, detail: string): Promise<void>;
  /** An `asset:` URL for an absolute path, for `<video>` and `<img>`. */
  assetUrl(path: string): string;
}

/**
 * `invoke`, with every failure named in the application's log as it goes past.
 *
 * One wrapper rather than a `logFromFrontend` call at each `catch` in the components, and
 * for the reason this file exists at all: the boundary is the only place every command
 * passes through. `App.svelte` alone has sixteen `catch` blocks that turn a rejection into
 * a banner, the settings panel has another, and a `catch` written next month would have to
 * remember to log. Here it cannot be forgotten, and the command's own name goes with it.
 *
 * It still rejects. The banner belongs to the user, the log line to the maintainer, and a
 * failed command has to reach the code that decides what to say about it.
 */
async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    // Same arity as a direct `invoke`: `ipc.test.ts` asserts which commands are called with
    // no arguments at all, and passing a stray `undefined` would blur that.
    const answer =
      args === undefined ? await tauriInvoke<T>(command) : await tauriInvoke<T>(command, args);
    // An answer ends an episode of failing: the next failure is news again.
    lastFailure.delete(command);
    return answer;
  } catch (err) {
    // Not through the log's own command: if `log_from_frontend` fails there is nowhere left
    // to say so, and reporting it through itself is a rejection loop.
    if (command !== 'log_from_frontend') logFailure(command, err);
    throw err;
  }
}

/**
 * Refusals that are the user's own answer rather than a fault, by command and error code.
 *
 * The health page's "recent problems" reads the log's tail for `ERROR` and `WARN` lines, so a
 * line written at the wrong level is a false problem on that page: cancelling the folder
 * picker is `InvalidInput` ("no folder was chosen") and nothing is wrong. These are written at
 * `info`. The list is by command *and* code, not by code alone, so a real `InvalidInput` from
 * any other command is still an error.
 */
const EXPECTED_REFUSALS: Record<string, ErrorCode[]> = {
  choose_clips_dir: ['invalid_input'],
  scan_visual: ['recording_active', 'scan_busy'],
  // "A recording is running": the answer that sends the updater to ask the user, not a fault.
  prepare_for_update: ['recording_active'],
  install_update: ['recording_active'],
};

/** The last failure logged for each command, to say a repeating one once. */
const lastFailure = new Map<string, string>();

/**
 * Write a failed command into the application log, once per episode.
 *
 * The recorder status is read every half second and the health page every five. A command that
 * keeps failing (a poisoned lock, say) would write two error lines a second for as long as it
 * lasted, and the log's tail is 256 KiB: the one real error from an hour ago would be pushed out
 * of the health page by lines saying the same thing. So an identical failure of the same command
 * is logged the first time and not again until that command has answered once.
 */
function logFailure(command: string, err: unknown): void {
  const detail = errorMessage(err);
  if (lastFailure.get(command) === detail) return;
  lastFailure.set(command, detail);
  const code = errorCode(err);
  const expected = code !== null && (EXPECTED_REFUSALS[command] ?? []).includes(code);
  void tauriInvoke('log_from_frontend', {
    level: expected ? 'info' : 'error',
    message: `${command} failed`,
    detail,
  }).catch(() => {});
}

/** The real IPC, backed by the Tauri runtime. */
export const tauriIpc: ClipSource = {
  overlayOptions: () => invoke<OverlayOptions>('overlay_options'),
  setOverlay: (placement) => invoke<void>('set_overlay', { placement }),
  dashboardInfo: () => invoke<DashboardInfo>('dashboard_info'),
  dashboardAction: (runId, action) => invoke<void>('dashboard_action', { run_id: runId, action }),
  cameraOverlayReady: () => invoke<void>('camera_overlay_ready'),
  cameraOverlayLost: () => invoke<void>('camera_overlay_lost'),
  listClips: () => invoke<ClipDto[]>('list_clips'),
  setClipTrashed: (id, createdAtMs, trashed) => invoke<void>('set_clip_trashed', { id, created_at_ms: createdAtMs, trashed }),
  updateCollection: (sources, name, add) => invoke<void>('update_collection', { sources, name, add }),
  assembleSequence: (cuts) => invoke<ClipDto>('assemble_sequence', { cuts }),
  renderSequence: (cuts, framing, jobId) =>
    invoke<ClipDto | null>('render_sequence', { cuts, framing, job_id: jobId }),
  protectProjectSources: (sources) => invoke<void>('protect_project_sources', { sources }),
  importClip: (jobId) => invoke<ClipDto | null>('import_clip', { job_id: jobId }),
  transferLibrary: (operation, jobId, onProgress) => invoke<TransferReport | null>('transfer_library', {
    operation, job_id: jobId, progress: new Channel<[number, number]>(onProgress),
  }),
  cancelTransfer: (jobId) => invoke<void>('cancel_transfer', { job_id: jobId }),
  storageStats: () => invoke<StorageStats>('storage_stats'),
  listMissing: () => invoke<MissingRecording[]>('list_missing'),
  reconnectRecording: ({ kind, id, stamp_ms }, jobId, onProgress) => invoke<boolean>('reconnect_recording', {
    selection: { kind, id, stamp_ms }, job_id: jobId, progress: new Channel<[number, number]>(onProgress),
  }),
  setFavourite: (id, createdAtMs, favourite) => invoke<ClipDto>('set_favourite', { id, created_at_ms: createdAtMs, favourite }),
  setClipTitle: (id, createdAtMs, title) => invoke<ClipDto>('set_clip_title', { id, created_at_ms: createdAtMs, title }),
  setClipTags: (id, createdAtMs, tags) => invoke<ClipDto>('set_clip_tags', { id, created_at_ms: createdAtMs, tags }),
  copyClipToClipboard: (id, createdAtMs) => invoke<void>('copy_clip_to_clipboard', { id, created_at_ms: createdAtMs }),
  revealClip: (id, createdAtMs) => invoke<void>('reveal_clip', { id, created_at_ms: createdAtMs }),
  dragClipOut: (id, createdAtMs) => invoke<void>('drag_clip_out', { id, created_at_ms: createdAtMs }),
  trimClip: (id, createdAtMs, startMs, endMs) =>
    invoke<ClipDto>('trim_clip', { id, created_at_ms: createdAtMs, start_ms: startMs, end_ms: endMs }),
  thumbnail: (id, atMs) => invoke<ThumbnailRef>('thumbnail', { id, at_ms: atMs }),
  deleteClip: (id, createdAtMs) => invoke<DeleteOutcome>('delete_clip', { id, created_at_ms: createdAtMs }),
  pruneMissing: () => invoke<PruneOutcome>('prune_missing'),
  combineClips: (sources) => invoke<ClipDto>('combine_clips', { sources }),
  clipAudioLayout: (id, createdAtMs) => invoke<ClipAudioLayout>('clip_audio_layout', { id, created_at_ms: createdAtMs }),
  exportClip: (id, createdAtMs, preset, audio, video) =>
    invoke<ExportOutcome>('export_clip', { id, created_at_ms: createdAtMs, preset, audio: audio ?? null, video: video ?? null }),
  openDataDir: () => invoke<void>('open_data_dir'),
  screenshotNow: () => invoke<ClipDto>('screenshot_now'),
  listSessions: () => invoke<SessionDto[]>('list_sessions'),
  sessionDetail: (sessionId) => invoke<SessionDto>('session_detail', { session_id: sessionId }),
  sessionEvents: (sessionId) =>
    invoke<SessionEvent[]>('session_events', { session_id: sessionId }),
  sessionMatches: (sessionId) =>
    invoke<MatchDto[]>('session_matches', { session_id: sessionId }),
  sessionVideo: (sessionId, startedAtMs) => invoke<string>('session_video', {
    session_id: sessionId, started_at_ms: startedAtMs,
  }),
  sessionFrame: (sessionId, startedAtMs, atMs) => invoke<ArrayBuffer>('session_frame', {
    session_id: sessionId, started_at_ms: startedAtMs, at_ms: atMs,
  }),
  sampleVisual: (sessionId, startedAtMs, atMs, region) => invoke<VisualTemplate>('sample_visual', {
    session_id: sessionId, started_at_ms: startedAtMs, at_ms: atMs, region,
  }),
  scanVisual: (sessionId, startedAtMs, jobId, templates, threshold, cooldownMs, onProgress) =>
    invoke<VisualHit[]>('scan_visual', {
      session_id: sessionId, started_at_ms: startedAtMs, job_id: jobId, templates, threshold, cooldown_ms: cooldownMs,
      progress: new Channel<number>(onProgress),
    }),
  cancelVisual: (jobId) => invoke<void>('cancel_visual', { job_id: jobId }),
  editMarkers: (sessionId, startedAtMs, additions, removeIds) => invoke<number>('edit_markers', {
    session_id: sessionId, started_at_ms: startedAtMs, additions, remove_ids: removeIds,
  }),
  extractHighlights: (sessionId, startedAtMs, matchIndex, kinds, beforeSecs, afterSecs) =>
    invoke<ClipDto>('extract_highlights', {
      session_id: sessionId, started_at_ms: startedAtMs, match_index: matchIndex, kinds, before_secs: beforeSecs, after_secs: afterSecs,
    }),
  extractMatch: (sessionId, startedAtMs, matchIndex) =>
    invoke<ClipDto>('extract_match', { session_id: sessionId, started_at_ms: startedAtMs, match_index: matchIndex }),
  setSessionFavourite: (sessionId, startedAtMs, favourite) =>
    invoke<SessionDto>('set_session_favourite', { session_id: sessionId, started_at_ms: startedAtMs, favourite }),
  deleteSession: (sessionId, startedAtMs) =>
    invoke<DeleteSessionOutcome>('delete_session', { session_id: sessionId, started_at_ms: startedAtMs }),
  extractClip: (sessionId, startedAtMs, startMs, endMs) =>
    invoke<ClipDto>('extract_clip', { session_id: sessionId, started_at_ms: startedAtMs, start_ms: startMs, end_ms: endMs }),
  startRecording: () => invoke<RecordingStatus>('start_recording'),
  startScreenRecording: (desktopAudio) => invoke<RecordingStatus>('start_screen_recording', { desktop_audio: desktopAudio }),
  stopRecording: () => invoke<RecordingStatus>('stop_recording'),
  recordingStatus: () => invoke<RecordingStatus>('recording_status'),
  clipNow: () => invoke<RecordedClip>('clip_now'),
  appStatus: () => invoke<AppStatus>('app_status'),
  getSettings: () => invoke<SettingsDto>('get_settings'),
  exportSetup: () => invoke<string | null>('export_setup'),
  previewSetup: () => invoke<PortableSetup | null>('preview_setup'),
  updateSettings: (update: SettingsUpdate) =>
    invoke<UpdateSettingsOutcome>('update_settings', { update }),
  chooseClipsDir: () => invoke<string>('choose_clips_dir'),
  chooseGameExe: () => invoke<string | null>('choose_game_exe'),
  health: () => invoke<Health>('health'),
  encoderSettings: () => invoke<EncoderSettings>('encoder_settings'),
  updateEncoderSettings: (settings: Partial<EncoderSettings>) =>
    invoke<EncoderSettings>('update_encoder_settings', { settings }),
  encoderStatus: () => invoke<EncoderStatus>('encoder_status'),
  captureDisplays: () => invoke<CaptureDisplays>('capture_displays'),
  copyDiagnostics: () => invoke<DiagnosticsReport>('copy_diagnostics'),
  gsiTargets: () => invoke<GsiTarget[]>('gsi_targets'),
  listAudioDevices: () => invoke<AudioDevices>('list_audio_devices'),
  installGsiCfg: (game) => invoke<GsiInstallOutcome>('install_gsi_cfg', { game }),
  logFromFrontend: (level, message, detail) =>
    invoke<void>('log_from_frontend', { level, message, detail }),
  assetUrl: (path) => convertFileSrc(path),
};

/**
 * Get the recording out of the way of an update install (`prepare_for_update`).
 *
 * The updater's installer ends this process, so a recording that is running is cut off where it
 * stands. The window asks here before it installs, and installs only when this resolved:
 *
 * - nothing recording: resolves with both flags false;
 * - recording and `stopRecording` false: **rejects** with code `recording_active` and touches
 *   nothing, which is how the window finds out it has to ask the user;
 * - recording and `stopRecording` true: the recording is stopped and finalised as the Stop
 *   button does it, and this resolves with `stopped` true. A stop that fails rejects.
 *
 * A function of its own rather than a `ClipSource` method: the source is the seam the library
 * and recorder views are driven through (and that the screenshot harness fakes), and the
 * updater has its own check and install flow.
 */
export function prepareForUpdate(stopRecording: boolean): Promise<UpdatePreparation> {
  return invoke<UpdatePreparation>('prepare_for_update', { stop_recording: stopRecording });
}

/** Only display metadata and a handle to the shell's verified release location cross IPC. */
export interface CheckedUpdate {
  rid: number;
  current_version: string;
  version: string;
  notes: string | null;
  date: string | null;
}

export function checkUpdate(): Promise<CheckedUpdate | null> {
  return invoke<CheckedUpdate | null>('check_update');
}

/** Install the checked offer through the shell's final recorder guard. */
export function installUpdate(rid: number, progress: Channel<[number, number | null]>): Promise<void> {
  return invoke<void>('install_update', { rid, progress });
}

/**
 * Whether a rejection is one of our structured command errors.
 *
 * Tauri hands the serialised error straight back to the caller, so the value reaching a
 * `catch` is a plain object with `code` and `message` — not an `Error` instance, and not
 * carrying a stack.
 */
export function isCommandError(err: unknown): err is CommandError {
  if (typeof err !== 'object' || err === null) return false;
  const candidate = err as { code?: unknown; message?: unknown };
  return typeof candidate.code === 'string' && typeof candidate.message === 'string';
}

/** The error class, or `null` if this is not one of ours. */
export function errorCode(err: unknown): ErrorCode | null {
  return isCommandError(err) ? err.code : null;
}

/**
 * A message worth putting in front of the user.
 *
 * Tauri rejections arrive in three shapes — our `CommandError`, a string, or a plain
 * `Error` from the runtime itself (a command that is not registered rejects with a string
 * like "Command not found") — and none of them should render as "[object Object]".
 */
export function errorMessage(err: unknown): string {
  if (isCommandError(err)) return err.message;
  if (typeof err === 'string') return err;
  if (err instanceof Error) return err.message;
  if (err === null || err === undefined) return 'The command failed for an unknown reason.';
  try {
    return JSON.stringify(err);
  } catch {
    return String(err);
  }
}
