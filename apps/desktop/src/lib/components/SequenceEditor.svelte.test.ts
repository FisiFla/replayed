// @vitest-environment jsdom
import { mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { toClipView } from '../clips';
import SequenceEditor from './SequenceEditor.svelte';

function clip(id: number, duration_ms = 10_000) {
  return toClipView({
    id, kind: 'clip', path: `/clips/${id}.mp4`, duration_ms, codec: 'h264',
    started_at_ms: 0, size_bytes: 4096, favourite: false, created_at_ms: 0,
    title: `Game ${id}`, game: null, tags: [],
  }, (path) => `asset://${path}`);
}

describe('sequence editor', () => {
  let app: ReturnType<typeof mount> | undefined;
  afterEach(async () => {
    if (app) await unmount(app);
    app = undefined;
    document.body.replaceChildren();
    vi.restoreAllMocks();
  });

  async function render(clips = [clip(2), clip(1)]) {
    const state = $state({ clips, busy: false });
    const onCancel = vi.fn();
    const onSave = vi.fn();
    app = mount(SequenceEditor, {
      target: document.body,
      props: {
        get clips() { return state.clips; },
        get busy() { return state.busy; },
        onCancel, onSave,
      },
    });
    await tick();
    const button = (label: string) => [...document.querySelectorAll('button')]
      .find((el) => (el.ariaLabel ?? el.textContent.trim()) === label)!;
    const rows = () => [...document.querySelectorAll<HTMLButtonElement>('ol button')];
    const save = () => document.querySelector<HTMLButtonElement>('button.primary')!;
    const problem = () => document.querySelector('[role=alert]')?.textContent;
    const video = () => document.querySelector('video')!;
    async function click(label: string) {
      button(label).click();
      await tick();
    }
    async function edit(field: 'in' | 'out', value: string) {
      const input = document.querySelectorAll('input')[field === 'in' ? 0 : 1]!;
      input.value = value;
      input.dispatchEvent(new Event('input', { bubbles: true }));
      await tick();
    }
    return { state, onCancel, onSave, button, rows, save, problem, video, click, edit };
  }

  it('saves independent duplicate cuts in the chosen order after a library poll', async () => {
    const { state, onSave, rows, edit, click, save, video } = await render();
    await edit('in', '1.001');
    await edit('out', '5.25');
    await click('Duplicate');
    await edit('in', '3');
    await click('Move cut down');
    expect(rows()[2]?.ariaCurrent).toBe('true');
    const player = video();
    player.currentTime = 4;
    state.clips = [clip(3), clip(1), { ...clip(2), displayName: 'Renamed' }];
    await tick();
    expect(rows()).toHaveLength(3);
    expect(rows()[0]?.textContent).toContain('Renamed');
    expect(video()).toBe(player);
    expect(player.currentTime).toBe(4);
    expect(document.body.textContent).toContain('0:16.499 requested');
    save().click();
    expect(onSave).toHaveBeenCalledWith([
      { id: 2, start_ms: 1001, end_ms: 5250 },
      { id: 1, start_ms: 0, end_ms: 10000 },
      { id: 2, start_ms: 3000, end_ms: 5250 },
    ]);
  });

  it('keeps a removed source visible and blocks saving until the user removes it', async () => {
    const { state, onSave, edit, click, rows, save, problem } = await render();
    await edit('out', '9.5');
    state.clips = [clip(2)];
    await tick();
    expect(problem()).toContain('Cut 2');
    expect(problem()).toContain('Source removed');
    expect(rows()[1]?.textContent).toContain('Game 1');
    save().click();
    expect(onSave).not.toHaveBeenCalled();
    rows()[1]!.click();
    await tick();
    expect(document.querySelector('video')).toBeNull();
    await click('Remove');
    save().click();
    expect(onSave).toHaveBeenCalledWith([{ id: 2, start_ms: 0, end_ms: 9500 }]);
    await click('Remove');
    expect(save().disabled).toBe(true);
    expect(problem()).toContain('No cuts');
  });

  it('refuses missing, empty, overprecise and out-of-bounds times', async () => {
    const { edit, save, problem, click, onSave } = await render([clip(7, 10005)]);
    for (const value of ['', '-1', '1.0001', '10.005', '12']) {
      await edit('in', value);
      expect(save().disabled).toBe(true);
      expect(problem()).toContain('Cut 1');
      save().click();
    }
    await edit('in', '1');
    await edit('out', '10.006');
    expect(problem()).toContain('10.005');
    expect(onSave).not.toHaveBeenCalled();
    await click('Full clip');
    save().click();
    expect(onSave).toHaveBeenCalledWith([{ id: 7, start_ms: 0, end_ms: 10005 }]);
  });

  it('enforces the cut and duration budgets, including repeated sources', async () => {
    const { save, problem, click, button, edit } = await render(Array(65).fill(clip(1, 30_000)));
    expect(save().disabled).toBe(true);
    expect(problem()).toContain('64');
    await click('Remove');
    expect(button('Duplicate').disabled).toBe(true);
    expect(problem()).toContain('30 minutes');
    for (let n = 0; n < 4; n++) await click('Remove');
    expect(save().disabled).toBe(false);
    await click('Duplicate');
    await edit('out', '0.001');
    expect(save().disabled).toBe(true);
  });

  it('keeps the active preview in range and switches the video on selection', async () => {
    const { video, edit, rows, click } = await render();
    await edit('in', '2');
    await edit('out', '4.5');
    const player = video();
    expect(player.getAttribute('src')).toBe('asset:///clips/2.mp4');
    expect(player.currentTime).toBe(2);
    player.currentTime = 0.5;
    player.dispatchEvent(new Event('seeked'));
    expect(player.currentTime).toBe(2);
    player.dispatchEvent(new Event('seeked'));
    const pause = vi.spyOn(player, 'pause').mockImplementation(() => {});
    vi.spyOn(player, 'paused', 'get').mockReturnValue(false);
    player.currentTime = 4.5;
    player.dispatchEvent(new Event('timeupdate'));
    expect(pause).toHaveBeenCalledOnce();
    expect(player.currentTime).toBe(2);
    rows()[1]!.click();
    await tick();
    expect(video().getAttribute('src')).toBe('asset:///clips/1.mp4');
    await click('Move cut up');
    expect(rows()[0]?.textContent).toContain('Game 1');
  });

  it('stops trying to seek when a decoder repeatedly reports the old position', async () => {
    const { video, edit } = await render();
    await edit('in', '2');
    const player = video();
    player.currentTime = 0;
    const seek = vi.spyOn(player, 'currentTime', 'set').mockImplementation(() => {});
    for (let i = 0; i < 5; i++) player.dispatchEvent(new Event('seeked'));
    await tick();
    expect(seek).toHaveBeenCalledOnce();
    expect(document.body.textContent).toContain('Preview unavailable');
  });

  it('blocks invalid sources and freezes edits while the command is in flight', async () => {
    const { state, save, onSave, onCancel, click } = await render([{ ...clip(1), isScreenshot: true }]);
    expect(save().disabled).toBe(true);
    expect(document.querySelector('video')).toBeNull();
    state.clips = [clip(1)];
    state.busy = true;
    await tick();
    expect([...document.querySelectorAll('button, input')].every((el) => el.matches(':disabled'))).toBe(true);
    save().click();
    await click('Cancel');
    expect(onSave).not.toHaveBeenCalled();
    expect(onCancel).not.toHaveBeenCalled();
    state.busy = false;
    await tick();
    await click('Cancel');
    expect(onCancel).toHaveBeenCalledOnce();
  });
});
