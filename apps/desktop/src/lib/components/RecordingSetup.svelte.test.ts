// @vitest-environment jsdom
import { mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { PortableSetup } from '../types';
import RecordingSetup from './RecordingSetup.svelte';

const saved = {
  auto_record: false, watch_on_launch: false,
  watch_games: [{ name: 'Rocket League', exe: 'RocketLeague.exe', signal: 'process' as const }],
  fps: 30, output_size: '', quality: 'custom',
  clip_hotkey: 'Ctrl+F8', toggle_recording_hotkey: '', bookmark_hotkey: '', screenshot_hotkey: '',
};
const copy: PortableSetup = {
  version: 1, fps: 60, output_size: '1920x1080', quality: null,
  clip_hotkey: 'Ctrl+F8', toggle_recording_hotkey: '', bookmark_hotkey: 'Ctrl+F10', screenshot_hotkey: '',
  watch_games: [{ name: 'Counter-Strike 2', exe: 'cs2.exe', signal: 'process',
    capture: { mode: 'highlights', events: [{ kind: 'kill', pre_seconds: 12, post_seconds: 6 }] } }],
};
let app: ReturnType<typeof mount> | undefined;
afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.replaceChildren();
});

function render() {
  const view = $state({ busy: false, idle: true, dirty: false, settings: { ...saved } });
  const source = {
    exportSetup: vi.fn(async (): Promise<string | null> => 'replayed-settings.json'),
    previewSetup: vi.fn(async (): Promise<PortableSetup | null> => copy),
  };
  const apply = vi.fn(async () => true);
  app = mount(RecordingSetup, { target: document.body, props: {
    source, onApply: apply,
    get settings() { return view.settings; },
    get idle() { return view.idle; },
    get busy() { return view.busy; },
    get dirty() { return view.dirty; },
  } });
  const button = (text: string) => [...document.querySelectorAll('button')]
    .find((el) => el.textContent.includes(text))!;
  const field = (text: string) => [...document.querySelectorAll('label')]
    .find((el) => el.textContent.includes(text))!.querySelector('input')!;
  async function press(el: HTMLButtonElement | HTMLInputElement) {
    el.click();
    await Promise.resolve();
    await tick();
  }
  return { view, source, apply, button, field, press };
}

describe('local recording settings', () => {
  it('exports only saved settings and keeps cancelled or invalid imports read-only', async () => {
    const { source, apply, button, press } = render();
    await press(button('Back up settings'));
    expect(source.exportSetup).toHaveBeenCalledWith();
    expect(document.body.textContent).toContain('replayed-settings.json');
    source.previewSetup.mockResolvedValueOnce(null).mockRejectedValueOnce(new Error('Invalid settings'));
    await press(button('Review backup'));
    expect(button('Apply selected')).toBeUndefined();
    await press(button('Review backup'));
    expect(document.body.textContent).toContain('Invalid settings');
    expect(apply).not.toHaveBeenCalled();
  });

  it('requires explicit selection, preserves custom bitrate and sends only the selected differences', async () => {
    const { source, apply, button, field, press } = render();
    const forged = { ...copy, mic_enabled: true, capture_window: 'other', start_with_system: true };
    source.previewSetup.mockResolvedValueOnce(forged);
    await press(button('Review backup'));
    expect(button('Apply selected').disabled).toBe(true);
    expect(document.body.textContent).toContain('12s before, 6s after');
    await press(field('Video'));
    await press(field('Hotkeys'));
    await press(button('Apply selected'));
    expect(apply).toHaveBeenCalledWith({ fps: 60, output_size: '1920x1080', bookmark_hotkey: 'Ctrl+F10' });
    expect(button('Review backup')).toBeDefined();
  });

  it('rechecks the watcher, recorder and unsaved edits before replacing a watch list', async () => {
    const { view, apply, button, field, press } = render();
    await press(button('Review backup'));
    await press(field('Replace game profiles'));
    expect(button('Apply selected').disabled).toBe(false);
    view.settings.auto_record = true;
    await tick();
    expect(field('Replace game profiles').disabled).toBe(true);
    expect(button('Apply selected').disabled).toBe(true);
    view.settings.auto_record = false;
    view.idle = false;
    await tick();
    expect(button('Apply selected').disabled).toBe(true);
    view.idle = true;
    view.dirty = true;
    await tick();
    expect(button('Apply selected').disabled).toBe(true);
    await press(button('Cancel'));
    expect(apply).not.toHaveBeenCalled();
  });

  it('keeps the preview when active settings reject a change', async () => {
    const { apply, button, field, press } = render();
    apply.mockResolvedValueOnce(false);
    await press(button('Review backup'));
    await press(field('Replace game profiles'));
    await press(button('Apply selected'));
    expect(apply).toHaveBeenCalledWith({ watch_games: copy.watch_games });
    expect(field('Replace game profiles').checked).toBe(true);
  });
});
