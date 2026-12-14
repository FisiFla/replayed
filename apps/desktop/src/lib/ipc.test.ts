/**
 * The IPC layer, driven against a mocked Tauri runtime.
 *
 * The Tauri `invoke`/`convertFileSrc` calls are the one boundary in the frontend that
 * neither TypeScript nor Rust can check for the other side. A command renamed in Rust, or
 * an argument sent as `startMs` where the command declares `start_ms`, fails at runtime —
 * in a window nobody is watching. So this file asserts the boundary itself:
 *
 * 1. the exact command names and argument keys that go over the wire, and
 * 2. that `ipc.ts` and `src-tauri/src/lib.rs` agree — the names match the
 *    `generate_handler!` list, and the argument keys match the Rust parameters, which are
 *    read straight out of the Rust source.
 */

import { readFileSync } from 'node:fs';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async () => ({})),
  Channel: class { constructor(public onmessage: (n: number) => void) {} },
  convertFileSrc: vi.fn((path: string) => `asset://localhost/${encodeURIComponent(path)}`),
}));

import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { checkUpdate, errorCode, errorMessage, isCommandError, installUpdate, prepareForUpdate, tauriIpc } from './ipc';
import type { EncoderSettings } from './ipc';

const mockedInvoke = vi.mocked(invoke);
const progress = {} as Parameters<typeof installUpdate>[1];
const mockedConvert = vi.mocked(convertFileSrc);

const LIB_RS = readFileSync(new URL('../../src-tauri/src/lib.rs', import.meta.url), 'utf8');

/** The encoder settings the wire assertions below travel with. */
const ENCODER_SETTINGS: EncoderSettings = {
  vendor: 'nvenc',
  codec: 'hevc',
  bitrate_kbps: 20000,
  fps: 60,
  output_size: '1920x1080',
  adapt_fps: true,
  zero_copy: null,
  rate_control: 'cbr',
  preset: 'p4',
  audio_bitrate_kbps: 192,
};

/** The command names registered in `generate_handler![...]`. */
function registeredCommands(): string[] {
  const block = /generate_handler!\[([\s\S]*?)\]/.exec(LIB_RS)?.[1] ?? '';
  return block
    .split(',')
    .map((name) => name.trim())
    .filter((name) => name.length > 0);
}

/** The parameter names of a `#[tauri::command]` function, without the ones the
 * runtime injects: `State` (the application state) and `AppHandle` (for the asset
 * scope) are not sent over `invoke`, so the frontend must not send them either. */
function rustParameters(command: string): string[] {
  // A command returning unit can end its signature at the opening brace.
  const body = new RegExp(`fn ${command}\\(([\\s\\S]*?)\\)\\s*(?:->|\\{)`).exec(LIB_RS)?.[1];
  if (body === undefined) throw new Error(`Missing Rust signature for ${command}`);
  // `:[^:]` — a path like `commands::SettingsUpdate` must not read as a parameter
  // named `commands`.
  return [...body.matchAll(/(\w+)\s*:(?!:)/g)]
    .map((match) => match[1] ?? '')
    .filter((name) => name !== 'state' && name !== 'app' && name !== 'window' && name !== 'webview');
}

/** Run one IPC call and return the first argument `invoke` was handed. */
async function wireName(call: () => Promise<unknown>): Promise<string> {
  mockedInvoke.mockClear();
  await call();
  const [name] = mockedInvoke.mock.calls[0] ?? [];
  return String(name);
}

/** Run one IPC call and return the second argument `invoke` was handed. */
async function wireArgs(call: () => Promise<unknown>): Promise<Record<string, unknown>> {
  mockedInvoke.mockClear();
  await call();
  const [, args] = mockedInvoke.mock.calls[0] ?? [];
  return (args ?? {}) as Record<string, unknown>;
}

beforeEach(() => {
  mockedInvoke.mockClear();
  mockedConvert.mockClear();
});

describe('the command names', () => {
  it('calls each command by the name the Rust side registers', async () => {
    expect(await wireName(() => tauriIpc.listClips())).toBe('list_clips');
    expect(await wireName(() => tauriIpc.storageStats())).toBe('storage_stats');
    expect(await wireName(() => tauriIpc.setFavourite(1, 1500, true))).toBe('set_favourite');
    expect(await wireName(() => tauriIpc.setClipTitle(1, 1500, 'x'))).toBe('set_clip_title');
    expect(await wireName(() => tauriIpc.setClipTags(1, 1500, ['x']))).toBe('set_clip_tags');
    expect(await wireName(() => tauriIpc.copyClipToClipboard(1, 1500))).toBe('copy_clip_to_clipboard');
    expect(await wireName(() => tauriIpc.revealClip(1, 1500))).toBe('reveal_clip');
    expect(await wireName(() => tauriIpc.dragClipOut(1, 1500))).toBe('drag_clip_out');
    expect(await wireName(() => tauriIpc.trimClip(1, 1500, 0, 100))).toBe('trim_clip');
    expect(await wireName(() => tauriIpc.thumbnail(1, 0))).toBe('thumbnail');
    expect(await wireName(() => tauriIpc.deleteClip(1, 1500))).toBe('delete_clip');
    expect(await wireName(() => tauriIpc.pruneMissing())).toBe('prune_missing');
    expect(await wireName(() => tauriIpc.combineClips([[1, 1500], [2, 1600]]))).toBe('combine_clips');
    expect(await wireName(() => tauriIpc.exportClip(1, 123, 'gif'))).toBe('export_clip');
    expect(await wireName(() => tauriIpc.openDataDir())).toBe('open_data_dir');
    expect(await wireName(() => tauriIpc.screenshotNow())).toBe('screenshot_now');
    expect(await wireName(() => tauriIpc.listSessions())).toBe('list_sessions');
    expect(await wireName(() => tauriIpc.sessionDetail(1))).toBe('session_detail');
    expect(await wireName(() => tauriIpc.sessionEvents(1))).toBe('session_events');
    expect(await wireName(() => tauriIpc.sessionMatches(1))).toBe('session_matches');
    expect(await wireName(() => tauriIpc.extractMatch(1, 50, 0))).toBe('extract_match');
    expect(await wireName(() => tauriIpc.setSessionFavourite(1, 50, true))).toBe(
      'set_session_favourite',
    );
    expect(await wireName(() => tauriIpc.deleteSession(1, 50))).toBe('delete_session');
    expect(await wireName(() => tauriIpc.extractClip(1, 50, 0, 1_000))).toBe('extract_clip');
    expect(await wireName(() => tauriIpc.startRecording())).toBe('start_recording');
    expect(await wireName(() => tauriIpc.stopRecording())).toBe('stop_recording');
    expect(await wireName(() => tauriIpc.recordingStatus())).toBe('recording_status');
    expect(await wireName(() => tauriIpc.clipNow())).toBe('clip_now');
    expect(await wireName(() => tauriIpc.appStatus())).toBe('app_status');
    expect(await wireName(() => tauriIpc.getSettings())).toBe('get_settings');
    expect(await wireName(() => tauriIpc.updateSettings({ fps: 30 }))).toBe('update_settings');
    expect(await wireName(() => tauriIpc.health())).toBe('health');
    expect(await wireName(() => tauriIpc.gsiTargets())).toBe('gsi_targets');
    expect(await wireName(() => tauriIpc.listAudioDevices())).toBe('list_audio_devices');
    expect(await wireName(() => tauriIpc.installGsiCfg('dota2'))).toBe('install_gsi_cfg');
    expect(await wireName(() => tauriIpc.encoderSettings())).toBe('encoder_settings');
    expect(await wireName(() => tauriIpc.encoderStatus())).toBe('encoder_status');
    expect(await wireName(() => tauriIpc.captureDisplays())).toBe('capture_displays');
    expect(await wireName(() => tauriIpc.copyDiagnostics())).toBe('copy_diagnostics');
    expect(await wireName(() => tauriIpc.updateEncoderSettings(ENCODER_SETTINGS))).toBe(
      'update_encoder_settings',
    );
    // Not on `ClipSource` (the screenshot harness fakes that, and has no updater), so it is
    // reached through its own function.
    expect(await wireName(() => prepareForUpdate(false))).toBe('prepare_for_update');
  });

  it('uses every command the Rust side registers, and invents none', async () => {
    // The commands the methods above actually reached, compared against the handler list
    // in src-tauri/src/lib.rs. A command added on one side and not the other fails here
    // rather than as "Command not found" in a window.
    const reached = [
      await wireName(() => tauriIpc.overlayOptions()),
      await wireName(() => tauriIpc.setOverlay(null)),
      await wireName(() => tauriIpc.dashboardInfo()),
      await wireName(() => tauriIpc.dashboardAction(1, 'bookmark')),
      await wireName(() => tauriIpc.cameraOverlayReady()),
      await wireName(() => tauriIpc.cameraOverlayLost()),
      await wireName(() => tauriIpc.listClips()),
      await wireName(() => tauriIpc.listMissing()),
      await wireName(() => tauriIpc.reconnectRecording({ id: 3, kind: 'clip', name: 'local.mp4', size_bytes: 123, stamp_ms: 75 }, 6, vi.fn())),
      await wireName(() => tauriIpc.setClipTrashed(1, 1500, true)),
      await wireName(() => tauriIpc.updateCollection([[1, 1500]], 'Finals', true)),
      await wireName(() => tauriIpc.assembleSequence([{ id: 1, created_at_ms: 123, gain_bps: 10_000, start_ms: 0, end_ms: 10 }])),
      await wireName(() => tauriIpc.renderSequence([], { aspect: 'square', fill: [] }, 5)),
      await wireName(() => tauriIpc.storageStats()),
      await wireName(() => tauriIpc.setFavourite(1, 1500, true)),
      await wireName(() => tauriIpc.protectProjectSources([[1, 200]])),
      await wireName(() => tauriIpc.importClip(7)),
      await wireName(() => tauriIpc.transferLibrary('backup', 2, vi.fn())),
      await wireName(() => tauriIpc.cancelTransfer(2)),
      await wireName(() => tauriIpc.setClipTitle(1, 1500, 'x')),
      await wireName(() => tauriIpc.setClipTags(1, 1500, ['x'])),
      await wireName(() => tauriIpc.copyClipToClipboard(1, 1500)),
      await wireName(() => tauriIpc.revealClip(1, 1500)),
      await wireName(() => tauriIpc.dragClipOut(1, 1500)),
      await wireName(() => tauriIpc.trimClip(1, 1500, 0, 100)),
      await wireName(() => tauriIpc.thumbnail(1, 0)),
      await wireName(() => tauriIpc.deleteClip(1, 1500)),
      await wireName(() => tauriIpc.pruneMissing()),
      await wireName(() => tauriIpc.combineClips([[1, 1500], [2, 1600]])),
      await wireName(() => tauriIpc.exportClip(1, 123, 'gif')),
      await wireName(() => tauriIpc.openDataDir()),
      await wireName(() => tauriIpc.screenshotNow()),
      await wireName(() => tauriIpc.listSessions()),
      await wireName(() => tauriIpc.sessionDetail(1)),
      await wireName(() => tauriIpc.sessionEvents(1)),
      await wireName(() => tauriIpc.sessionMatches(1)),
      await wireName(() => tauriIpc.sessionVideo(1, 1000)),
      await wireName(() => tauriIpc.sessionFrame(1, 50, 0)),
      await wireName(() => tauriIpc.sampleVisual(1, 50, 0, { x: 0, y: 0, width: 100, height: 100 })),
      await wireName(() => tauriIpc.scanVisual(1, 50, 7, [], 90, 2000, vi.fn())),
      await wireName(() => tauriIpc.cancelVisual(7)),
      await wireName(() => tauriIpc.editMarkers(1, 50, [], [])),
      await wireName(() => tauriIpc.extractMatch(1, 50, 0)),
      await wireName(() => tauriIpc.extractHighlights(1, 50, null, ['kill'], 10, 5)),
      await wireName(() => tauriIpc.clipAudioLayout(1, 123)),
      await wireName(() => tauriIpc.setSessionFavourite(1, 50, true)),
      await wireName(() => tauriIpc.deleteSession(1, 50)),
      await wireName(() => tauriIpc.extractClip(1, 50, 0, 1_000)),
      await wireName(() => tauriIpc.startRecording()),
      await wireName(() => tauriIpc.startScreenRecording(false)),
      await wireName(() => tauriIpc.stopRecording()),
      await wireName(() => tauriIpc.recordingStatus()),
      await wireName(() => tauriIpc.clipNow()),
      await wireName(() => tauriIpc.appStatus()),
      await wireName(() => tauriIpc.getSettings()),
      await wireName(() => tauriIpc.exportSetup()),
      await wireName(() => tauriIpc.previewSetup()),
      await wireName(() => tauriIpc.updateSettings({ fps: 30 })),
      await wireName(() => tauriIpc.chooseClipsDir()),
      await wireName(() => tauriIpc.chooseGameExe()),
      await wireName(() => tauriIpc.health()),
      await wireName(() => tauriIpc.gsiTargets()),
      await wireName(() => tauriIpc.listAudioDevices()),
      await wireName(() => tauriIpc.installGsiCfg('cs2')),
      await wireName(() => tauriIpc.logFromFrontend('info', 'a message', 'a detail')),
      await wireName(() => tauriIpc.encoderSettings()),
      await wireName(() => tauriIpc.updateEncoderSettings(ENCODER_SETTINGS)),
      await wireName(() => tauriIpc.encoderStatus()),
      await wireName(() => tauriIpc.captureDisplays()),
      await wireName(() => tauriIpc.copyDiagnostics()),
      await wireName(() => prepareForUpdate(false)),
      await wireName(checkUpdate),
      await wireName(() => installUpdate(1, progress)),
    ];

    expect([...reached].sort()).toEqual([...registeredCommands()].sort());
  });
});

describe('the argument keys', () => {
  it('sends only the game to install_gsi_cfg, never a path', async () => {
    expect(await wireArgs(() => tauriIpc.installGsiCfg('cs2'))).toEqual({ game: 'cs2' });
  });

  it('sends snake_case, because the commands declare rename_all = "snake_case"', async () => {
    // Tauri's default is camelCase for command arguments; these commands opt out of it, so
    // `start_ms` — not `startMs` — is what the Rust side expects. This is exactly the kind
    // of mismatch that no compiler catches.
    expect(await wireArgs(() => tauriIpc.trimClip(3, 1500, 1_000, 2_000))).toEqual({
      id: 3,
      created_at_ms: 1500,
      start_ms: 1_000,
      end_ms: 2_000,
    });
    expect(await wireArgs(() => tauriIpc.thumbnail(3, 1_000))).toEqual({
      id: 3,
      at_ms: 1_000,
    });
  });

  it('sends a complete restore or only the edited encoder settings under one key', async () => {
    // `update_encoder_settings` takes one argument — the settings object — and the object
    // keeps its snake_case keys: the backend reads it into a Rust struct whose fields are
    // named the same way, so `bitrate_kbps` must not travel as `bitrateKbps`.
    const args = await wireArgs(() => tauriIpc.updateEncoderSettings(ENCODER_SETTINGS));
    expect(Object.keys(args)).toEqual(['settings']);
    expect(args.settings).toEqual(ENCODER_SETTINGS);
    expect(await wireArgs(() => tauriIpc.updateEncoderSettings({ zero_copy: null }))).toEqual({
      settings: { zero_copy: null },
    });
  });

  it('sends exactly the parameters each Rust command declares', async () => {
    // The recording commands take none: every one of them is answered from the shell's own
    // state, so their arguments are the empty set and the Rust side must declare no
    // parameters either.
    const sent = {
      overlay_options: await wireArgs(() => tauriIpc.overlayOptions()),
      set_overlay: await wireArgs(() => tauriIpc.setOverlay({ mode: 'status', corner: 'top_right', display: 0 })),
      dashboard_info: await wireArgs(() => tauriIpc.dashboardInfo()),
      dashboard_action: await wireArgs(() => tauriIpc.dashboardAction(2, 'clip')),
      camera_overlay_ready: await wireArgs(() => tauriIpc.cameraOverlayReady()),
      camera_overlay_lost: await wireArgs(() => tauriIpc.cameraOverlayLost()),
      set_favourite: await wireArgs(() => tauriIpc.setFavourite(3, 1500, true)),
      protect_project_sources: await wireArgs(() => tauriIpc.protectProjectSources([[3, 100]])),
      transfer_library: await wireArgs(() => tauriIpc.transferLibrary('restore', 7, vi.fn())),
      list_missing: await wireArgs(() => tauriIpc.listMissing()),
      reconnect_recording: await wireArgs(() => tauriIpc.reconnectRecording({ id: 3, kind: 'clip', name: 'local.mp4', size_bytes: 123, stamp_ms: 75 }, 6, vi.fn())),
      cancel_transfer: await wireArgs(() => tauriIpc.cancelTransfer(7)),
      session_video: await wireArgs(() => tauriIpc.sessionVideo(3, 1000)),
      start_screen_recording: await wireArgs(() => tauriIpc.startScreenRecording(true)),
      set_clip_title: await wireArgs(() => tauriIpc.setClipTitle(3, 1500, 'x')),
      set_clip_tags: await wireArgs(() => tauriIpc.setClipTags(3, 1500, ['x'])),
      set_clip_trashed: await wireArgs(() => tauriIpc.setClipTrashed(3, 1500, true)),
      update_collection: await wireArgs(() => tauriIpc.updateCollection([[3, 1500]], 'Finals', false)),
      assemble_sequence: await wireArgs(() => tauriIpc.assembleSequence([{ id: 3, created_at_ms: 123, gain_bps: 10_000, start_ms: 0, end_ms: 300 }])),
      render_sequence: await wireArgs(() => tauriIpc.renderSequence([], { aspect: 'portrait', fill: [] }, 6)),
      copy_clip_to_clipboard: await wireArgs(() => tauriIpc.copyClipToClipboard(3, 1500)),
      reveal_clip: await wireArgs(() => tauriIpc.revealClip(3, 1500)),
      drag_clip_out: await wireArgs(() => tauriIpc.dragClipOut(3, 1500)),
      trim_clip: await wireArgs(() => tauriIpc.trimClip(3, 1500, 1_000, 2_000)),
      thumbnail: await wireArgs(() => tauriIpc.thumbnail(3, 1_000)),
      delete_clip: await wireArgs(() => tauriIpc.deleteClip(3, 1500)),
      import_clip: await wireArgs(() => tauriIpc.importClip(7)),
      list_sessions: await wireArgs(() => tauriIpc.listSessions()),
      session_detail: await wireArgs(() => tauriIpc.sessionDetail(3)),
      session_events: await wireArgs(() => tauriIpc.sessionEvents(3)),
      session_matches: await wireArgs(() => tauriIpc.sessionMatches(3)),
      session_frame: await wireArgs(() => tauriIpc.sessionFrame(3, 50, 0)),
      sample_visual: await wireArgs(() => tauriIpc.sampleVisual(3, 50, 5, { x: 0, y: 0, width: 100, height: 100 })),
      scan_visual: await wireArgs(() => tauriIpc.scanVisual(3, 50, 7, [], 90, 2000, vi.fn())),
      cancel_visual: await wireArgs(() => tauriIpc.cancelVisual(7)),
      edit_markers: await wireArgs(() => tauriIpc.editMarkers(3, 50, [], [])),
      extract_match: await wireArgs(() => tauriIpc.extractMatch(3, 50, 0)),
      extract_highlights: await wireArgs(() => tauriIpc.extractHighlights(3, 50, null, ['kill'], 10, 5)),
      clip_audio_layout: await wireArgs(() => tauriIpc.clipAudioLayout(3, 123)),
      export_clip: await wireArgs(() => tauriIpc.exportClip(3, 123, 'original', { game: 100, mic: 0 })),
      set_session_favourite: await wireArgs(() => tauriIpc.setSessionFavourite(3, 50, true)),
      delete_session: await wireArgs(() => tauriIpc.deleteSession(3, 50)),
      extract_clip: await wireArgs(() => tauriIpc.extractClip(3, 50, 1_000, 2_000)),
      start_recording: await wireArgs(() => tauriIpc.startRecording()),
      stop_recording: await wireArgs(() => tauriIpc.stopRecording()),
      recording_status: await wireArgs(() => tauriIpc.recordingStatus()),
      clip_now: await wireArgs(() => tauriIpc.clipNow()),
      get_settings: await wireArgs(() => tauriIpc.getSettings()),
      update_settings: await wireArgs(() => tauriIpc.updateSettings({ fps: 30 })),
      update_encoder_settings: await wireArgs(() =>
        tauriIpc.updateEncoderSettings(ENCODER_SETTINGS),
      ),
      capture_displays: await wireArgs(() => tauriIpc.captureDisplays()),
      prepare_for_update: await wireArgs(() => prepareForUpdate(true)),
      check_update: await wireArgs(checkUpdate),
      install_update: await wireArgs(() => installUpdate(1, progress)),
    };

    for (const [command, args] of Object.entries(sent)) {
      const declared = rustParameters(command);
      expect(Object.keys(args).sort(), `arguments for ${command}`).toEqual(declared.sort());
    }
  });

  it('binds cuts, favourites and deletion to the original session start', async () => {
    const identity = { session_id: 8, started_at_ms: 1700000000000 };
    expect(await wireArgs(() => tauriIpc.extractClip(8, identity.started_at_ms, 15, 60))).toEqual({
      ...identity, start_ms: 15, end_ms: 60,
    });
    expect(await wireArgs(() => tauriIpc.extractMatch(8, identity.started_at_ms, 2))).toEqual({
      ...identity, match_index: 2,
    });
    expect(await wireArgs(() => tauriIpc.setSessionFavourite(8, identity.started_at_ms, true))).toEqual({
      ...identity, favourite: true,
    });
    expect(await wireArgs(() => tauriIpc.deleteSession(8, identity.started_at_ms))).toEqual(identity);
  });

  it('binds probes, video edits and the inset to their original library rows', async () => {
    const video = {
      zoom: 150, pan_x: 70, pan_y: 35, speed: 75, look: 'mono', fade_ms: 500,
      overlay: { clip_id: 7, created_at_ms: 456, corner: 'bottom_left', width: 25 },
    } as const;
    expect(await wireArgs(() => tauriIpc.clipAudioLayout(3, 123))).toEqual({ id: 3, created_at_ms: 123 });
    expect(await wireArgs(() => tauriIpc.exportClip(3, 123, 'vertical', undefined, video))).toEqual({
      id: 3, created_at_ms: 123, preset: 'vertical', audio: null, video,
    });
    expect(await wireArgs(() => tauriIpc.exportClip(3, 123, 'original'))).toEqual({
      id: 3, created_at_ms: 123, preset: 'original', audio: null, video: null,
    });
  });

  it('sends stop_recording to prepare_for_update, as the flag the user agreed to', async () => {
    // Snake_case like every command here, and the value is the user's answer, not a default:
    // `false` asks "may I install?" and is refused while recording; `true` is "stop it first".
    expect(await wireArgs(() => prepareForUpdate(false))).toEqual({ stop_recording: false });
    expect(await wireArgs(() => prepareForUpdate(true))).toEqual({ stop_recording: true });
  });

  it('sends no arguments to the commands that take none', async () => {
    expect(mockedInvoke).toHaveBeenCalledTimes(0);
    await tauriIpc.listClips();
    expect(mockedInvoke).toHaveBeenCalledWith('list_clips');
    await tauriIpc.storageStats();
    expect(mockedInvoke).toHaveBeenCalledWith('storage_stats');
    // The recording commands take no arguments either: the shell already knows its
    // application data directory and its config file.
    await tauriIpc.startRecording();
    expect(mockedInvoke).toHaveBeenCalledWith('start_recording');
    await tauriIpc.stopRecording();
    expect(mockedInvoke).toHaveBeenCalledWith('stop_recording');
    await tauriIpc.recordingStatus();
    expect(mockedInvoke).toHaveBeenCalledWith('recording_status');
    await tauriIpc.clipNow();
    expect(mockedInvoke).toHaveBeenCalledWith('clip_now');
    // `app_status` takes nothing either: the shell knows its own config path and hotkey.
    await tauriIpc.appStatus();
    expect(mockedInvoke).toHaveBeenCalledWith('app_status');
    // The encoder's three reads are the same: the settings, the status and the diagnostics
    // report are all answered from the backend's own state.
    await tauriIpc.encoderSettings();
    expect(mockedInvoke).toHaveBeenCalledWith('encoder_settings');
    await tauriIpc.encoderStatus();
    expect(mockedInvoke).toHaveBeenCalledWith('encoder_status');
    await tauriIpc.copyDiagnostics();
    expect(mockedInvoke).toHaveBeenCalledWith('copy_diagnostics');
    // The display list is read from the machine itself, so it takes no arguments either.
    await tauriIpc.captureDisplays();
    expect(mockedInvoke).toHaveBeenCalledWith('capture_displays');
  });
});

describe('a command that fails', () => {
  it('is written to the application log, named, before the rejection reaches the caller', async () => {
    // The banner is for the person in front of the window; the log is for the maintainer who
    // is not. Every command failure used to stop at the component's own `catch`, so
    // `get_settings` failing blanked the settings panel and left the log completely silent —
    // and that is the one failure where the log is the only witness there is.
    mockedInvoke.mockRejectedValueOnce({ code: 'invalid_input', message: 'encode.fps is 0' });

    await expect(tauriIpc.getSettings()).rejects.toEqual({
      code: 'invalid_input',
      message: 'encode.fps is 0',
    });

    expect(mockedInvoke).toHaveBeenLastCalledWith('log_from_frontend', {
      level: 'error',
      message: 'get_settings failed',
      detail: 'encode.fps is 0',
    });
  });

  it('logs cancelling the folder picker as information, not as an error', async () => {
    // "no folder was chosen" is the user's answer. At ERROR level it appeared under Health as
    // a recent problem.
    mockedInvoke.mockRejectedValueOnce({
      code: 'invalid_input',
      message: 'no folder was chosen, so the clips directory was not changed',
    });

    await expect(tauriIpc.chooseClipsDir()).rejects.toBeDefined();

    expect(mockedInvoke).toHaveBeenLastCalledWith('log_from_frontend', {
      level: 'info',
      message: 'choose_clips_dir failed',
      detail: 'no folder was chosen, so the clips directory was not changed',
    });
  });

  it('keeps every other command’s invalid input an error', async () => {
    mockedInvoke.mockRejectedValueOnce({ code: 'invalid_input', message: 'start is after end' });

    await expect(tauriIpc.trimClip(1, 1500, 5, 2)).rejects.toBeDefined();

    expect(mockedInvoke).toHaveBeenLastCalledWith('log_from_frontend', {
      level: 'error',
      message: 'trim_clip failed',
      detail: 'start is after end',
    });
  });

  it('says a failure that keeps repeating once, until the command answers again', async () => {
    // `recording_status` is polled twice a second: a persistent failure used to write two
    // error lines a second and push real errors out of the log's tail.
    const failure = { code: 'internal', message: 'the recorder lock is poisoned' };
    const logged = () =>
      mockedInvoke.mock.calls.filter(
        ([name, args]) =>
          name === 'log_from_frontend' &&
          (args as { message: string }).message === 'recording_status failed',
      ).length;
    mockedInvoke.mockClear();
    // The failure is keyed by command, because `log_from_frontend` goes through `invoke` too
    // and would otherwise use up a queued rejection meant for the status read.
    let failing: { code: string; message: string } | null = failure;
    mockedInvoke.mockImplementation(async (command: string) => {
      if (command === 'recording_status' && failing !== null) throw failing;
      return {};
    });

    try {
      for (let i = 0; i < 3; i++) await expect(tauriIpc.recordingStatus()).rejects.toBeDefined();
      expect(logged()).toBe(1);

      // It answers, and then fails again: that is a new episode, and it is written.
      failing = null;
      await tauriIpc.recordingStatus();
      failing = failure;
      await expect(tauriIpc.recordingStatus()).rejects.toBeDefined();
      expect(logged()).toBe(2);

      // A different failure of the same command is news too.
      failing = { ...failure, message: 'the recorder thread is gone' };
      await expect(tauriIpc.recordingStatus()).rejects.toBeDefined();
      expect(logged()).toBe(3);
    } finally {
      mockedInvoke.mockImplementation(async () => ({}));
    }
  });

  it('still rejects, so the caller can put it in front of the user as well', async () => {
    mockedInvoke.mockRejectedValueOnce('Command not found');

    await expect(tauriIpc.listClips()).rejects.toBe('Command not found');
  });

  it('does not try to report a failure of the log itself through the log', async () => {
    // `log_from_frontend` is the last resort: if it fails there is nowhere left to say so,
    // and reporting *that* through itself would be a rejection loop.
    mockedInvoke.mockClear();
    mockedInvoke.mockRejectedValueOnce('Command not found');

    await expect(tauriIpc.logFromFrontend('error', 'a message', 'a detail')).rejects.toBe(
      'Command not found',
    );

    expect(mockedInvoke).toHaveBeenCalledTimes(1);
  });
});

describe('assetUrl', () => {
  it('turns a path into an asset-protocol URL rather than a file URL', () => {
    const path = 'C:\\Users\\player\\AppData\\Local\\replayed\\clips\\clip-1.mp4';
    expect(tauriIpc.assetUrl(path)).toBe(mockedConvert.mock.results[0]?.value);
    expect(mockedConvert).toHaveBeenCalledWith(path);
    expect(tauriIpc.assetUrl(path)).not.toContain('file://');
  });
});

describe('error handling', () => {
  it('recognises a structured command error', () => {
    const err = { code: 'invalid_range', message: 'the trim range is empty' };
    expect(isCommandError(err)).toBe(true);
    expect(errorCode(err)).toBe('invalid_range');
    expect(errorMessage(err)).toBe('the trim range is empty');
  });

  it('unwraps the message from every shape a rejection arrives in', () => {
    expect(errorMessage('Command not found')).toBe('Command not found');
    expect(errorMessage(new Error('boom'))).toBe('boom');
    expect(errorMessage(null)).toContain('unknown reason');
  });

  it('does not mistake some other object for one of ours', () => {
    expect(isCommandError({ message: 'no code here' })).toBe(false);
    expect(isCommandError('a string')).toBe(false);
    expect(isCommandError(null)).toBe(false);
    expect(errorCode({ message: 'no code here' })).toBeNull();
  });

  it('falls back to something readable for an object it does not know', () => {
    expect(errorMessage({ unexpected: true })).toBe('{"unexpected":true}');
  });
});

describe('the recording_active refusal', () => {
  it('is a command error the frontend recognises by its code', () => {
    const refusal = { code: 'recording_active', message: 'a recording is running' };
    expect(isCommandError(refusal)).toBe(true);
    expect(errorCode(refusal)).toBe('recording_active');
  });

  it('is written to the log at info, not error: it is the question, not a fault', async () => {
    // The health page lists the log's ERROR and WARN lines as problems; asking "may I stop the
    // recording?" and being told yes-ask-the-user is the normal path of installing an update.
    mockedInvoke.mockRejectedValueOnce({ code: 'recording_active', message: 'a recording is running' });
    await expect(prepareForUpdate(false)).rejects.toMatchObject({ code: 'recording_active' });
    await Promise.resolve();
    expect(mockedInvoke).toHaveBeenCalledWith('log_from_frontend', {
      level: 'info',
      message: 'prepare_for_update failed',
      detail: 'a recording is running',
    });
  });
});
