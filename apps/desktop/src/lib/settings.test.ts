/**
 * The settings notice: what the panel reports after an apply.
 *
 * Same reasoning as the other `*.test.ts` files in this directory: the window cannot
 * be opened here, so the words it shows are pinned here.
 */

import { describe, expect, it } from 'vitest';
import {
  automaticUpdate,
  chordProblem,
  automaticWarning,
  captureUpdate,
  defaultWatchName,
  describeSettingsUpdate,
  deviceOptions,
  highlightKinds,
  hotkeyProblem,
  hotkeyUpdate,
  monitorIndex,
  normaliseChord,
  sameWatchList,
  watchListProblem,
} from './settings';
import type { SettingsDto, UpdateSettingsOutcome } from './types';

function settings(overrides: Partial<SettingsDto> = {}): SettingsDto {
  return {
    clips_dir: '',
    clips_dir_resolved: 'C:\\Users\\player\\replayed\\clips',
    fps: 60,
    output_size: '',
    mic_enabled: false,
    mic_force_mono: false,
    auto_record: false,
    clip_hotkey: 'Ctrl+F8',
    toggle_recording_hotkey: '', bookmark_hotkey: '', screenshot_hotkey: '',
    start_with_system: false, watch_on_launch: false, warcraft_logs_enabled: false, clip_notifications: true, event_notifications: false,
    bitrate_kbps: 20000,
    quality: 'balanced',
    capture_monitor: 0,
    capture_window: '',
    mic_device: '',
    output_device: '', application_audio: '', game_audio: 'app', audio_enabled: true,
    save_session: false,
    watch_games: [{ name: 'League of Legends', exe: 'League of Legends.exe', signal: 'live_client_api' }],
    defaulted: [],
    config_exists: true,
    config_path: 'C:\\Users\\player\\replayed\\config.toml',
    ...overrides,
  };
}

function outcome(overrides: Partial<UpdateSettingsOutcome> = {}): UpdateSettingsOutcome {
  return {
    settings: settings(),
    applied: [],
    restart_required: false,
    restart_reason: null,
    autostart: null,
    hotkey: null,
    ...overrides,
  };
}

describe('per-game highlight choices', () => {
  it('only offers events that the watched executable can report', () => {
    const groups = [
      ['C:\\Games\\CS2.EXE', ['headshot', 'round_won', 'round_lost', 'round_mvp']],
      ['dota2.exe', ['kill_streak', 'level_up']],
      ['RocketLeague.exe', ['save', 'demolition', 'goal_assist']],
      ['WoW.exe', ['boss_kill', 'wipe']],
      ['League of Legends.exe', []],
      ['unknown.exe', []],
    ] as const;
    const kinds = new Set<string>(groups.flatMap(([, choices]) => [...choices]));
    for (const [exe, expected] of groups) {
      const offered = highlightKinds({ name: 'Renamed', exe, signal: 'process' });
      expect(offered.filter((kind) => kinds.has(kind)), exe).toEqual(expected);
    }
  });
});

describe('the settings notice', () => {
  it('says nothing changed when nothing did', () => {
    expect(describeSettingsUpdate(outcome())).toBe('No changes.');
  });

  it('names the settings that were saved', () => {
    expect(
      describeSettingsUpdate(outcome({ applied: ['encode.fps', 'mic.enabled'] })),
    ).toBe('Saved frame rate and microphone.');
  });

  it('groups shortcut changes and preserves the restart instructions', () => {
    const message = describeSettingsUpdate(outcome({
      applied: ['hotkeys.clip', 'hotkeys.bookmark', 'games.watch'],
      hotkey: 'Restart Replayed to use your shortcuts.',
    }));
    expect(message).toBe('Saved hotkeys and watched games. Restart Replayed to use your shortcuts.');
  });

  it('uses the setting label in the restart instructions', () => {
    expect(
      describeSettingsUpdate(
        outcome({
          applied: ['encode.fps'],
          restart_required: true,
          restart_reason: 'Start again to apply encode.fps.',
        }),
      ),
    ).toBe('Saved frame rate. Start again to apply frame rate.');
  });
});

describe('the capture drafts', () => {
  const saved = settings();
  const same = {
    fps: 60,
    outputSize: '',
    micEnabled: false,
    micForceMono: false,
    quality: 'balanced',
    monitor: 0,
    window: '',
    micDevice: '',
    outputDevice: '',
    audioMode: 'app' as const,
    applicationAudio: '',
  };

  it('writes nothing for an untouched panel', () => {
    expect(captureUpdate(saved, same)).toEqual({});
  });

  it('saves mono independently of microphone permission and audio routing', () => {
    expect(captureUpdate(saved, { ...same, micForceMono: true })).toEqual({ mic_force_mono: true });
    expect(captureUpdate(settings({ mic_force_mono: true }), same)).toEqual({ mic_force_mono: false });
  });

  it('sends only the keys that changed, trimming the window title', () => {
    expect(captureUpdate(saved, { ...same, quality: 'high', monitor: 1, window: '  League  ' })).toEqual({
      quality: 'high',
      capture_monitor: 1,
      capture_window: 'League',
    });
  });

  it('sends the keys the Encoder section shares only when this group changed them', () => {
    // The Encoder section saved 120 fps and 1440p after this group read the file; this group's
    // drafts still say 60 and native. Applying a new quality here must not put those back.
    const encoderSaved = settings({ fps: 60, output_size: '' });
    expect(captureUpdate(encoderSaved, { ...same, quality: 'high' })).toEqual({ quality: 'high' });

    expect(captureUpdate(saved, { ...same, fps: 120, outputSize: '1920x1080', micEnabled: true })).toEqual({
      fps: 120,
      output_size: '1920x1080',
      mic_enabled: true,
    });
    // Back to native is a change too, and has to be sent as the empty string.
    const sized = settings({ output_size: '1920x1080' });
    expect(captureUpdate(sized, { ...same, outputSize: '' })).toEqual({ output_size: '' });
  });

  it('never overwrites a custom bitrate with the placeholder option', () => {
    const custom = settings({ quality: 'custom', bitrate_kbps: 12000 });
    expect(captureUpdate(custom, { ...same, quality: 'custom' })).toEqual({});
  });

  it('clears the window with an empty title', () => {
    const windowed = settings({ capture_window: 'Game' });
    expect(captureUpdate(windowed, { ...same, window: '' })).toEqual({ capture_window: '' });
  });

  it('sends a changed device and clears it back to the Windows default', () => {
    expect(captureUpdate(saved, { ...same, micDevice: '{mic-1}', outputDevice: '{out-1}' })).toEqual({
      mic_device: '{mic-1}',
      output_device: '{out-1}',
    });
    const chosen = settings({ mic_device: '{mic-1}' });
    expect(captureUpdate(chosen, { ...same, micDevice: '' })).toEqual({ mic_device: '' });
  });

  it('keeps a saved device that is not connected selectable as itself', () => {
    const device = { id: '{a}', name: 'Blue Yeti', is_default: true };
    expect(deviceOptions([device], '')).toEqual([
      { value: '', label: 'Windows default' },
      { value: '{a}', label: 'Blue Yeti (current default)' },
    ]);
    expect(deviceOptions([], '{gone}')).toEqual([
      { value: '', label: 'Windows default' },
      { value: '{gone}', label: 'Saved device (not connected)' },
    ]);
  });

  it('parses a monitor index only as a whole non-negative number', () => {
    expect(monitorIndex(' 2 ')).toBe(2);
    expect(monitorIndex('-1')).toBeNull();
    expect(monitorIndex('1.5')).toBeNull();
    expect(monitorIndex('')).toBeNull();
  });
});

/** A watch entry, with the panel's own defaults. */
function watch(name: string, exe: string, signal = 'process') {
  return { name, exe, signal };
}

describe('the settings notice', () => {
  it('says what the registry did, after what the file says', () => {
    const message = describeSettingsUpdate(
      outcome({
        applied: ['app.start_with_system'],
        autostart: {
          applied: false,
          detail: 'this build is not Windows and has nothing to register',
        },
      }),
    );
    expect(message).toContain('Saved start with Windows.');
    expect(message).toContain('nothing to register');
  });

  it('adds nothing when no autostart change was made', () => {
    expect(describeSettingsUpdate(outcome({ applied: ['encode.fps'] }))).toBe('Saved frame rate.');
  });
});

describe('the watch list', () => {
  it('names a new entry from the executable when the user gives no name', () => {
    expect(defaultWatchName('RainbowSix.exe')).toBe('RainbowSix');
    expect(defaultWatchName('  C:\\Games\\VALORANT-Win64-Shipping.exe ')).toBe(
      'VALORANT-Win64-Shipping',
    );
    // A file name with no extension is its own name; nothing is invented.
    expect(defaultWatchName('something')).toBe('something');
  });

  it('accepts a list the recorder would accept', () => {
    expect(watchListProblem([watch('R6', 'RainbowSix.exe'), watch('Valorant', 'x.exe')])).toBeNull();
  });

  it('refuses an empty list, because empty means the defaults come back', () => {
    const problem = watchListProblem([]);
    expect(problem).toContain('cannot be empty');
    expect(problem).toContain('default');
  });

  it('refuses an entry whose executable cannot match a running game', () => {
    expect(watchListProblem([watch('R6', '   ')])).toContain('no executable name');
    expect(watchListProblem([watch('R6', 'RainbowSix')])).toContain('does not end in .exe');
  });

  it('only lets League detect a game via the live client, even without an override', () => {
    expect(watchListProblem([watch('League', 'other.exe', 'live_client_api')])).toContain('Only League');
    expect(watchListProblem([watch('Renamed', 'LEAGUE OF LEGENDS.EXE', 'live_client_api')])).toBeNull();
  });

  it('refuses the same executable twice, case-insensitively', () => {
    const problem = watchListProblem([watch('Dota 2', 'dota2.exe'), watch('Dota 2 again', 'DOTA2.EXE')]);
    expect(problem).toContain('watched twice');
  });

  it('compares two lists entry for entry, in order', () => {
    const a = [watch('R6', 'RainbowSix.exe')];
    expect(sameWatchList(a, [watch('R6', 'RainbowSix.exe')])).toBe(true);
    expect(sameWatchList(a, [watch('R6', 'RainbowSix.exe', 'live_client_api')])).toBe(false);
    expect(sameWatchList(a, [watch('R6', 'RainbowSix.exe'), watch('X', 'x.exe')])).toBe(false);
  });
});

describe('applying the automatic-recording section', () => {
  const draft = {
    autoRecord: false,
    saveSession: false,
    watch: [watch('League of Legends', 'League of Legends.exe', 'live_client_api')],
  };

  it('sends nothing when nothing changed', () => {
    expect(automaticUpdate(settings(), draft)).toEqual({});
  });

  it('sends only the toggle that changed, not the whole section', () => {
    expect(automaticUpdate(settings(), { ...draft, autoRecord: true })).toEqual({
      auto_record: true,
    });
    expect(automaticUpdate(settings(), { ...draft, saveSession: true })).toEqual({
      save_session: true,
    });
  });

  it('sends the whole list when an entry changed, because the backend replaces it', () => {
    const next = [...draft.watch, watch('R6', 'RainbowSix.exe')];
    expect(automaticUpdate(settings(), { ...draft, watch: next })).toEqual({
      watch_games: next,
    });
  });
});

describe('the automatic-recording warning', () => {
  it('says what is lost when auto-record is on and nothing is saved', () => {
    const warning = automaticWarning({ autoRecord: true, saveSession: false });
    expect(warning).toContain('clips only');
    expect(warning).toContain('match itself is not kept');
  });

  it('is silent when both are on, or when automatic recording is off', () => {
    expect(automaticWarning({ autoRecord: true, saveSession: true })).toBeNull();
    expect(automaticWarning({ autoRecord: false, saveSession: false })).toBeNull();
  });
});

describe('a hotkey chord', () => {
  it('checks enabled shortcuts as a set and only sends edited bindings', () => {
    const saved = settings({ bookmark_hotkey: 'ctrl+Shift+Q', screenshot_hotkey: 'F10' });
    expect(hotkeyProblem(saved)).toBeNull();
    expect(hotkeyProblem({ ...saved, clip_hotkey: ' ' })).toContain('cannot be empty');
    expect(hotkeyProblem({ ...saved, toggle_recording_hotkey: ' Shift + ctrl + q ' }))
      .toContain('Start or stop recording and Add bookmark both use Ctrl+Shift+Q');
    expect(hotkeyProblem({ ...saved, screenshot_hotkey: 'Q' })).toContain('Add Ctrl or Alt');
    expect(hotkeyProblem({ ...saved, bookmark_hotkey: 'Ctrl+Ctrl+K' })).toContain('only once');
    const draft = { ...saved, clip_hotkey: 'f10', screenshot_hotkey: 'ctrl+f8', bookmark_hotkey: '   ' };
    expect(hotkeyProblem(draft)).toBeNull();
    expect(hotkeyUpdate(saved, draft)).toEqual({
      clip_hotkey: 'F10', screenshot_hotkey: 'Ctrl+F8', bookmark_hotkey: '',
    });
    expect(hotkeyUpdate(saved, { ...saved, toggle_recording_hotkey: 'alt+t' }))
      .toEqual({ toggle_recording_hotkey: 'Alt+T' });
  });

  it('accepts the shapes the backend parser accepts', () => {
    for (const chord of ['Ctrl+F8', 'ctrl+f8', 'Alt+Shift+K', 'F12', 'Ctrl+5', 'Shift+Ctrl+Q']) {
      expect(chordProblem(chord), chord).toBeNull();
    }
  });

  it('names what is wrong with a chord it cannot take', () => {
    expect(chordProblem('')).toContain('cannot be empty');
    expect(chordProblem('Ctrl')).toContain('needs a keypress');
    expect(chordProblem('Meta+K')).toContain('not a modifier');
    expect(chordProblem('Ctrl+Hovercraft')).toContain('not a key');
    expect(chordProblem('Ctrl+F25')).toContain('not a key');
  });

  it('refuses a bare letter or digit, which would be taken from every program', () => {
    // RegisterHotKey with no modifier consumes the key desktop-wide: rebinding Save clip to Q
    // would silently disable Q in the game and in chat.
    expect(chordProblem('Q')).toContain('every program');
    expect(chordProblem('5')).toContain('every program');
    // With a modifier it is an ordinary chord, and a bare F-key stays allowed.
    // The letter F is the one a function-key check could swallow: it is still a letter, and
    // `Hotkey::parse` in `replayed-events` refuses it bare for the same reason.
    expect(chordProblem('F')).toContain('every program');
    expect(chordProblem(' k ')).toContain('every program');
    // Shift alone does not save it: Shift+F is a capital F, taken from every chat box.
    expect(chordProblem('Shift+F')).toContain('every program');
    expect(chordProblem('shift+5')).toContain('Ctrl or Alt');
    expect(chordProblem('Q')).toContain('Ctrl or Alt');
    expect(chordProblem('Ctrl+Q')).toBeNull();
    expect(chordProblem('Alt+Q')).toBeNull();
    expect(chordProblem('Ctrl+Shift+Q')).toBeNull();
    expect(chordProblem('Shift+F8')).toBeNull();
    expect(chordProblem('Ctrl+F')).toBeNull();
    expect(chordProblem('F9')).toBeNull();
    expect(chordProblem('F24')).toBeNull();
  });

  it('writes the chord the way the backend stores it', () => {
    expect(normaliseChord(' shift+ctrl+q ')).toBe('Ctrl+Shift+Q');
    expect(normaliseChord('alt+f9')).toBe('Alt+F9');
    expect(normaliseChord('F8')).toBe('F8');
  });
});
