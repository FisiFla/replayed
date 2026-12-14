// @vitest-environment jsdom
/**
 * The window itself: the library it shows, and what happens when two refreshes of that
 * library overlap.
 *
 * The rest of the frontend is tested as pure functions over a fake source; what is tested
 * here is the wiring — that the window keeps the newest listing when an older one answers
 * after it.
 */

import { mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';

import App from './App.svelte';
import type { ClipSource } from './lib/ipc';
import type {
  ClipDto,
  RecordedClip,
  RecordingStatus,
  SessionDto,
  SessionEvent,
  SettingsDto,
  StorageStats,
} from './lib/types';

// The real module reaches for the Tauri runtime, which does not exist under jsdom.
vi.mock('@tauri-apps/api/core', () => ({
  convertFileSrc: (p: string) => `asset://${p}`,
  invoke: () => Promise.resolve(undefined),
  // The updater plugin is imported by the settings panel, and it extends `Resource` and
  // builds a `Channel` at module level. The mock has to carry both, or the import throws
  // before a single test in this file runs.
  Resource: class {
    rid = 0;
    async close() {}
  },
  Channel: class {
    onmessage: ((message: unknown) => void) | null = null;
  },
}));

const clipA: ClipDto = {
  id: 1, kind: 'clip', path: '/c/a.mp4', started_at_ms: 0, duration_ms: 30_000, size_bytes: 5_000_000,
  codec: 'h264', favourite: false, title: null, game: 'Valorant', tags: [],
  created_at_ms: 1_700_000_000_000,
};
const clipB: ClipDto = { ...clipA, id: 2, path: '/c/b.mp4' };
const stats: StorageStats = {
  clip_count: 1, total_bytes: 5_000_000, missing_count: 0, missing_sessions: 0, favourite_count: 0, favourite_bytes: 0,
  cap_bytes: 10_000_000_000, max_age_days: 30, cap_met: true, over_cap_by_bytes: 0,
  planned_deletions: 0, bytes_after: 5_000_000, clips_dir: '/c', warnings: [],
};
const settings: SettingsDto = {
  clips_dir: '/c', clips_dir_resolved: '/c', fps: 60, output_size: '1080p', mic_enabled: false, mic_force_mono: false,
  mic_device: '', output_device: '', application_audio: '', game_audio: 'app', audio_enabled: true, save_session: false,
  auto_record: true, clip_hotkey: 'Ctrl+F8',
  toggle_recording_hotkey: '', bookmark_hotkey: '', screenshot_hotkey: '',
  start_with_system: false, watch_on_launch: false, warcraft_logs_enabled: false, clip_notifications: true, event_notifications: false, watch_games: [{ name: 'Valorant', exe: 'VALORANT-Win64-Shipping.exe', signal: 'process' }], defaulted: [], config_exists: true,
  config_path: '/cfg/config.toml', bitrate_kbps: 8000, quality: 'balanced', capture_monitor: 0,
  capture_window: '',
};
/** Running, so that the recorder bar offers to take a clip. */
const recording: RecordingStatus = {
  saving_session: false, pending_clips: 0,
  running: true, frames: 0, segments: 0, bytes: 0, span_ms: 0, dropped: 0, dropped_audio: 0, dropped_app_audio: 0, app_audio: false, game_audio_silent: false, app_audio_silent: false, missed_highlights: 0,
  skipped: 0, fps: 0, configured_fps: 60, effective_fps: 0, drift_ms: 0, clips: 0, error: null,
  watching_games: false, matched_game: null, recorder_mode: 'buffer', mic_enabled: false, ended: null, stalled_for_ms: null,
};
const recorded: RecordedClip = {
  id: 2, path: '/c/b.mp4', duration_ms: 30_000, size_bytes: 5_000_000, codec: 'h264',
  started_at_ms: 0,
};

/** Explicit answers for what the window reads on open; any other command resolves to nothing. */
function fakeSource(overrides: Partial<ClipSource> = {}): ClipSource {
  const known: Record<string, unknown> = {
    listClips: () => Promise.resolve([clipA]),
    storageStats: () => Promise.resolve(stats),
    listSessions: () => Promise.resolve([]),
    sessionEvents: () => Promise.resolve([]),
    sessionMatches: () => Promise.resolve([]),
    recordingStatus: () => Promise.resolve(recording),
    clipNow: () => Promise.resolve(recorded),
    getSettings: () => Promise.resolve(settings),
    thumbnail: () => Promise.resolve({ clip_id: 1, path: '/t.jpg', at_ms: 0, cached: true }),
    appStatus: () =>
      Promise.resolve({
        hotkey: { chord: 'Ctrl+Shift+C', installed: true, error: null },
        config_path: '/cfg/config.toml', config_exists: true, close_hint: 'Closing hides to the tray.',
      }),
    health: () =>
      Promise.resolve({
        recorder_state: 'recording', recorder_error: null, encoder: null, ffmpeg_available: true,
        disk: null, event_sources: [], recent_errors: [], log_path: '/cfg/app.log',
      }),
    gsiTargets: () => Promise.resolve([]),
    listAudioDevices: () => Promise.resolve({ inputs: [], outputs: [] }),
    assetUrl: (p: string) => `asset://${p}`,
  };
  const target: Record<string, unknown> = { ...known, ...overrides };
  return new Proxy(target, {
    get: (t, k: string) => t[k] ?? (() => Promise.resolve(undefined)),
  }) as unknown as ClipSource;
}

async function settle() {
  for (let i = 0; i < 10; i++) {
    await tick();
    await new Promise((r) => setTimeout(r, 0));
  }
}

describe('the window', () => {
  let app: ReturnType<typeof mount> | undefined;
  afterEach(() => {
    if (app) void unmount(app);
    app = undefined;
    document.body.innerHTML = '';
  });

  /** The clip rows the library is showing. */
  function rows(target: HTMLElement): Element[] {
    return [...target.querySelectorAll('[data-region="clip-grid"] button.row')];
  }

  it('keeps the newest library when two refreshes of it overlap', async () => {
    // The first listing is slow and the second is quick, so the older one answers last.
    let releaseFirst: (clips: ClipDto[]) => void = () => {};
    const first = new Promise<ClipDto[]>((resolve) => {
      releaseFirst = resolve;
    });
    let calls = 0;
    const source = fakeSource({
      listClips: () => {
        calls += 1;
        return calls === 1 ? first : Promise.resolve([clipA, clipB]);
      },
    });

    const target = document.createElement('div');
    document.body.appendChild(target);
    app = mount(App, { target, props: { source } });
    await settle();
    expect(rows(target)).toHaveLength(0);

    // A clip taken from the hotkey refreshes the library while the first listing is still
    // in flight, and its listing is the one that knows about the new clip.
    const save = [...target.querySelectorAll<HTMLButtonElement>('[data-region="recorder"] button')].find(
      (b) => b.textContent?.includes('Save clip'),
    );
    expect(save, 'the Save clip button').toBeDefined();
    save!.click();
    await settle();
    expect(rows(target)).toHaveLength(2);

    // The slow listing lands now, and it is the older of the two: it must not overwrite
    // what the newer one found, or the clip just saved vanishes from the library.
    releaseFirst([clipA]);
    await settle();
    expect(rows(target)).toHaveLength(2);
  });
});

/** A finished full session, as the store lists it. */
function sessionRow(id: number, overrides: Partial<SessionDto> = {}): SessionDto {
  return {
    id, game: `Game ${id}`, mode: 'session', started_at_ms: 1_700_000_000_000 + id,
    ended_at_ms: 1_700_000_600_000, final_path: `/s/${id}.mp4`, size_bytes: 9_000_000,
    favourite: false, scratch_dir: `/s/${id}`, duration_ms: 600_000, ...overrides,
  };
}

function marker(id: number): SessionEvent {
  return { id, kind: 'kill', offset_ms: id * 1000, payload: null, clip_id: null };
}

function mountApp(source: ClipSource): HTMLElement {
  const target = document.createElement('div');
  document.body.appendChild(target);
  appHandle.current = mount(App, { target, props: { source } });
  return target;
}

/** The mounted window, held outside the describe blocks so each can unmount it. */
const appHandle: { current: ReturnType<typeof mount> | undefined } = { current: undefined };

function navButton(target: HTMLElement, label: string): HTMLButtonElement {
  return [...target.querySelectorAll<HTMLButtonElement>('[data-region="rail"] button')].find(
    (b) => b.textContent?.includes(label),
  )!;
}

function recorderButton(target: HTMLElement, label: string): HTMLButtonElement {
  return [...target.querySelectorAll<HTMLButtonElement>('[data-region="recorder"] button')].find(
    (b) => b.textContent?.includes(label),
  )!;
}

describe('the window and the recorder', () => {
  afterEach(() => {
    if (appHandle.current) void unmount(appHandle.current);
    appHandle.current = undefined;
    document.body.innerHTML = '';
    vi.useRealTimers();
  });

  it('keeps screenshots out of the editor and saves a mixed selection to a collection', async () => {
    const updateCollection = vi.fn(async () => {});
    const target = mountApp(fakeSource({
      listClips: async () => [clipA, { ...clipB, kind: 'screenshot' }], updateCollection,
    }));
    await settle();
    const buttons = () => target.querySelector('[data-region="combine-bar"]')?.textContent;
    const checks = target.querySelectorAll<HTMLInputElement>('input.pick');
    checks[0]!.click();
    await tick();
    expect(buttons()).toContain('Edit sequence');
    checks[1]!.click();
    await tick();
    expect(buttons()).not.toContain('Edit sequence');
    expect(buttons()).not.toContain('Combine 2 clips');
    const name = target.querySelector<HTMLInputElement>('[aria-label="Collection name"]')!;
    name.value = '  Weekend  ';
    name.dispatchEvent(new Event('input', { bubbles: true }));
    await tick();
    target.querySelector<HTMLButtonElement>('[data-region="combine-bar"] button[type=submit]')!.click();
    await settle();
    expect(updateCollection).toHaveBeenCalledWith([[1, clipA.created_at_ms], [2, clipB.created_at_ms]], 'Weekend', true);
    expect(buttons()).toBeUndefined();
  });

  it('hides removed clips from normal views and restores without permanent deletion', async () => {
    let rows = [clipA, { ...clipB, collections: ['Weekend'] }];
    const setClipTrashed = vi.fn(async (id: number, stamp: number, trashed: boolean) => {
      rows = rows.map((row) => row.id === id && row.created_at_ms === stamp ? { ...row, trashed_at_ms: trashed ? 100 : null } : row);
    });
    const deleteClip = vi.fn();
    const target = mountApp(fakeSource({ listClips: async () => rows, setClipTrashed, deleteClip }));
    await settle();
    const setView = async (value: string) => {
      const field = target.querySelector<HTMLSelectElement>('[aria-label="Library view"]')!;
      field.value = value;
      field.dispatchEvent(new Event('change', { bubbles: true }));
      await settle();
    };
    const grid = () => target.querySelector('[data-region="clip-grid"]')!.textContent;
    await setView('collection:Weekend');
    expect(grid()).toContain('b.mp4');
    expect(grid()).not.toContain('a.mp4');
    target.querySelector<HTMLButtonElement>('[aria-label="More actions"]')!.click();
    await tick();
    target.querySelector<HTMLButtonElement>('[title="Move to Recently deleted"]')!.click();
    await settle();
    expect(setClipTrashed).toHaveBeenCalledWith(2, clipB.created_at_ms, true);
    expect(grid()).not.toContain('b.mp4');
    expect(grid()).toContain('a.mp4');
    await setView('deleted');
    expect(grid()).toContain('b.mp4');
    target.querySelector<HTMLButtonElement>('.restore')!.click();
    await settle();
    expect(setClipTrashed).toHaveBeenCalledWith(2, clipB.created_at_ms, false);
    expect(deleteClip).not.toHaveBeenCalled();
    await setView('collection:Weekend');
    expect(grid()).toContain('b.mp4');
  });

  it('shows whether Stop keeps the full session and tracks clips through post-roll', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    let status = recording;
    const target = mountApp(fakeSource({ recordingStatus: async () => status }));
    await settle();
    const bar = () => target.querySelector('[data-region="recorder"] .bar')!.textContent;
    expect(bar()).toContain('Stop discards unsaved footage');

    // The full session can be saved alongside a replay buffer. The mode alone cannot tell.
    status = { ...recording, saving_session: true, pending_clips: 1 };
    await vi.advanceTimersByTimeAsync(500);
    expect(bar()).toContain('Saving full session');
    expect(bar()).not.toContain('discards');
    expect(bar()).toContain('Saving 1 clip');

    status = { ...status, pending_clips: 2 };
    await vi.advanceTimersByTimeAsync(500);
    expect(bar()).toContain('Saving 2 clips');

    status = { ...status, pending_clips: 0, clips: 2, missed_highlights: 1 };
    await vi.advanceTimersByTimeAsync(500);
    expect(bar()).not.toContain('Saving 2 clips');
    expect(bar()).toContain('2 clips saved');
    expect(bar()).toContain('1 highlight could not be saved');
  });

  it('saves a one-off silent recording without arming the configured watcher', async () => {
    const idle = { ...recording, running: false };
    const startScreenRecording = vi.fn(async () => ({ ...recording, saving_session: true }));
    const startRecording = vi.fn(async () => recording);
    const listSessions = vi.fn(async () => [] as SessionDto[]);
    const target = mountApp(fakeSource({
      recordingStatus: async () => idle, listSessions, startRecording, startScreenRecording,
    }));
    await settle();
    const reads = listSessions.mock.calls.length;
    recorderButton(target, 'Record screen').click();
    await tick();
    recorderButton(target, 'Record video only').click();
    await settle();
    expect(startScreenRecording).toHaveBeenCalledWith(false);
    expect(startRecording).not.toHaveBeenCalled();
    expect(listSessions.mock.calls.length).toBeGreaterThan(reads);
    expect(recorderButton(target, 'Record screen')).toBeUndefined();
    expect(recorderButton(target, 'Stop recording').disabled).toBe(false);
  });

  it.each([{ ...recording }, { ...recording, running: false, watching_games: true }])(
    'keeps transfers and screen capture unavailable during an active recording or watcher',
    async (status) => {
      const target = mountApp(fakeSource({ recordingStatus: async () => status }));
      await settle();
      expect(recorderButton(target, 'Record screen')).toBeUndefined();
      navButton(target, 'Storage').click();
      await settle();
      const controls = target.querySelectorAll<HTMLButtonElement>('[data-region="backups"] button');
      expect(controls.length).toBe(2);
      expect([...controls].every((button) => button.disabled)).toBe(true);
    },
  );

  it('ties progress and cancellation to the backup and keeps recording disabled until it finishes', async () => {
    let finish = () => {};
    const transferLibrary = vi.fn<ClipSource['transferLibrary']>(async (_, __, report) => {
      report([100, 500]);
      await new Promise<void>((resolve) => { finish = resolve; });
      return null;
    });
    const cancelTransfer = vi.fn(async () => {});
    const target = mountApp(fakeSource({
      recordingStatus: async () => ({ ...recording, running: false }),
      transferLibrary, cancelTransfer,
    }));
    await settle();
    navButton(target, 'Storage').click();
    await settle();
    const buttons = target.querySelectorAll<HTMLButtonElement>('[data-region="backups"] button');
    const backup = buttons.item(0);
    const restore = buttons.item(1);
    expect(restore.disabled).toBe(true);
    backup.click();
    await settle();
    expect(transferLibrary).toHaveBeenCalledWith('backup', expect.any(Number), expect.any(Function));
    expect(target.querySelector('progress')?.position).toBe(0.2);
    expect(recorderButton(target, 'Record screen').disabled).toBe(true);
    const cancel = target.querySelector<HTMLButtonElement>('.transfer button')!;
    cancel.click();
    await tick();
    expect(cancelTransfer).toHaveBeenCalledWith(transferLibrary.mock.calls[0]![1]);
    expect(cancel.disabled).toBe(true);
    finish();
    await settle();
    expect(target.querySelector('.transfer')).toBeNull();
    expect(recorderButton(target, 'Start recording').disabled).toBe(false);
  });

  it('only reconnects the selected missing row and refreshes the library after the copy', async () => {
    const original = { id: 1, stamp_ms: clipA.created_at_ms, kind: 'clip' as const, name: 'a.mp4', size_bytes: 4096 };
    const shot = { ...original, kind: 'screenshot' as const, name: 'shot.png', id: 5 };
    let found = false;
    const reconnectRecording = vi.fn<ClipSource['reconnectRecording']>(async () => {
      found = true;
      return true;
    });
    const pruneMissing = vi.fn();
    const target = mountApp(fakeSource({
      recordingStatus: async () => ({ ...recording, running: false }),
      listClips: async () => found ? [clipA] : [],
      listMissing: async () => [shot, original],
      storageStats: async () => ({ ...stats, missing_count: found ? 1 : 2 }),
      reconnectRecording, pruneMissing,
    }));
    await settle();
    navButton(target, 'Storage').click();
    await settle();
    const button = (text: string) => [...target.querySelectorAll<HTMLButtonElement>('.reconcile button')]
      .find((button) => button.textContent?.includes(text))!;
    button('Locate missing files').click();
    await settle();
    const select = target.querySelector<HTMLSelectElement>('[data-region="locate"] select')!;
    select.selectedIndex = 1;
    select.dispatchEvent(new Event('change', { bubbles: true }));
    await tick();
    button('Choose original').click();
    await settle();
    expect(reconnectRecording).toHaveBeenCalledWith(original, expect.any(Number), expect.any(Function));
    expect(target.textContent).toContain('Reconnected a.mp4');
    expect(pruneMissing).not.toHaveBeenCalled();
    navButton(target, 'Library').click();
    await settle();
    expect(target.querySelector('[data-region="clip-grid"]')?.textContent).toContain('a.mp4');
  });

  it('offers restore only to an empty library and shows the restored items', async () => {
    let restored = false;
    const transferLibrary = vi.fn<ClipSource['transferLibrary']>(async () => {
      restored = true;
      return { folder: null, summary: { bytes: 42, sessions: 0, events: 0, session_files: 0, clips: 1, screenshots: 0 } };
    });
    const target = mountApp(fakeSource({
      recordingStatus: async () => ({ ...recording, running: false }), transferLibrary,
      listClips: async () => restored ? [clipA] : [],
      storageStats: async () => ({ ...stats, clip_count: restored ? 1 : 0 }),
    }));
    await settle();
    navButton(target, 'Storage').click();
    await settle();
    const buttons = target.querySelectorAll<HTMLButtonElement>('[data-region="backups"] button');
    const backup = buttons.item(0);
    const restore = buttons.item(1);
    expect(backup.disabled).toBe(true);
    restore.click();
    await settle();
    expect(transferLibrary).toHaveBeenCalledWith('restore', expect.any(Number), expect.any(Function));
    expect(target.textContent).toContain('Library restored');
    expect(restore.disabled).toBe(true);
    navButton(target, 'Library').click();
    await settle();
    expect(target.querySelectorAll('[data-region="clip-grid"] button.row')).toHaveLength(1);
  });

  it('can stop an armed watcher before a game starts', async () => {
    const idle = { ...recording, running: false };
    const stopRecording = vi.fn(async () => idle);
    const target = mountApp(fakeSource({
      recordingStatus: async () => idle,
      startRecording: async () => ({ ...idle, watching_games: true }),
      stopRecording,
    }));
    await settle();
    recorderButton(target, 'Start recording').click();
    await settle();
    expect(target.textContent).toContain('Watching for a game');
    expect(target.textContent).not.toContain('The buffer fills in the background');
    expect(recorderButton(target, 'Save clip').disabled).toBe(true);
    recorderButton(target, 'Stop watching').click();
    await settle();
    expect(stopRecording).toHaveBeenCalledOnce();
    expect(recorderButton(target, 'Start recording').disabled).toBe(false);
  });

  it('reads the sessions and the storage again after Stop, so the session is no longer "recording"', async () => {
    // A stop finalises the session row (its end, its length, its file) and the library's
    // totals. The window used to keep the list it read before: the session still said
    // "recording", extraction said "Stop it first" and the storage panel's numbers were old.
    const stopped: RecordingStatus = { ...recording, running: false };
    const listSessions = vi.fn(() => Promise.resolve([sessionRow(1)]));
    const storageStats = vi.fn(() => Promise.resolve(stats));
    const source = fakeSource({
      listSessions,
      storageStats,
      stopRecording: () => Promise.resolve(stopped),
    });
    const target = mountApp(source);
    await settle();
    const before = { sessions: listSessions.mock.calls.length, stats: storageStats.mock.calls.length };

    recorderButton(target, 'Stop recording').click();
    await settle();

    expect(listSessions.mock.calls.length).toBeGreaterThan(before.sessions);
    expect(storageStats.mock.calls.length).toBeGreaterThan(before.stats);
  });

  it('cancels the current MP4 check and leaves the library ready for another import', async () => {
    let finish!: (value: null) => void;
    const importClip = vi.fn((_id: number) => new Promise<null>((resolve) => { finish = resolve; }));
    const cancelTransfer = vi.fn(async (_id: number) => { finish(null); });
    const target = mountApp(fakeSource({ importClip, cancelTransfer }));
    await settle();
    const button = (label: string) => [...target.querySelectorAll('button')].find((b) => b.textContent.trim() === label)!;
    button('Import MP4').click();
    await settle();
    button('Cancel import').click();
    await settle();
    expect(cancelTransfer).toHaveBeenCalledWith(importClip.mock.calls[0]![0]);
    expect(button('Import MP4').disabled).toBe(false);
    expect(target.textContent).not.toContain('Imported ');
  });

  it('refreshes after a native import and leaves cancellation silent', async () => {
    const listClips = vi.fn(async () => [clipA]);
    const importClip = vi.fn(async (): Promise<ClipDto | null> => null);
    const target = mountApp(fakeSource({ listClips, importClip }));
    await settle();
    const button = [...target.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Import MP4')!;
    const reads = listClips.mock.calls.length;
    button.click();
    await settle();
    expect(listClips).toHaveBeenCalledTimes(reads);
    expect(target.textContent).not.toContain('Imported ');
    importClip.mockResolvedValueOnce(clipB);
    listClips.mockResolvedValueOnce([clipB, clipA]);
    button.click();
    await settle();
    expect(importClip).toHaveBeenLastCalledWith(expect.any(Number));
    expect(target.textContent).toContain('The original file is unchanged');
    expect(target.querySelectorAll('[data-region="clip-grid"] button.row')).toHaveLength(2);
  });

  it('catches up on a whole session missed in the tray even when recorder flags are unchanged', async () => {
    const listSessions = vi.fn(async (): Promise<SessionDto[]> => []);
    const target = mountApp(fakeSource({
      listSessions,
      recordingStatus: async () => ({ ...recording, running: false }),
    }));
    await settle();
    const reads = listSessions.mock.calls.length;
    let hidden = true;
    const visibility = vi.spyOn(document, 'hidden', 'get').mockImplementation(() => hidden);
    try {
      document.dispatchEvent(new Event('visibilitychange'));
      listSessions.mockResolvedValueOnce([sessionRow(17)]);
      hidden = false;
      document.dispatchEvent(new Event('visibilitychange'));
      window.dispatchEvent(new Event('focus'));
      await settle();
      expect(listSessions).toHaveBeenCalledTimes(reads + 1);
      navButton(target, 'Sessions').click();
      await settle();
      expect(target.textContent).toContain('Game 17');
    } finally {
      visibility.mockRestore();
    }
  });

  it('reads the sessions again after Start, which inserted the session row', async () => {
    const idle: RecordingStatus = { ...recording, running: false };
    const listSessions = vi.fn(() => Promise.resolve([]));
    const source = fakeSource({
      recordingStatus: () => Promise.resolve(idle),
      listSessions,
      startRecording: () => Promise.resolve(recording),
    });
    const target = mountApp(source);
    await settle();
    const before = listSessions.mock.calls.length;

    recorderButton(target, 'Start recording').click();
    await settle();

    expect(listSessions.mock.calls.length).toBeGreaterThan(before);
  });

  it('reads the library again when the recorder stops by itself, as a watched game exiting does', async () => {
    // Only the interval is faked: `settle` waits on real zero-delay timers.
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    let polls = 0;
    const listSessions = vi.fn(() => Promise.resolve([sessionRow(1)]));
    const source = fakeSource({
      // Recording on the first answer, and gone on every one after: nothing in the window
      // pressed Stop.
      recordingStatus: () => Promise.resolve({ ...recording, running: ++polls === 1 }),
      listSessions,
    });
    mountApp(source);
    await settle();
    const before = listSessions.mock.calls.length;

    await vi.advanceTimersByTimeAsync(500);
    await settle();

    expect(listSessions.mock.calls.length).toBeGreaterThan(before);
  });

  it('does not stack health reads behind one that never answers', async () => {
    // The backend's health command can stall; a `setInterval` that does not look queued another
    // IPC call behind it every five seconds, and the window froze.
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    const health = vi.fn(() => new Promise<never>(() => {}));
    mountApp(fakeSource({ health }));
    await settle();
    expect(health).toHaveBeenCalledTimes(1);

    for (let i = 0; i < 6; i++) await vi.advanceTimersByTimeAsync(5000);

    expect(health).toHaveBeenCalledTimes(1);
  });

  it('does not stack recorder reads behind one that never answers', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    const recordingStatus = vi.fn(() => new Promise<never>(() => {}));
    mountApp(fakeSource({ recordingStatus }));
    await settle();

    await vi.advanceTimersByTimeAsync(10_000);

    expect(recordingStatus).toHaveBeenCalledTimes(1);
  });
});

describe('the sessions view', () => {
  afterEach(() => {
    if (appHandle.current) void unmount(appHandle.current);
    appHandle.current = undefined;
    document.body.innerHTML = '';
  });

  it('shows the markers of the session that is open when another one’s answer arrives late', async () => {
    // Session 1 is clicked, then session 2 before 1's markers have come back. When they do, they
    // belong to a session that is no longer on screen: drawing them put session 1's markers on
    // session 2's timeline.
    let releaseOne: (events: SessionEvent[]) => void = () => {};
    const one = new Promise<SessionEvent[]>((resolve) => {
      releaseOne = resolve;
    });
    const source = fakeSource({
      listSessions: () => Promise.resolve([sessionRow(2), sessionRow(1)]),
      sessionEvents: (id: number) => (id === 1 ? one : Promise.resolve([marker(20)])),
    });
    const target = mountApp(source);
    await settle();
    navButton(target, 'Sessions').click();
    await settle();

    const rows = () => [...target.querySelectorAll<HTMLButtonElement>('[data-region="session-list"] button.row')];
    rows().find((r) => r.textContent?.includes('Game 1'))!.click();
    await settle();
    rows().find((r) => r.textContent?.includes('Game 2'))!.click();
    await settle();

    releaseOne([marker(1), marker(2), marker(3)]);
    await settle();

    const markers = [...target.querySelectorAll('[data-region="session-page"] dl.facts div')].find(
      (d) => d.querySelector('dt')?.textContent === 'Markers',
    );
    expect(markers?.querySelector('dd')?.textContent).toBe('1');
  });
});

describe('the library thumbnails', () => {
  afterEach(() => {
    if (appHandle.current) void unmount(appHandle.current);
    appHandle.current = undefined;
    document.body.innerHTML = '';
  });

  const thumb = { clip_id: 1, path: '/t.jpg', at_ms: 0, cached: true };

  it('says once that clips have no thumbnail, instead of a banner per clip', async () => {
    // Each failing clip used to replace the error banner with its own message, one after
    // another, and any recorder failure that was on screen with them.
    const clipC: ClipDto = { ...clipA, id: 3, path: '/c/c.mp4' };
    const source = fakeSource({
      listClips: () => Promise.resolve([clipA, clipB, clipC]),
      thumbnail: (id: number) =>
        id === 3
          ? Promise.resolve({ ...thumb, clip_id: 3 })
          : Promise.reject({ code: 'internal', message: `clip ${id} is unreadable` }),
    });
    const target = mountApp(source);
    await settle();

    expect(target.querySelector('.banner.error')).toBeNull();
    expect(target.querySelector('.banner.notice')?.textContent).toContain('2 clips have no thumbnail');
  });

  it('does not ask again, on the next refresh, for a thumbnail that could not be made', async () => {
    const thumbnail = vi.fn(() => Promise.reject({ code: 'internal', message: 'unreadable' }));
    const target = mountApp(fakeSource({ thumbnail }));
    await settle();
    expect(thumbnail).toHaveBeenCalledTimes(1);

    // A clip taken from the hotkey refreshes the library and asks for thumbnails again.
    recorderButton(target, 'Save clip').click();
    await settle();

    expect(thumbnail).toHaveBeenCalledTimes(1);
  });

  it('keeps ffmpeg missing as the one banner it always was, and stops asking', async () => {
    const thumbnail = vi.fn(() =>
      Promise.reject({ code: 'ffmpeg_unavailable', message: 'ffmpeg was not found' }),
    );
    const target = mountApp(
      fakeSource({ listClips: () => Promise.resolve([clipA, clipB]), thumbnail }),
    );
    await settle();

    expect(thumbnail).toHaveBeenCalledTimes(1);
    expect(target.querySelector('.banner.error')?.textContent).toContain('ffmpeg was not found');
  });

  it('runs one thumbnail pass at a time, so a clip is not decoded twice', async () => {
    // The mount's pass is still waiting on the first thumbnail when a hotkey clip refreshes
    // the library and asks again. Two passes both missed the cache for the same clip and
    // started two ffmpeg processes for it.
    let release: () => void = () => {};
    const slow = new Promise<typeof thumb>((resolve) => {
      release = () => resolve(thumb);
    });
    const thumbnail = vi.fn((id: number) => (id === 1 ? slow : Promise.resolve({ ...thumb, clip_id: id })));
    const target = mountApp(fakeSource({ thumbnail }));
    await settle();
    expect(thumbnail).toHaveBeenCalledTimes(1);

    recorderButton(target, 'Save clip').click();
    await settle();
    expect(thumbnail.mock.calls.filter(([id]) => id === 1)).toHaveLength(1);

    release();
    await settle();
    expect(thumbnail.mock.calls.filter(([id]) => id === 1)).toHaveLength(1);
  });
});
