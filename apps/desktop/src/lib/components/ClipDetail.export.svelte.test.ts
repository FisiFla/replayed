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

describe('clip export', () => {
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
    const state = $state({
      clip: clip(1, screenshot), busy: false,
      clips: [clip(1), clip(2), clip(3, true), { ...clip(4), trashedAtMs: 42 }],
    });
    const target = document.createElement('div');
    document.body.appendChild(target);
    const onExport = vi.fn();
    const onAudioLayout = vi.fn(layout);
    app = mount(ClipDetail, {
      target,
      props: {
        get clip() { return state.clip; },
        get clips() { return state.clips; },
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

  it('previews edits without changing the source and combines them with the mix', async () => {
    const { button, select, onExport, panel } = await render();
    const edit = panel()!.querySelector<HTMLButtonElement>('.edit')!;
    expect(panel()!.querySelector('video')).toBeNull();
    edit.click();
    await tick();
    const field = (label: string) => panel()!.querySelector<HTMLInputElement>(`[aria-label="${label}"]`)!;
    const slide = async (label: string, value: string) => {
      const control = field(label);
      control.value = value;
      control.dispatchEvent(new Event('input', { bubbles: true }));
      await tick();
    };
    expect(edit.getAttribute('aria-expanded')).toBe('true');
    const base = panel()!.querySelector<HTMLVideoElement>('video.base')!;
    expect(base.muted).toBe(true);
    expect(field('Horizontal position')).toBeNull();
    await slide('Zoom', '175');
    await slide('Horizontal position', '80');
    await slide('Vertical position', '30');
    await select('Playback speed', '50');
    await select('Colour', 'mono');
    await select('Fade in and out', '250');
    expect(base.playbackRate).toBe(0.5);
    expect(base.classList.contains('mono-look')).toBe(true);
    expect(base.style.objectPosition).toBe('80% 30%');
    expect(base.style.transform).toBe('scale(1.75)');
    expect(panel()!.textContent).toContain('0:20.0');
    // Neither the preview nor its speed change the original player.
    expect(document.querySelector<HTMLVideoElement>('video.player')?.playbackRate).toBe(1);

    await select('Export audio', 'silent');
    edit.click();
    await tick();
    expect(panel()!.querySelector('video')).toBeNull();
    button().click();
    const edits = { zoom: 175, pan_x: 80, pan_y: 30, speed: 50, look: 'mono', fade_ms: 250, overlay: null };
    expect(onExport).toHaveBeenLastCalledWith('original', { game: 0, mic: 0 }, edits);
    await select('Export format', 'gif');
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('gif', undefined, edits);
    panel()!.querySelector<HTMLButtonElement>('.edit-bar .ghost')!.click();
    await tick();
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('gif');
  });

  it('offers active inset videos only and refuses an unavailable selection', async () => {
    const { panel, button, select, state, onExport } = await render();
    panel()!.querySelector<HTMLButtonElement>('.edit')!.click();
    await tick();
    const options = panel()!.querySelectorAll<HTMLOptionElement>('[aria-label="Inset clip"] option');
    expect([...options].map((o) => o.value)).toEqual(['0', '2']);
    await select('Inset clip', '2');
    await select('Inset corner', 'top_left');
    await select('Inset width', '35');
    expect(panel()!.querySelector<HTMLVideoElement>('.inset')?.muted).toBe(true);
    button().click();
    expect(onExport).toHaveBeenCalledWith('original', undefined, {
      zoom: 100, pan_x: 50, pan_y: 50, speed: 100, look: 'natural', fade_ms: 0,
      overlay: { clip_id: 2, created_at_ms: 0, corner: 'top_left', width: 35 },
    });
    state.clips = [{ ...clip(2), createdAtMs: 456 }];
    await tick();
    expect(button().disabled).toBe(true);
    expect(panel()!.querySelector('.inset')).toBeNull();
    expect(panel()!.querySelector<HTMLSelectElement>('[aria-label="Inset clip"]')?.value).toBe('-1');
    await select('Inset clip', '2');
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('original', undefined, expect.objectContaining({
      overlay: { clip_id: 2, created_at_ms: 456, corner: 'top_left', width: 35 },
    }));
    state.clips = [];
    await tick();
    expect(button().disabled).toBe(true);
    expect(panel()!.querySelector('[role=alert]')?.textContent).toContain('unavailable');
    await select('Inset clip', '0');
    expect(button().disabled).toBe(false);
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('original');
  });

  it('resets the edit after a primary id is reused and blocks a trashed source', async () => {
    const { panel, button, state, onExport } = await render();
    panel()!.querySelector<HTMLButtonElement>('.edit')!.click();
    await tick();
    expect(panel()!.querySelector('[data-region=video-editor]')).not.toBeNull();
    state.clip = { ...clip(1), createdAtMs: 123 };
    await tick();
    expect(panel()!.querySelector('[data-region=video-editor]')).toBeNull();
    state.clip = { ...state.clip, trashedAtMs: 42 };
    await tick();
    expect(button().disabled).toBe(true);
    expect(panel()!.querySelector('[role=alert]')?.textContent).toContain('Restore this clip');
    button().click();
    expect(onExport).not.toHaveBeenCalled();
  });

  it('pans vertical video without zooming and keeps that draft separate from uncropped exports', async () => {
    const { panel, button, select, state, onExport } = await render();
    await select('Export format', 'vertical');
    panel()!.querySelector<HTMLButtonElement>('.edit')!.click();
    await tick();
    const x = panel()!.querySelector<HTMLInputElement>('[aria-label="Horizontal position"]')!;
    x.value = '85';
    x.dispatchEvent(new Event('input', { bubbles: true }));
    await tick();
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('vertical', undefined, expect.objectContaining({ pan_x: 85 }));
    await select('Export format', 'original');
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('original');
    await select('Export format', 'vertical');
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('vertical', undefined, expect.objectContaining({ pan_x: 85 }));

    state.clip = clip(2);
    await tick();
    expect(panel()!.querySelector('[data-region=video-editor]')).toBeNull();
    button().click();
    expect(onExport).toHaveBeenLastCalledWith('original');
  });

  it('does not probe or offer export on a screenshot', async () => {
    const { panel, onAudioLayout } = await render(undefined, true);
    expect(panel()).toBeNull();
    expect(onAudioLayout).not.toHaveBeenCalled();
  });
});
