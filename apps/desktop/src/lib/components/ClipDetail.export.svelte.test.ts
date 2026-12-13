// @vitest-environment jsdom
import { mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import ClipDetail from './ClipDetail.svelte';
import { toClipView } from '../clips';
import type { ClipAudioLayout } from '../types';

function clip(id: number, screenshot = false) {
  return toClipView({
    id, kind: screenshot ? 'screenshot' : 'clip', path: `/clips/${id}.mp4`,
    started_at_ms: 0, duration_ms: 10_000, size_bytes: 4096, codec: 'h264',
    favourite: false, created_at_ms: 0, title: null, game: null, tags: [],
  }, (path) => path);
}

describe('clip export audio', () => {
  let app: ReturnType<typeof mount> | undefined;
  afterEach(async () => {
    if (app) await unmount(app);
    app = undefined;
    document.body.innerHTML = '';
  });

  async function render(
    layout: (id: number) => Promise<ClipAudioLayout> = async () => 'separate',
    screenshot = false,
  ) {
    const state = $state({ clip: clip(1, screenshot), busy: false });
    const target = document.createElement('div');
    document.body.appendChild(target);
    const onExport = vi.fn();
    const onAudioLayout = vi.fn(layout);
    app = mount(ClipDetail, {
      target,
      props: {
        get clip() { return state.clip; },
        get busy() { return state.busy; },
        onExport, onAudioLayout,
        onTrim: vi.fn(), onFavourite: vi.fn(), onRename: vi.fn(), onTags: vi.fn(),
        onCopy: vi.fn(), onReveal: vi.fn(),
      },
    });
    await tick();
    const panel = () => target.querySelector<HTMLElement>('[data-region=clip-export]');
    const button = () => panel()!.querySelector<HTMLButtonElement>('button.primary')!;
    const sliders = () => [...panel()!.querySelectorAll<HTMLInputElement>('input[type=range]')];
    async function select(label: string, value: string) {
      const field = panel()!.querySelector<HTMLSelectElement>(`select[aria-label="${label}"]`)!;
      field.value = value;
      field.dispatchEvent(new Event('change', { bubbles: true }));
      await tick();
      await tick();
    }
    return { state, onExport, onAudioLayout, panel, button, sliders, select };
  }

  it('exports the default mix or a silent copy without probing', async () => {
    const { button, select, onExport, onAudioLayout } = await render();
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('original');
    await select('Export format', 'discord');
    await select('Export audio', 'silent');
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('discord', { game: 0, mic: 0 });
    expect(onAudioLayout).not.toHaveBeenCalled();
  });

  it('keeps a custom mix across MP4 formats and never sends it to GIF', async () => {
    const { panel, button, sliders, select, onExport, onAudioLayout } = await render();
    await select('Export audio', 'levels');
    expect(onAudioLayout).toHaveBeenCalledWith(1);
    expect(sliders()).toHaveLength(2);
    const game = sliders()[0]!;
    game.value = '46';
    game.dispatchEvent(new Event('input', { bubbles: true }));
    panel()!.querySelector<HTMLButtonElement>('[aria-label="Mute microphone"]')!.click();
    await tick();
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('original', { game: 46, mic: 0 });
    await select('Export format', 'gif');
    expect(sliders()).toHaveLength(0);
    expect(panel()!.querySelector('[aria-label="Export audio"]')).toBeNull();
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('gif');
    await select('Export format', 'vertical');
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('vertical', { game: 46, mic: 0 });
    expect(onAudioLayout).toHaveBeenCalledOnce();
  });

  it.each(['game_app', 'game_mic_app'] as const)('isolates application audio for %s', async (layout) => {
    const { panel, sliders, button, select, onExport } = await render(async () => layout);
    await select('Export audio', 'levels');
    const withMic = layout === 'game_mic_app';
    expect(sliders()).toHaveLength(withMic ? 3 : 2);
    expect(!!panel()!.querySelector('[aria-label="Mute microphone"]')).toBe(withMic);
    panel()!.querySelector<HTMLButtonElement>('[aria-label="Mute application"]')!.click();
    await tick();
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('original', { game: 100, mic: withMic ? 100 : 0, application: 0 });
  });

  it('exposes just one level on a combined track', async () => {
    const { button, sliders, select, onExport } = await render(async () => 'single');
    await select('Export audio', 'levels');
    expect(sliders()).toHaveLength(1);
    const slider = sliders()[0]!;
    slider.value = '37';
    slider.dispatchEvent(new Event('input', { bubbles: true }));
    await tick();
    button().click();
    expect(onExport).toHaveBeenCalledWith('original', { game: 37, mic: 37 });
  });

  it('never sends nonzero audio when the clip has no tracks', async () => {
    const { panel, button, sliders, select, onExport } = await render(async () => 'none');
    await select('Export audio', 'levels');
    expect(sliders()).toHaveLength(0);
    expect(panel()!.textContent).toContain('no audio');
    button().click();
    expect(onExport).toHaveBeenCalledWith('original', { game: 0, mic: 0 });
  });

  it('requires an explicit default or silent choice when tracks cannot be identified', async () => {
    const { button, sliders, select, onExport } = await render(async () => 'unknown');
    await select('Export audio', 'levels');
    expect(sliders()).toHaveLength(0);
    expect(button().disabled).toBe(true);
    await select('Export audio', 'silent');
    button().click();
    expect(onExport).toHaveBeenCalledWith('original', { game: 0, mic: 0 });
    await select('Export audio', 'default');
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('original');
  });

  it('blocks an unresolved or failed request and lets the user retry', async () => {
    const probe = vi.fn<() => Promise<ClipAudioLayout>>()
      .mockRejectedValueOnce(new Error('Audio unavailable'))
      .mockResolvedValueOnce('separate');
    const { panel, button, sliders, select, state } = await render(probe);
    await select('Export audio', 'levels');
    expect(button().disabled).toBe(true);
    panel()!.querySelector<HTMLButtonElement>('button.retry')!.click();
    await tick();
    await tick();
    expect(sliders()).toHaveLength(2);
    expect(button().disabled).toBe(false);
    state.busy = true;
    await tick();
    expect(button().disabled).toBe(true);
  });

  it('discards a late layout from another clip, including a previous mute', async () => {
    let answer!: (result: ClipAudioLayout) => void;
    const { button, sliders, select, state, onExport } = await render((id) =>
      id === 1 ? new Promise((resolve) => (answer = resolve)) : Promise.resolve('single'),
    );
    await select('Export audio', 'levels');
    expect(button().disabled).toBe(true);
    await select('Export audio', 'silent');
    state.clip = clip(2);
    await tick();
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('original');
    await select('Export audio', 'levels');
    answer('separate');
    await tick();
    await tick();
    expect(sliders()).toHaveLength(1);
  });

  it('does not probe or offer export on a screenshot', async () => {
    const { panel, onAudioLayout } = await render(undefined, true);
    expect(panel()).toBeNull();
    expect(onAudioLayout).not.toHaveBeenCalled();
  });
});
