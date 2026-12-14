/**
 * What the window says after `update_settings` answers.
 *
 * Pure, for the usual reason: the notice wording is a display rule the headless suite
 * pins rather than a screenshot. The restart sentence arrives whole from the backend
 * (`restart_reason` names the keys); this only decides the saved-vs-nothing part.
 */

import { basename } from './clips';
import type {
  AudioDevice,
  CaptureProfile,
  SettingsDto,
  SettingsUpdate,
  UpdateSettingsOutcome,
  WatchGame,
} from './types';

// Match the setting names in the window, including in the recorder's restart instructions.
const settingLabels: Record<string, string> = {
  'storage.clips_dir': 'clips folder',
  'encode.fps': 'frame rate',
  'encode.output_size': 'output size',
  'encode.bitrate_kbps': 'video quality',
  'mic.enabled': 'microphone',
  'mic.force_mono': 'mono microphone audio',
  'mic.device': 'microphone device',
  'capture.monitor': 'monitor',
  'capture.window': 'window',
  'capture.game_audio': 'game audio',
  'audio.enabled': 'audio',
  'capture.output_device': 'output device',
  'capture.application_audio': 'application audio',
  'events.warcraft_logs': 'World of Warcraft logs',
  'recorder.save_session': 'full session video',
  'games.auto_record': 'automatic recording',
  'games.watch': 'watched games',
  'app.start_with_system': 'start with Windows',
  'app.watch_on_launch': 'watch on launch',
  'app.clip_notifications': 'clip notifications',
  'app.event_notifications': 'event notifications',
};
function displaySetting(key: string) {
  if (key.startsWith('hotkeys.')) return 'hotkeys';
  return settingLabels[key] ?? key.replaceAll(/[._]/g, ' ');
}

export function describeSettingsUpdate(outcome: UpdateSettingsOutcome): string {
  const names = new Set(outcome.applied.map(displaySetting));
  const saved = names.size === 0 ? 'No changes.' :
    'Saved ' + new Intl.ListFormat('en').format(names) + '.';
  const restart = outcome.restart_reason === null ? '' :
    ' ' + outcome.restart_reason.replace(/\b[a-z_]+\.[a-z_]+\b/g, (key) =>
      Object.hasOwn(settingLabels, key) ? displaySetting(key) : key);
  // The registry is a second truth: the setting can be saved while Windows was not changed, and
  // the notice is the only place that says so.
  const autostart = outcome.autostart === null ? '' : ` ${outcome.autostart.detail}`;
  // The hotkey is the other second truth: the file is saved, the process still holds the old chord.
  const hotkey = outcome.hotkey === null ? '' : ` ${outcome.hotkey}`;
  return `${saved}${restart}${autostart}${hotkey}`.trim();
}

/** The quality presets, mirroring the backend table (`QUALITY_PRESETS` in config.rs). */
export const QUALITY_OPTIONS = [
  { value: 'low', label: 'Low (8 Mbit/s)' },
  { value: 'balanced', label: 'Balanced (20 Mbit/s)' },
  { value: 'high', label: 'High (40 Mbit/s)' },
] as const;

/** A monitor index is a whole number from 0; the backend refuses one with no monitor behind it. */
export function monitorIndex(text: string): number | null {
  return /^\d+$/.test(text.trim()) ? Number(text.trim()) : null;
}

/**
 * The capture update for the drafts: only what differs from what is saved, so applying an
 * untouched panel writes nothing, a `custom` bitrate is never overwritten by a preset the
 * user did not pick, and a key another section owns as well is not written back from a stale
 * copy.
 */
export function captureUpdate(
  saved: SettingsDto,
  draft: {
    fps: number;
    outputSize: string;
    micEnabled: boolean;
    micForceMono: boolean;
    quality: string;
    monitor: number;
    window: string;
    micDevice: string;
    outputDevice: string;
    audioMode: 'app' | 'system' | 'off';
    applicationAudio: string;
  },
): SettingsUpdate {
  const update: SettingsUpdate = {};
  // `fps` and `output_size` are shared with the Encoder section, which writes the same keys
  // through its own command. Sent only when this group changed them, an Apply here for a new
  // microphone cannot put back a frame rate the Encoder section saved after this group last read
  // the file.
  if (draft.fps !== saved.fps) update.fps = draft.fps;
  if (draft.outputSize !== saved.output_size) update.output_size = draft.outputSize;
  if (draft.micEnabled !== saved.mic_enabled) update.mic_enabled = draft.micEnabled;
  if (draft.micForceMono !== saved.mic_force_mono) update.mic_force_mono = draft.micForceMono;
  if (draft.quality !== saved.quality && draft.quality !== 'custom') update.quality = draft.quality;
  if (draft.monitor !== saved.capture_monitor) update.capture_monitor = draft.monitor;
  if (draft.window.trim() !== saved.capture_window) update.capture_window = draft.window.trim();
  if (draft.micDevice !== saved.mic_device) update.mic_device = draft.micDevice;
  const audible = draft.audioMode !== 'off';
  if (audible !== saved.audio_enabled) update.audio_enabled = audible;
  if (draft.audioMode !== 'off' && draft.audioMode !== saved.game_audio) {
    update.game_audio = draft.audioMode;
  }
  if (draft.outputDevice !== saved.output_device) update.output_device = draft.outputDevice;
  if (draft.applicationAudio.trim() !== saved.application_audio) {
    update.application_audio = draft.applicationAudio.trim();
  }
  return update;
}

/**
 * The options for a device picker: the Windows default first, then each active device. A saved
 * device that is no longer listed (unplugged) stays selectable as itself, so the panel shows what
 * the file says and an untouched Apply does not rewrite it to the default.
 */
export function deviceOptions(
  devices: AudioDevice[],
  selected: string,
): { value: string; label: string }[] {
  const options = [{ value: '', label: 'Windows default' }];
  for (const device of devices) {
    options.push({
      value: device.id,
      label: device.is_default ? `${device.name} (current default)` : device.name,
    });
  }
  if (selected !== '' && !devices.some((device) => device.id === selected)) {
    options.push({ value: selected, label: 'Saved device (not connected)' });
  }
  return options;
}

/**
 * The name a new watch entry gets when the user gives none: the executable without its `.exe`.
 *
 * `RainbowSix.exe` becomes "RainbowSix" — a label, not a claim about the game. The panel offers an
 * editable name field beside it, because the label is what the user reads in the tray.
 */
export function defaultWatchName(exe: string): string {
  const file = basename(exe.trim());
  return file.replace(/\.exe$/i, '');
}

/**
 * What is wrong with a watch list, or `null` when the recorder would accept it.
 *
 * These are the engine's own rules (`validate_watch_list`) plus the one a panel can add without
 * lying: an entry whose executable does not end in `.exe` can never match a process image, so
 * accepting it would watch nothing while looking like it watched something. An empty list is
 * refused here rather than written, because the backend expresses "no entries" by removing the
 * key — which means the default titles — and a Remove button that silently brought six games back
 * would be a bug the user cannot see.
 */
export function watchListProblem(games: WatchGame[]): string | null {
  if (games.length === 0) {
    return 'The list cannot be empty: with no entries the default titles are watched.';
  }
  const seen: string[] = [];
  for (const game of games) {
    const exe = basename(game.exe.trim());
    if (exe === '') return `${game.name.trim() || 'An entry'} has no executable name to watch for.`;
    if (!/\.exe$/i.test(exe)) {
      return `${exe} does not end in .exe, so no running game can match it.`;
    }
    const key = exe.toLowerCase();
    if (seen.includes(key)) return `${exe} is watched twice.`;
    seen.push(key);
    const profile = game.capture;
    if (game.signal === 'live_client_api' && key !== 'league of legends.exe') {
      return 'Only League of Legends can use the Live Client API.';
    }
    if (profile) {
      if (profile.mode === 'highlights' && profile.events.length === 0) return game.name + ' needs at least one highlight event.';
      for (const rule of profile.events) {
        if (!Number.isInteger(rule.pre_seconds) || rule.pre_seconds < 1 || rule.pre_seconds > 120 ||
            !Number.isInteger(rule.post_seconds) || rule.post_seconds < 0 || rule.post_seconds > 60) {
          return game.name + ' needs 1–120 whole seconds before each event and 0–60 seconds after.';
        }
      }
    }
  }
  return null;
}

const shared = ['kill', 'death', 'assist', 'game_end'];

/** Known feeds are opt-in. Adding a preset only changes the unsaved watch list. */
export const eventGames: readonly WatchGame[] = [
  { name: 'League of Legends', exe: 'League of Legends.exe', signal: 'live_client_api' },
  { name: 'Counter-Strike 2', exe: 'cs2.exe', signal: 'process' },
  { name: 'Dota 2', exe: 'dota2.exe', signal: 'process' },
  { name: 'Rocket League', exe: 'RocketLeague.exe', signal: 'process' },
  { name: 'World of Warcraft', exe: 'Wow.exe', signal: 'process' },
];

/** Use the executable identity, independent of the label the player gave the watch. */
export function highlightKinds(game: WatchGame): string[] {
  switch (basename(game.exe.trim()).toLowerCase()) {
    case 'league of legends.exe':
      return [...shared, 'double_kill', 'triple_kill', 'quadra_kill', 'penta_kill', 'multikill',
        'first_blood', 'ace', 'dragon', 'baron', 'herald', 'void_grub', 'first_turret', 'turret',
        'inhibitor', 'objective'];
    case 'wow.exe':
      return ['boss_kill', 'wipe'];
    case 'rocketleague.exe':
      return ['goal', 'crossbar_hit', 'game_end', 'save', 'demolition', 'goal_assist'];
    case 'cs2.exe':
      return [...shared, 'bomb_planted', 'bomb_defused', 'headshot', 'round_won', 'round_lost', 'round_mvp'];
    case 'dota2.exe':
      return [...shared, 'kill_streak', 'level_up'];
    default:
      return [];
  }
}

function sameProfile(a?: CaptureProfile, b?: CaptureProfile): boolean {
  if (!a || !b) return a === b;
  return a.mode === b.mode && a.events.length === b.events.length &&
    a.events.every((rule) => b.events.some((other) => rule.kind === other.kind &&
      rule.pre_seconds === other.pre_seconds && rule.post_seconds === other.post_seconds));
}

/** Whether two lists are the same entries in the same order, as the panel would write them. */
export function sameWatchList(a: WatchGame[], b: WatchGame[]): boolean {
  return (
    a.length === b.length &&
    a.every(
      (game, i) =>
        game.name === b[i]!.name && game.exe === b[i]!.exe && game.signal === b[i]!.signal &&
        sameProfile(game.capture, b[i]!.capture),
    )
  );
}

/**
 * The "Automatic recording" update: only what differs from what is saved.
 *
 * The two toggles and the watch list are one feature — auto-record watches this list — so they are
 * applied together and the section says so. Sending only the differences keeps a re-apply from
 * rewriting keys the user did not touch and from reporting them as saved.
 */
export function automaticUpdate(
  saved: SettingsDto,
  draft: { autoRecord: boolean; saveSession: boolean; watch: WatchGame[] },
): SettingsUpdate {
  const update: SettingsUpdate = {};
  if (draft.autoRecord !== saved.auto_record) update.auto_record = draft.autoRecord;
  if (draft.saveSession !== saved.save_session) update.save_session = draft.saveSession;
  if (!sameWatchList(draft.watch, saved.watch_games)) update.watch_games = draft.watch;
  return update;
}

/**
 * The sentence that matters when automatic recording is on but nothing is being kept.
 *
 * Auto-record on its own only starts the replay buffer: a game with no highlights integration is
 * then recorded into hotkey clips, and the match itself is never saved. The plan's parity tier is
 * "full session + clips", so the panel says which half is off instead of leaving it to be found
 * out after a match.
 */
export function automaticWarning(draft: { autoRecord: boolean; saveSession: boolean }): string | null {
  return draft.autoRecord && !draft.saveSession
    ? 'Games using the default mode save clips only. The match itself is not kept.'
    : null;
}

/**
 * What is wrong with a chord the user typed, or `null` when the backend's parser would take it.
 *
 * A courtesy check, not the authority: the hotkeys are validated by
 * `replayed_events::hotkey::Hotkey::parse` on the way in, and this mirrors its vocabulary so a
 * typo is answered before a round trip. The shape is modifiers in any order (Ctrl, Alt, Shift),
 * then exactly one key: `F1`–`F24` or a single letter or digit.
 *
 * A letter or digit needs Ctrl or Alt. The chord is registered for the whole desktop session, and
 * a bare `Q` or `5` would be taken from every other program too: the game never sees the key,
 * and neither does chat or a text field, with nothing to say why. Shift does not count: `Shift+F`
 * is how a capital F is typed, so it would swallow every capital F in chat. A F-key is allowed
 * bare or with Shift — it is what a dedicated clip key looks like, and nothing types with it.
 * (Mirrors `Hotkey::parse`, which has no Win modifier.)
 */
export function chordProblem(chord: string): string | null {
  const text = chord.trim();
  if (text === '') return 'A chord cannot be empty.';
  const parts = text.split('+').map((part) => part.trim().toLowerCase());
  const key = parts.pop() ?? '';
  for (const modifier of parts) {
    if (!['ctrl', 'alt', 'shift'].includes(modifier)) {
      return `"${modifier}" is not a modifier: use Ctrl, Alt or Shift.`;
    }
  }
  if (new Set(parts).size !== parts.length) return 'Use each modifier only once.';
  if (key === '' || (parts.length === 0 && ['ctrl', 'alt', 'shift'].includes(key))) {
    // A bare modifier (`Ctrl`, `Ctrl+`) is a chord with no key: it would register nothing.
    return 'A chord needs a keypress too, like Ctrl+F8.';
  }
  if (/^f([1-9]|1[0-9]|2[0-4])$/.test(key)) return null;
  if (/^[a-z0-9]$/.test(key)) {
    return parts.includes('ctrl') || parts.includes('alt')
      ? null
      : `"${text}" would be taken from every program on this PC, the game included, because ${
          parts.length === 0 ? 'a bare' : 'Shift plus a'
        } letter or digit is what you type. Add Ctrl or Alt (like Ctrl+${key.toUpperCase()}), or use an F-key.`;
  }
  return `"${key}" is not a key: use one letter or digit, or F1 to F24.`;
}

/**
 * The clipped chord, in the spelling the backend stores: modifiers title-cased in the order the
 * parser prints them, then the key upper-cased.
 *
 * The panel shows what it will write, and the writer normalises anyway; doing it here too keeps
 * the field from looking unchanged after an apply that did change it.
 */
export function normaliseChord(chord: string): string {
  const parts = chord
    .trim()
    .split('+')
    .map((part) => part.trim())
    .filter((part) => part !== '');
  const key = parts.pop() ?? '';
  const modifiers = new Set(parts.map((part) => part.toLowerCase()));
  const ordered = ['ctrl', 'alt', 'shift']
    .filter((modifier) => modifiers.has(modifier))
    .map((modifier) => modifier.charAt(0).toUpperCase() + modifier.slice(1));
  return [...ordered, key.toUpperCase()].join('+');
}

export const HOTKEY_FIELDS = [
  { key: 'clip_hotkey', label: 'Save clip' },
  { key: 'toggle_recording_hotkey', label: 'Start or stop recording' },
  { key: 'bookmark_hotkey', label: 'Add bookmark' },
  { key: 'screenshot_hotkey', label: 'Take screenshot' },
] as const;

export type HotkeyDraft = Pick<SettingsDto, (typeof HOTKEY_FIELDS)[number]['key']>;

/** Validate the final set, so a swap can be applied as one edit. */
export function hotkeyProblem(draft: HotkeyDraft): string | null {
  const assigned = new Map<string, string>();
  for (const { key, label } of HOTKEY_FIELDS) {
    const text = draft[key].trim();
    if (text === '' && key !== 'clip_hotkey') continue;
    const problem = chordProblem(text);
    if (problem) return `${label} — ${problem}`;
    const chord = normaliseChord(text);
    const other = assigned.get(chord);
    if (other) return `${other} and ${label} both use ${chord}. Choose distinct hotkeys.`;
    assigned.set(chord, label);
  }
  return null;
}

export function hotkeyUpdate(saved: HotkeyDraft, draft: HotkeyDraft): SettingsUpdate {
  const changes: SettingsUpdate = {};
  for (const { key } of HOTKEY_FIELDS) {
    if (draft[key] !== saved[key]) changes[key] = normaliseChord(draft[key]);
  }
  return changes;
}
