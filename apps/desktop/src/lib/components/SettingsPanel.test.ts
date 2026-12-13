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
    mic_device: '',
    output_device: '', application_audio: '',
    save_session: false,
    auto_record: false,
    clip_hotkey: 'Ctrl+F8',
    start_with_system: false,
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

  it('keeps unsaved privacy and hotkey edits while applying another section', async () => {
    const saved = settings({ application_audio: 'Discord.exe' });
    const { target, onApply, refresh } = await mountPanel(saved);
    const appAudio = field(target, 'Separate application audio')!;
    const chord = field(target, 'Chord')!;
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
    button(target, 'Apply hotkey')!.click();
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
    expect(save('crossbar hit')?.checked).toBe(false);
    applyAutomatic(target)!.click();
    expect(onApply).toHaveBeenCalledWith({ watch_games: [{ ...rocket,
      capture: { mode: 'highlights', events: [{ kind: 'goal', pre_seconds: 30, post_seconds: 5 }] },
    }] });
  });

  it('only offers modes the signal can drive and rejects invalid windows', async () => {
    const other = { ...CS2, exe: 'Other.exe', name: 'Other' };
    const { target, onApply } = await mountPanel(settings({ watch_games: [other, LEAGUE] }));
    const select = target.querySelector<HTMLSelectElement>('[aria-label="Capture mode for Other"]')!;
    expect([...select.options].map((o) => o.value)).toEqual(['default', 'manual', 'full_session']);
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

    expect(text(target)).toContain('In force now: Ctrl+F8');
    field(target, 'Chord')!.value = ' shift+ctrl+q ';
    field(target, 'Chord')!.dispatchEvent(new Event('input', { bubbles: true }));
    await settle();
    button(target, 'Apply hotkey')!.click();
    await settle();

    expect(onApply.mock.calls[0]![0]).toEqual({ clip_hotkey: 'Ctrl+Shift+Q' });
  });

  it('refuses a chord the backend could not install, before sending it', async () => {
    const { target, onApply } = await mountPanel(settings());
    field(target, 'Chord')!.value = 'Ctrl+Hovercraft';
    field(target, 'Chord')!.dispatchEvent(new Event('input', { bubbles: true }));
    await settle();

    expect(text(target)).toContain('is not a key');
    expect(button(target, 'Apply hotkey')!.disabled).toBe(true);
    expect(onApply).not.toHaveBeenCalled();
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

  it('sends the toggles alone when only a toggle changed', async () => {
    const { target, onApply } = await mountPanel(settings());
    const toggles = [...target.querySelectorAll<HTMLInputElement>('input[type=checkbox]')];
    // The automatic section's two checkboxes are the last two of the panel.
    const autoRecord = toggles[toggles.length - 2]!;
    autoRecord.checked = true;
    autoRecord.dispatchEvent(new Event('change', { bubbles: true }));
    await settle();
    applyAutomatic(target)!.click();
    await settle();

    expect(onApply.mock.calls[0]![0]).toEqual({ auto_record: true });
  });
});
