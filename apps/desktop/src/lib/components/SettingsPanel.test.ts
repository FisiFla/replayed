// @vitest-environment jsdom
/**
 * The automatic-recording section: one feature, two tiers, and the watch list that feeds it.
 *
 * What is under test is the part a screenshot cannot check: that the panel says which half of the
 * feature is off, that adding and removing a game produces exactly the list the backend would
 * write, and that a list the recorder would refuse cannot be applied — including the empty list,
 * which the backend reads as "the default titles", so a Remove button that emptied it would
 * silently bring six games back.
 */

import { mount, tick, unmount } from 'svelte';
import { fromStore, writable } from 'svelte/store';
import { afterEach, describe, expect, it, vi } from 'vitest';

import SettingsPanel from './SettingsPanel.svelte';
import type { SettingsDto, SettingsUpdate, WatchGame } from '../types';

const LEAGUE: WatchGame = {
  name: 'League of Legends',
  exe: 'League of Legends.exe',
  signal: 'live_client_api',
};
const CS2: WatchGame = { name: 'Counter-Strike 2', exe: 'cs2.exe', signal: 'process' };

function settings(overrides: Partial<SettingsDto> = {}): SettingsDto {
  return {
    clips_dir: '',
    clips_dir_resolved: 'C:\\Users\\player\\replayed\\clips',
    fps: 60,
    output_size: '',
    mic_enabled: false,
    mic_force_mono: false,
    mic_device: '',
    output_device: '', application_audio: '', game_audio: 'app', audio_enabled: true,
    save_session: false,
    auto_record: false,
    clip_hotkey: 'Ctrl+F8',
    toggle_recording_hotkey: '', bookmark_hotkey: '', screenshot_hotkey: '',
    start_with_system: false, watch_on_launch: false, warcraft_logs_enabled: false, clip_notifications: true, event_notifications: false,
    bitrate_kbps: 20_000,
    quality: 'balanced',
    capture_monitor: 0,
    capture_window: '',
    watch_games: [LEAGUE, CS2],
    defaulted: [],
    config_exists: true,
    config_path: 'C:\\Users\\player\\replayed\\config.toml',
    ...overrides,
  };
}

describe('the automatic-recording section', () => {
  let app: ReturnType<typeof mount> | undefined;
  afterEach(() => {
    if (app) void unmount(app);
    app = undefined;
    document.body.innerHTML = '';
  });

  async function settle() {
    for (let i = 0; i < 10; i++) {
      await tick();
      await new Promise((r) => setTimeout(r, 0));
    }
  }

  async function mountPanel(value: SettingsDto, onApply = vi.fn()) {
    const saved = writable(value);
    const current = fromStore(saved);
    const target = document.createElement('div');
    document.body.appendChild(target);
    app = mount(SettingsPanel, {
      target,
      props: {
        get settings() { return current.current; },
        recording: null,
        busy: false,
        onApply,
        onChooseClipsDir: () => Promise.resolve(''),
      },
    });
    await settle();
    return { target, onApply, refresh: saved.set };
  }

  function text(target: HTMLElement): string {
    return (target.textContent ?? '').replace(/\s+/g, ' ');
  }

  function button(target: HTMLElement, label: string): HTMLButtonElement | null {
    return (
      [...target.querySelectorAll<HTMLButtonElement>('button')].find(
        (b) => (b.textContent ?? '').replace(/\s+/g, ' ').trim() === label,
      ) ?? null
    );
  }

  /** The input of the field whose label starts with `label`. */
  function field(target: HTMLElement, label: string): HTMLInputElement | null {
    const wrapper = [...target.querySelectorAll<HTMLElement>('label.field')].find((l) =>
      (l.querySelector('span')?.textContent ?? '').trim().startsWith(label),
    );
    return wrapper?.querySelector('input') ?? null;
  }

  function listed(target: HTMLElement): string[] {
    return [...target.querySelectorAll('ul.watch li .watch-name')].map(
      (li) => li.textContent?.trim() ?? '',
    );
  }

  function applyAutomatic(target: HTMLElement): HTMLButtonElement | null {
    return button(target, 'Apply automatic recording');
  }

  function chooseMode(target: HTMLElement, game: WatchGame, value: string) {
    const select = target.querySelector<HTMLSelectElement>('[aria-label="Capture mode for ' + game.name + '"]')!;
    select.value = value;
    select.dispatchEvent(new Event('change', { bubbles: true }));
  }

  it('adds encounter support to the draft only and keeps its native folder request separate', async () => {
    const { target, onApply, refresh } = await mountPanel(settings({ watch_games: [CS2] }));
    const wow = { name: 'World of Warcraft', exe: 'Wow.exe', signal: 'process' } as const;
    const add = () => target.querySelector<HTMLButtonElement>('[aria-label="Add World of Warcraft"]');
    add()!.click();
    await settle();
    expect(add()).toBeNull();
    expect(listed(target)).toContain(wow.name);
    chooseMode(target, wow, 'highlights');
    await settle();
    expect(text(target)).toContain('boss defeated');
    expect(text(target)).toContain('encounter failed');
    expect(text(target)).not.toContain('install the game integration below');
    expect(onApply).not.toHaveBeenCalled();
    button(target, 'Choose Logs folder')!.click();
    expect(onApply).toHaveBeenCalledWith({ warcraft_logs_enabled: true });
    refresh(settings({ watch_games: [CS2], warcraft_logs_enabled: true }));
    await settle();
    expect(listed(target)).toContain(wow.name);
    button(target, 'Disconnect logs')!.click();
    expect(onApply).toHaveBeenCalledWith({ warcraft_logs_enabled: false });
  });

  it('never widens recording to desktop sound without an explicit change', async () => {
    const { target, onApply, refresh } = await mountPanel(settings());
    const select = target.querySelector<HTMLSelectElement>('[aria-describedby="audio-mode-help"]')!;
    const set = async (value: string) => {
      select.value = value;
      select.dispatchEvent(new Event('change', { bubbles: true }));
      await tick();
    };
    expect(select.value).toBe('app');
    expect(text(target)).toContain('its track stays silent');
    await set('system');
    expect(text(target)).toContain('including calls and notifications');
    button(target, 'Apply capture')!.click();
    expect(onApply).toHaveBeenLastCalledWith({ game_audio: 'system' });
    refresh(settings({ game_audio: 'system' }));
    await tick();
    await set('off');
    button(target, 'Apply capture')!.click();
    expect(onApply).toHaveBeenLastCalledWith({ audio_enabled: false });
    refresh(settings({ game_audio: 'system', audio_enabled: false }));
    await tick();
    await set('app');
    button(target, 'Apply capture')!.click();
    expect(onApply).toHaveBeenLastCalledWith({ audio_enabled: true, game_audio: 'app' });
  });

  it('shows Force mono only for an enabled mic and keeps the preference when the mic is off', async () => {
    const { target, onApply, refresh } = await mountPanel(settings());
    const mic = [...target.querySelectorAll('label.check')]
      .find((label) => label.textContent?.includes('Record microphone'))!.querySelector('input')!;
    const mono = () => target.querySelector<HTMLInputElement>('[aria-describedby="mic-mono-help"]');
    expect(mono()).toBeNull();
    mic.click();
    await tick();
    expect(mono()!.checked).toBe(false);
    mono()!.click();
    await tick();
    button(target, 'Apply capture')!.click();
    expect(onApply).toHaveBeenLastCalledWith({ mic_enabled: true, mic_force_mono: true });
    refresh(settings({ mic_enabled: true, mic_force_mono: true }));
    await tick();
    mic.click();
    await tick();
    expect(mono()).toBeNull();
    button(target, 'Apply capture')!.click();
    expect(onApply).toHaveBeenLastCalledWith({ mic_enabled: false });
    refresh(settings({ mic_force_mono: true }));
    await tick();
    mic.click();
    await tick();
    expect(mono()!.checked).toBe(true);
  });

  it('blocks conflicting audio tracks until the operator explicitly clears them', async () => {
    const { target } = await mountPanel(settings({ application_audio: 'Chat.exe' }));
    const select = target.querySelector<HTMLSelectElement>('[aria-describedby="audio-mode-help"]')!;
    select.value = 'system';
    select.dispatchEvent(new Event('change', { bubbles: true }));
    await tick();
    expect(button(target, 'Apply capture')!.disabled).toBe(true);
    expect(field(target, 'Separate application audio')!.value).toBe('Chat.exe');
  });

  it('keeps unsaved privacy and hotkey edits while applying another section', async () => {
    const saved = settings({ application_audio: 'Discord.exe' });
    const { target, onApply, refresh } = await mountPanel(saved);
    const appAudio = field(target, 'Separate application audio')!;
    const chord = field(target, 'Save clip')!;
    appAudio.value = '';
    appAudio.dispatchEvent(new Event('input', { bubbles: true }));
    chord.value = ' shift+ctrl+q ';
    chord.dispatchEvent(new Event('input', { bubbles: true }));
    chooseMode(target, CS2, 'manual');
    await tick();
    applyAutomatic(target)!.click();
    const watch_games: WatchGame[] = [LEAGUE, { ...CS2, capture: { mode: 'manual', events: [] } }];
    expect(onApply).toHaveBeenLastCalledWith({ watch_games });
    refresh({ ...saved, watch_games });
    await tick();
    expect(appAudio.value).toBe('');
    button(target, 'Apply capture')!.click();
    expect(onApply).toHaveBeenLastCalledWith({ application_audio: '' });
    refresh(settings({ watch_games }));
    await tick();
    expect(chord.value).toBe(' shift+ctrl+q ');
    button(target, 'Apply hotkeys')!.click();
    expect(onApply).toHaveBeenLastCalledWith({ clip_hotkey: 'Ctrl+Shift+Q' });
    refresh(settings({ watch_games, clip_hotkey: 'Ctrl+Shift+Q' }));
    await tick();
    expect(chord.value).toBe('Ctrl+Shift+Q');
    applyAutomatic(target)!.click();
    expect(onApply).toHaveBeenLastCalledWith({});
  });

  it('keeps edited highlight timings through capture and encoder refreshes with fresh objects', async () => {
    const { target, onApply, refresh } = await mountPanel(settings());
    chooseMode(target, CS2, 'highlights');
    await tick();
    const timing = '[aria-label="Seconds before kill for Counter-Strike 2"]';
    const before = target.querySelector<HTMLInputElement>(timing)!;
    before.value = '48';
    before.dispatchEvent(new Event('input', { bubbles: true }));
    const audio = field(target, 'Separate application audio')!;
    audio.value = '  Chat.exe  ';
    audio.dispatchEvent(new Event('input', { bubbles: true }));
    await tick();
    button(target, 'Apply capture')!.click();
    expect(onApply).toHaveBeenLastCalledWith({ application_audio: 'Chat.exe' });
    refresh(structuredClone(settings({ application_audio: 'Chat.exe' })));
    await tick();
    expect(audio.value).toBe('Chat.exe');
    refresh(structuredClone(settings({ application_audio: 'Chat.exe', fps: 30 })));
    await tick();
    expect(target.querySelector<HTMLInputElement>(timing)?.value).toBe('48');
    applyAutomatic(target)!.click();
    const { watch_games }: SettingsUpdate = onApply.mock.lastCall![0];
    expect(watch_games?.[1]?.capture?.events[0]).toEqual({ kind: 'kill', pre_seconds: 48, post_seconds: 5 });
    refresh(settings({ application_audio: 'Chat.exe', fps: 30, watch_games: watch_games! }));
    await tick();
    applyAutomatic(target)!.click();
    expect(onApply).toHaveBeenLastCalledWith({});
    button(target, 'Apply capture')!.click();
    expect(onApply).toHaveBeenLastCalledWith({});
  });

  it('keeps individual timings through a mode change without mutating saved settings', async () => {
    const saved = settings({ auto_record: true });
    const { target, onApply } = await mountPanel(saved);
    chooseMode(target, CS2, 'highlights');
    await tick();
    const option = (name: string) => target.querySelector<HTMLInputElement>(
      '[aria-label="' + name + ' for Counter-Strike 2"]',
    )!;
    expect(option('Save pentakill')).toBeNull();
    for (const tag of ['kill', 'death', 'assist']) {
      option('Save ' + tag).click();
      await tick();
    }
    expect(applyAutomatic(target)!.disabled).toBe(true);
    option('Save bomb planted').click();
    await tick();
    for (const [side, value] of [['before', '17'], ['after', '0']] as const) {
      const input = option('Seconds ' + side + ' bomb planted');
      input.value = value;
      input.dispatchEvent(new Event('input', { bubbles: true }));
      await tick();
    }
    chooseMode(target, CS2, 'full_match');
    await tick();
    expect(option('Save kill')).toBeNull();
    chooseMode(target, CS2, 'highlights');
    await tick();
    expect(option('Seconds before bomb planted').value).toBe('17');
    expect(saved.watch_games[1]?.capture).toBeUndefined();
    applyAutomatic(target)!.click();
    expect(onApply).toHaveBeenCalledWith({ watch_games: [LEAGUE, { ...CS2,
      capture: { mode: 'highlights', events: [{ kind: 'bomb_planted', pre_seconds: 17, post_seconds: 0 }] },
    }] });
  });

  it.each(['full_session', 'full_match'] as const)('opts into separate %s clips and keeps the recording mode', async (mode) => {
    const { target, onApply, refresh } = await mountPanel(settings({ auto_record: true }));
    const option = (name: string) => target.querySelector<HTMLInputElement>(
      '[aria-label="' + name + ' for Counter-Strike 2"]',
    )!;
    const click = async (label: string) => {
      option(label).click();
      await tick();
    };
    const automatic = 'Save automatic clips';
    chooseMode(target, CS2, mode);
    await tick();
    expect(option(automatic).checked).toBe(false);
    expect(option('Save kill')).toBeNull();
    await click(automatic);
    expect(!!option('Save game end')).toBe(mode === 'full_session');
    for (const kind of ['kill', 'death', 'assist']) await click('Save ' + kind);
    expect(option(automatic).checked).toBe(false);
    expect(applyAutomatic(target)!.disabled).toBe(false);
    await click('Save headshot');
    expect(option(automatic).checked).toBe(true);

    for (const [side, invalid, valid] of [['before', '121', '120'], ['after', '61', '60']] as const) {
      const input = option('Seconds ' + side + ' headshot');
      for (const value of ['', invalid, '1.5', valid]) {
        input.value = value;
        input.dispatchEvent(new Event('input', { bubbles: true }));
        await tick();
        expect(applyAutomatic(target)!.disabled).toBe(value !== valid);
      }
    }

    chooseMode(target, CS2, 'manual');
    await tick();
    expect(option(automatic)).toBeNull();
    chooseMode(target, CS2, mode);
    await tick();
    expect(option('Seconds before headshot').value).toBe('120');
    await click(automatic);
    applyAutomatic(target)!.click();
    expect(onApply).toHaveBeenLastCalledWith({ watch_games: [LEAGUE, { ...CS2, capture: { mode, events: [] } }] });
    await click(automatic);
    applyAutomatic(target)!.click();
    const watch_games = [LEAGUE, { ...CS2, capture: {
      mode, events: [{ kind: 'headshot', pre_seconds: 120, post_seconds: 60 }],
    } }];
    expect(onApply).toHaveBeenLastCalledWith({ watch_games });
    refresh(settings({ auto_record: true, watch_games }));
    await tick();
    expect(option(automatic).checked).toBe(true);
    applyAutomatic(target)!.click();
    expect(onApply).toHaveBeenLastCalledWith({});
  });

  it('offers only match-wide Rocket League events and opts into goals first', async () => {
    const rocket = { ...CS2, exe: 'ROCKETleague.exe', name: 'Rocket League' };
    const { target, onApply } = await mountPanel(settings({ watch_games: [rocket] }));
    expect(text(target)).not.toContain('49123');
    chooseMode(target, rocket, 'highlights');
    await tick();
    expect(text(target)).toContain('both teams');
    expect(text(target)).toContain('49123');
    const save = (label: string) => target.querySelector<HTMLInputElement>(
      '[aria-label="Save ' + label + ' for Rocket League"]',
    );
    expect(save('goal')?.checked).toBe(true);
    expect(save('kill')).toBeNull();
    for (const label of ['crossbar hit', 'goal save', 'demolition', 'goal assist']) {
      expect(save(label)?.checked).toBe(false);
    }
    save('goal save')!.click();
    await tick();
    applyAutomatic(target)!.click();
    expect(onApply).toHaveBeenCalledWith({ watch_games: [{ ...rocket,
      capture: { mode: 'highlights', events: [
        { kind: 'goal', pre_seconds: 30, post_seconds: 5 },
        { kind: 'save', pre_seconds: 30, post_seconds: 5 },
      ] },
    }] });
  });

  it('only offers modes the signal can drive and rejects invalid windows', async () => {
    const other = { ...CS2, exe: 'Other.exe', name: 'Other' };
    const { target, onApply } = await mountPanel(settings({ watch_games: [other, LEAGUE] }));
    const select = target.querySelector<HTMLSelectElement>('[aria-label="Capture mode for Other"]')!;
    expect([...select.options].map((o) => o.value)).toEqual(['default', 'manual', 'full_session']);
    chooseMode(target, other, 'full_session');
    await tick();
    expect(target.querySelector('[aria-label="Save automatic clips for Other"]')).toBeNull();
    chooseMode(target, other, 'default');
    await tick();
    chooseMode(target, LEAGUE, 'highlights');
    await tick();
    expect(target.querySelector('[aria-label="Save pentakill for League of Legends"]')).not.toBeNull();
    const before = target.querySelector<HTMLInputElement>('[aria-label="Seconds before kill for League of Legends"]')!;
    for (const value of ['', '0', '121', '1.5']) {
      before.value = value;
      before.dispatchEvent(new Event('input', { bubbles: true }));
      await tick();
      expect(applyAutomatic(target)!.disabled).toBe(true);
    }
    chooseMode(target, LEAGUE, 'default');
    await tick();
    expect(applyAutomatic(target)!.disabled).toBe(false);
    applyAutomatic(target)!.click();
    expect(onApply).toHaveBeenCalledWith({});
  });

  it('opts into a separate process explicitly, refusing paths in the executable field', async () => {
    const { target, onApply } = await mountPanel(settings());
    const input = field(target, 'Separate application audio')!;
    const set = async (value: string) => {
      input.value = value;
      input.dispatchEvent(new Event('input', { bubbles: true }));
      await tick();
    };
    await set('C:\\Program Files\\Discord.exe');
    expect(button(target, 'Apply capture')!.disabled).toBe(true);
    await set('Discord.exe');
    expect(text(target)).toContain('Missing sources are silent');
    button(target, 'Apply capture')!.click();
    expect(onApply).toHaveBeenCalledWith({ application_audio: 'Discord.exe' });
  });

  it('lists every watched game with its executable', async () => {
    const { target } = await mountPanel(settings());
    expect(listed(target)).toEqual(['League of Legends', 'Counter-Strike 2']);
    expect(text(target)).toContain('Live Client API');
  });

  it('says which half of the feature is off when auto-record has no session save', async () => {
    const { target } = await mountPanel(settings({ auto_record: true, save_session: false }));
    const warning = target.querySelector('.warn-note')?.textContent ?? '';
    expect(warning.replace(/\s+/g, ' ')).toContain('clips only');
  });

  it('does not warn when the full session is kept as well', async () => {
    const { target } = await mountPanel(settings({ auto_record: true, save_session: true }));
    expect(target.querySelector('.warn-note')).toBeNull();
  });

  it('adds a game with the executable reduced to its file name, then applies the list', async () => {
    const { target, onApply } = await mountPanel(settings());
    field(target, 'Executable')!.value = 'C:\\Games\\RainbowSix.exe';
    field(target, 'Executable')!.dispatchEvent(new Event('input', { bubbles: true }));
    // A flush before the click: the Add button is disabled while the field is empty, and the
    // disabled attribute is only cleared once Svelte has re-rendered.
    await settle();
    button(target, 'Add game')!.click();
    await settle();

    // The name defaulted to the executable's stem, and the pasted directory is gone.
    expect(listed(target)).toContain('RainbowSix');
    applyAutomatic(target)!.click();
    await settle();

    const update: SettingsUpdate = onApply.mock.calls[0]![0];
    expect(update.watch_games?.map((game) => game.exe)).toEqual([
      'League of Legends.exe',
      'cs2.exe',
      'RainbowSix.exe',
    ]);
    // Toggles were not touched, so they are not in the update.
    expect(update.auto_record).toBeUndefined();
    expect(update.save_session).toBeUndefined();
  });

  it('removes an entry without touching the file until applied', async () => {
    const { target, onApply } = await mountPanel(settings());
    target.querySelector<HTMLButtonElement>('button[aria-label="Stop watching Counter-Strike 2"]')!
      .click();
    await settle();

    expect(listed(target)).toEqual(['League of Legends']);
    expect(onApply).not.toHaveBeenCalled();
    applyAutomatic(target)!.click();
    await settle();
    const update: SettingsUpdate = onApply.mock.calls[0]![0];
    expect(update.watch_games?.map((game) => game.exe)).toEqual(['League of Legends.exe']);
  });

  it('refuses a list the recorder would refuse, and says why', async () => {
    const { target } = await mountPanel(settings());
    field(target, 'Executable')!.value = 'CS2.EXE';
    field(target, 'Executable')!.dispatchEvent(new Event('input', { bubbles: true }));
    await settle();
    button(target, 'Add game')!.click();
    await settle();

    expect(text(target)).toContain('watched twice');
    expect(applyAutomatic(target)!.disabled).toBe(true);
  });

  it('refuses the exact same executable twice, instead of throwing on the duplicate row', async () => {
    // A keyed each over `exe` threw each_key_duplicate here, so the list never updated and the
    // explanation never appeared; the case-variant test above has different keys and missed it.
    const { target } = await mountPanel(settings());
    field(target, 'Executable')!.value = 'cs2.exe';
    field(target, 'Executable')!.dispatchEvent(new Event('input', { bubbles: true }));
    await settle();
    button(target, 'Add game')!.click();
    await settle();

    expect(listed(target)).toEqual(['League of Legends', 'Counter-Strike 2', 'cs2']);
    expect(text(target)).toContain('cs2.exe is watched twice');
    expect(applyAutomatic(target)!.disabled).toBe(true);
  });

  it('refuses to empty the list, because that brings the default titles back', async () => {
    const { target } = await mountPanel(settings());
    target.querySelector<HTMLButtonElement>('button[aria-label="Stop watching Counter-Strike 2"]')!
      .click();
    await settle();
    target.querySelector<HTMLButtonElement>('button[aria-label="Stop watching League of Legends"]')!
      .click();
    await settle();

    expect(listed(target)).toEqual([]);
    expect(text(target)).toContain('cannot be empty');
    expect(applyAutomatic(target)!.disabled).toBe(true);
  });

  it('saves the clip hotkey in the spelling the backend stores, and names what is in force', async () => {
    const onApply = vi.fn();
    const target = document.createElement('div');
    document.body.appendChild(target);
    app = mount(SettingsPanel, {
      target,
      props: {
        settings: settings(),
        recording: null,
        busy: false,
        onApply,
        onChooseClipsDir: () => Promise.resolve(''),
        hotkeyInForce: 'Ctrl+F8',
      },
    });
    await settle();

    expect(text(target)).toContain('current clip hotkey is Ctrl+F8');
    field(target, 'Save clip')!.value = ' shift+ctrl+q ';
    field(target, 'Save clip')!.dispatchEvent(new Event('input', { bubbles: true }));
    await settle();
    button(target, 'Apply hotkeys')!.click();
    await settle();

    expect(onApply.mock.calls[0]![0]).toEqual({ clip_hotkey: 'Ctrl+Shift+Q' });
  });

  it('refuses a chord the backend could not install, before sending it', async () => {
    const { target, onApply } = await mountPanel(settings());
    field(target, 'Save clip')!.value = 'Ctrl+Hovercraft';
    field(target, 'Save clip')!.dispatchEvent(new Event('input', { bubbles: true }));
    await settle();

    expect(text(target)).toContain('is not a key');
    expect(button(target, 'Apply hotkeys')!.disabled).toBe(true);
    expect(onApply).not.toHaveBeenCalled();
  });

  it('edits all optional hotkeys together, keeping drafts through unrelated saves', async () => {
    const saved = settings({ bookmark_hotkey: 'Ctrl+F9', screenshot_hotkey: 'Alt+S' });
    const { target, onApply, refresh } = await mountPanel(saved);
    const apply = button(target, 'Apply hotkeys')!;
    const edit = (label: string, value: string) => {
      const input = field(target, label)!;
      input.value = value;
      input.dispatchEvent(new Event('input', { bubbles: true }));
    };
    expect(field(target, 'Add bookmark')!.value).toBe('Ctrl+F9');
    expect(field(target, 'Take screenshot')!.value).toBe('Alt+S');
    expect(text(target)).toContain('Quit and reopen');
    edit('Start or stop', ' ctrl + f9 ');
    await tick();
    expect(apply.disabled).toBe(true);
    expect(text(target)).toContain('both use Ctrl+F9');
    edit('Add bookmark', 'shift+alt+b');
    edit('Take screenshot', ' ');
    refresh({ ...saved, fps: 30 });
    await tick();
    expect(apply.disabled).toBe(false);
    apply.click();
    expect(onApply).toHaveBeenCalledWith({
      toggle_recording_hotkey: 'Ctrl+F9', bookmark_hotkey: 'Alt+Shift+B', screenshot_hotkey: '',
    });
    refresh({ ...saved, fps: 30, ...onApply.mock.calls[0]![0] });
    await tick();
    expect(field(target, 'Start or stop')!.value).toBe('Ctrl+F9');
    expect(field(target, 'Add bookmark')!.value).toBe('Alt+Shift+B');
    expect(field(target, 'Take screenshot')!.value).toBe('');
  });

  it('keeps game event notifications opt-in and saves both controls independently of capture', async () => {
    const { target, onApply } = await mountPanel(settings());
    const boxes = target.querySelectorAll<HTMLInputElement>('#settings-notifications input[type=checkbox]');
    expect([...boxes].map((box) => box.checked)).toEqual([true, false]);
    boxes[0]!.click();
    boxes[1]!.click();
    await settle();
    button(target, 'Apply notifications')!.click();
    expect(onApply).toHaveBeenCalledWith({ clip_notifications: false, event_notifications: true });
  });

  it('persists the start-with-Windows switch on its own Apply', async () => {
    // The file is the switch; the registry is applied after the write and reported separately.
    const { target, onApply } = await mountPanel(settings());
    const checkboxes = [...target.querySelectorAll<HTMLInputElement>('input[type=checkbox]')];
    // The startup switch is the first checkbox on the page (Library, Startup, Capture, ...).
    const startup = checkboxes[0]!;
    expect(startup.checked).toBe(false);
    startup.checked = true;
    startup.dispatchEvent(new Event('change', { bubbles: true }));
    await settle();
    button(target, 'Apply startup')!.click();
    await settle();

    expect(onApply.mock.calls[0]![0]).toEqual({ start_with_system: true });
  });

  it('requires explicit launch consent and clears it when automatic recording is disabled', async () => {
    const { target, onApply, refresh } = await mountPanel(settings());
    const auto = target.querySelector<HTMLInputElement>('#settings-automatic input[type=checkbox]')!;
    const launch = target.querySelector<HTMLInputElement>('[aria-describedby="launch-watcher-note"]')!;
    expect(launch.disabled).toBe(true);
    auto.click();
    await tick();
    expect(launch.checked).toBe(false);
    launch.click();
    await tick();
    applyAutomatic(target)!.click();
    expect(onApply).toHaveBeenLastCalledWith({ auto_record: true, watch_on_launch: true });
    refresh(settings({ auto_record: true, watch_on_launch: true }));
    await settle();
    auto.click();
    await tick();
    expect(launch.checked).toBe(false);
    expect(launch.disabled).toBe(true);
    applyAutomatic(target)!.click();
    expect(onApply).toHaveBeenLastCalledWith({ auto_record: false, watch_on_launch: false });
  });

  it('sends the toggles alone when only a toggle changed', async () => {
    const { target, onApply } = await mountPanel(settings());
    const autoRecord = target.querySelector<HTMLInputElement>('#settings-automatic input[type=checkbox]')!;
    autoRecord.checked = true;
    autoRecord.dispatchEvent(new Event('change', { bubbles: true }));
    await settle();
    applyAutomatic(target)!.click();
    await settle();

    expect(onApply.mock.calls[0]![0]).toEqual({ auto_record: true });
  });
});
