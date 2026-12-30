// @vitest-environment jsdom
import { mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { toClipView, type ClipView } from '../clips';
import { readProjects, writeProjects } from '../sequence';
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
    localStorage.clear();
  });

  async function render(clips = [clip(2), clip(1)], library?: ClipView[]) {
    const state = $state({ clips, library, busy: false });
    const onCancel = vi.fn();
    const onSave = vi.fn();
    const onProtect = vi.fn(async (sources: ClipView[]) => {
      for (const source of sources) source.favourite = true;
    });
    const editor = mount(SequenceEditor, {
      target: document.body,
      props: {
        get clips() { return state.clips; },
        get library() { return state.library ?? state.clips; },
        get busy() { return state.busy; },
        onCancel, onSave, onProtect,
      },
    });
    app = editor;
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
      const input = document.querySelectorAll<HTMLInputElement>('input[type=number]')[field === 'in' ? 0 : 1]!;
      input.value = value;
      input.dispatchEvent(new Event('input', { bubbles: true }));
      await tick();
    }
    async function nameProject(value: string) {
      const input = document.querySelector<HTMLInputElement>('input[aria-label="Project name"]')!;
      input.value = value;
      input.dispatchEvent(new Event('input', { bubbles: true }));
      await tick();
    }
    const picker = (name: string) => document.querySelector<HTMLSelectElement>(`select[aria-label="${name}"]`)!;
    async function choose(name: 'Action history' | 'Library clip' | 'Output' | 'Cut framing', position: number) {
      const input = picker(name);
      input.selectedIndex = position;
      input.dispatchEvent(new Event('change', { bubbles: true }));
      await tick();
    }
    return { state, onCancel, onSave, requestLeave: editor.requestLeave, onProtect, button, rows, save, problem,
      video, click, edit, nameProject, picker, choose };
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
      { id: 2, created_at_ms: 0, gain_bps: 10_000, start_ms: 1001, end_ms: 5250 },
      { id: 1, created_at_ms: 0, gain_bps: 10_000, start_ms: 0, end_ms: 10000 },
      { id: 2, created_at_ms: 0, gain_bps: 10_000, start_ms: 3000, end_ms: 5250 },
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
    expect(onSave).toHaveBeenCalledWith([{ id: 2, created_at_ms: 0, gain_bps: 10_000, start_ms: 0, end_ms: 9500 }]);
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
    expect(onSave).toHaveBeenCalledWith([{ id: 7, created_at_ms: 0, gain_bps: 10_000, start_ms: 0, end_ms: 10005 }]);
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

  it('marks a cut from the preview clock and never saves an empty cut', async () => {
    const { button, click, video, save, onSave } = await render([clip(7)]);
    const player = video();
    const seek = async (position: number) => {
      player.currentTime = position;
      player.dispatchEvent(new Event('seeked'));
      await tick();
    };
    expect(button('Set in here').disabled).toBe(true);
    await seek(1.2354);
    expect(document.body.textContent).toContain('0:01.235');
    await click('Set in here');
    expect(button('Set out here').disabled).toBe(true);
    await seek(1.2354);
    expect(button('Set out here').disabled).toBe(true);
    await seek(8.9006);
    await click('Set out here');
    await click('Duplicate');
    await click('Full clip');
    save().click();
    expect(onSave).toHaveBeenCalledWith([
      { id: 7, created_at_ms: 0, gain_bps: 10_000, start_ms: 1235, end_ms: 8901 },
      { id: 7, created_at_ms: 0, gain_bps: 10_000, start_ms: 0, end_ms: 10000 },
    ]);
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
    seek.mockRestore();
    player.currentTime = 2.5;
    player.dispatchEvent(new Event('seeked'));
    await tick();
    expect(document.body.textContent).not.toContain('Preview unavailable');
  });

  it('splits only inside the active range and keeps both halves independently undoable', async () => {
    const { click, edit, button, video, rows, onSave } = await render([clip(7)]);
    await edit('in', '1');
    await edit('out', '8');
    const player = video();
    expect(button('Split here').disabled).toBe(true);
    player.currentTime = 7.9997;
    player.dispatchEvent(new Event('seeked'));
    await tick();
    expect(button('Split here').disabled).toBe(true);
    player.currentTime = 3.1256;
    player.dispatchEvent(new Event('seeked'));
    await tick();
    const seeking = vi.spyOn(player, 'seeking', 'get').mockReturnValue(true);
    await click('Split here');
    expect(rows()).toHaveLength(1);
    seeking.mockRestore();
    await click('Split here');
    expect(rows()).toHaveLength(2);
    expect(rows()[1]?.ariaCurrent).toBe('true');
    expect(video().currentTime).toBe(3.126);
    expect(rows()[0]?.textContent).toContain('0:03.126');
    await click('Save as new clip');
    expect(onSave).toHaveBeenLastCalledWith([{ id: 7, created_at_ms: 0, gain_bps: 10_000, start_ms: 1000, end_ms: 8000 }]);
    await click('Undo');
    expect(rows()).toHaveLength(1);
    await click('Redo');
    await click('Move cut up');
    await click('Save as new clip');
    expect(onSave).toHaveBeenLastCalledWith([
      { id: 7, created_at_ms: 0, gain_bps: 10_000, start_ms: 3126, end_ms: 8000 }, { id: 7, created_at_ms: 0, gain_bps: 10_000, start_ms: 1000, end_ms: 3126 },
    ]);
  });

  it('groups keystrokes, restores an emptied editor, and discards redo on a new edit', async () => {
    const { click, edit, button, rows, onCancel } = await render([clip(7)]);
    expect(button('Undo').disabled).toBe(true);
    await edit('out', '');
    await edit('out', '8');
    await edit('out', '8.25');
    await click('Cancel');
    expect(onCancel).not.toHaveBeenCalled();
    await click('Keep editing');
    await click('Remove');
    expect(rows()).toHaveLength(0);
    await click('Undo');
    expect(rows()[0]?.textContent).toContain('0:08.250');
    await click('Undo');
    expect(button('Undo').disabled).toBe(true);
    await click('Cancel');
    expect(onCancel).toHaveBeenCalledOnce();
    await click('Redo');
    await click('Full clip');
    expect(button('Redo').disabled).toBe(true);
    await click('Cancel');
    expect(onCancel).toHaveBeenCalledTimes(2);
  });

  it('keeps only the latest fifty snapshots and limits splits to 64 cuts', async () => {
    // Every edit re-renders the editor, so start near the cap: 52 edits overflow the history by two.
    const { button, click, rows, video, picker, choose } = await render(
      Array.from({ length: 12 }, (_, i) => clip(i + 1)));
    for (let cuts = 12; cuts < 64; cuts++) await click('Duplicate');
    expect(picker('Action history').options).toHaveLength(51);
    expect(picker('Action history').options[0]?.textContent).toContain('2 · ');
    expect(picker('Library clip').disabled).toBe(true);
    expect(button('Add clip').disabled).toBe(true);
    video().currentTime = 3;
    video().dispatchEvent(new Event('seeked'));
    await tick();
    expect(button('Set in here').disabled).toBe(false);
    expect(button('Split here').disabled).toBe(true);
    await choose('Action history', 0);
    expect(button('Undo').disabled).toBe(true);
    expect(rows()).toHaveLength(14);
  });

  it('jumps to labelled edits in either direction and replaces only the redo branch', async () => {
    const { button, click, rows, edit, picker, choose, save, onSave } = await render();
    const history = picker('Action history');
    expect(history.disabled).toBe(true);
    await edit('out', '7');
    await edit('out', '7.25');
    await click('Duplicate');
    await click('Move cut down');
    await click('Remove');
    expect([...history.options].map((o) => o.textContent)).toEqual([
      '0 · Initial sequence', '1 · Cut 1 · Set out at 0:07.250',
      '2 · Duplicated cut 1', '3 · Moved cut 2 to 3', '4 · Removed cut 3',
    ]);
    expect(history.selectedIndex).toBe(4);
    await choose('Action history', 1);
    expect(rows()).toHaveLength(2);
    expect(rows()[0]?.ariaCurrent).toBe('true');
    expect(button('Redo').disabled).toBe(false);
    save().click();
    expect(onSave).toHaveBeenLastCalledWith([
      { id: 2, created_at_ms: 0, gain_bps: 10_000, start_ms: 0, end_ms: 7250 }, { id: 1, created_at_ms: 0, gain_bps: 10_000, start_ms: 0, end_ms: 10000 },
    ]);
    await choose('Action history', 3);
    expect(rows()).toHaveLength(3);
    expect(rows()[2]?.ariaCurrent).toBe('true');
    await click('Undo');
    expect(history.selectedIndex).toBe(2);
    await edit('in', '1.5');
    expect(history.options).toHaveLength(4);
    expect(history.selectedOptions[0]?.textContent).toContain('Set in at 0:01.500');
    expect(button('Redo').disabled).toBe(true);
    await choose('Action history', 0);
    expect(button('Undo').disabled).toBe(true);
    expect(rows()[0]?.textContent).toContain('0:10.000');
  });

  it('appends a live library clip to a reopened project and protects its new sources on update', async () => {
    writeProjects(null, { name: 'Finals', cuts: [{ id: 1, createdAtMs: 0, start_ms: 10, end_ms: 50 }] });
    const { click, choose, picker, rows, onProtect, video, state } = await render([], [
      clip(1), { ...clip(2), createdAtMs: 42 }, { ...clip(3), isScreenshot: true },
      { ...clip(4), trashedAtMs: 3 }, clip(5, 0), clip(-1), { ...clip(6), createdAtMs: NaN },
    ]);
    await click('Open project');
    expect(picker('Action history').selectedOptions[0]?.textContent).toContain('Opened Finals');
    expect(picker('Library clip').options).toHaveLength(3);
    await choose('Library clip', 2);
    state.library = [{ ...clip(2), createdAtMs: 42, displayName: 'Renamed' }, clip(1)];
    await tick();
    await click('Add clip');
    expect(rows()).toHaveLength(2);
    expect(rows()[0]?.textContent).toContain('0:00.010');
    expect(rows()[1]?.ariaCurrent).toBe('true');
    expect(video().getAttribute('src')).toContain('2.mp4');
    expect(picker('Action history').selectedOptions[0]?.textContent).toContain('Added Renamed');
    expect(onProtect).not.toHaveBeenCalled();
    await click('Undo');
    expect(rows()).toHaveLength(1);
    await click('Redo');
    await click('Update project');
    expect(onProtect).toHaveBeenCalledWith([
      expect.objectContaining({ id: 1 }), expect.objectContaining({ id: 2, createdAtMs: 42 }),
    ]);
    expect(readProjects()[0]?.cuts).toEqual([
      { id: 1, createdAtMs: 0, start_ms: 10, end_ms: 50 },
      { id: 2, createdAtMs: 42, start_ms: 0, end_ms: 10000 },
    ]);
  });

  it('never silently changes the selected or appended source when an id is reused', async () => {
    const { click, choose, button, rows, state, problem, save } = await render([clip(1)], [clip(1), clip(2)]);
    await choose('Library clip', 2);
    state.library = [clip(1), { ...clip(2), createdAtMs: 44 }];
    await tick();
    expect(button('Add clip').disabled).toBe(true);
    await click('Add clip');
    expect(rows()).toHaveLength(1);
    await choose('Library clip', 2);
    await click('Add clip');
    expect(rows()).toHaveLength(2);
    state.library = [clip(1), clip(2)];
    await tick();
    expect(problem()).toContain('Source removed');
    expect(save().disabled).toBe(true);
    await click('Undo');
    expect(save().disabled).toBe(false);
  });

  it('checks remaining time before adding a full clip, including exactly thirty minutes', async () => {
    const long = clip(1, 1_790_000);
    const { edit, click, choose, button, rows, save, onSave } = await render([long], [long, clip(2, 10001)]);
    await choose('Library clip', 2);
    expect(button('Add clip').disabled).toBe(true);
    expect(document.body.textContent).toContain('to fit 30 minutes');
    await edit('out', '1789.999');
    await click('Add clip');
    expect(rows()).toHaveLength(2);
    save().click();
    expect(onSave).toHaveBeenCalledWith([
      { id: 1, created_at_ms: 0, gain_bps: 10_000, start_ms: 0, end_ms: 1789999 }, { id: 2, created_at_ms: 0, gain_bps: 10_000, start_ms: 0, end_ms: 10001 },
    ]);
  });

  it('can add a new source after removing the last cut and jump back to the original', async () => {
    const { click, choose, rows, picker } = await render([clip(1)], [clip(1), clip(2)]);
    await click('Remove');
    await choose('Library clip', 2);
    await click('Add clip');
    expect(rows()[0]?.textContent).toContain('Game 2');
    expect(picker('Action history').selectedOptions[0]?.textContent).toContain('Added Game 2');
    await choose('Action history', 0);
    expect(rows()[0]?.textContent).toContain('Game 1');
    await choose('Action history', 2);
    expect(rows()[0]?.textContent).toContain('Game 2');
  });

  it('saves distinct split ranges, protects each source once, and reopens without a selection', async () => {
    const first = await render([{ ...clip(9), createdAtMs: 456 }]);
    first.video().currentTime = 4;
    first.video().dispatchEvent(new Event('seeked'));
    await tick();
    await first.click('Split here');
    await first.click('Projects');
    await first.nameProject('  Finals  ');
    await first.click('Save project');
    expect(first.onProtect).toHaveBeenCalledWith([expect.objectContaining({ id: 9, createdAtMs: 456 })]);
    await first.click('Cancel');
    expect(first.onCancel).toHaveBeenCalledOnce();
    expect(readProjects()).toEqual([{ name: 'Finals', cuts: [
      { id: 9, createdAtMs: 456, start_ms: 0, end_ms: 4000 },
      { id: 9, createdAtMs: 456, start_ms: 4000, end_ms: 10000 },
    ] }]);
    await unmount(app!);
    const { click, edit, button, rows, onSave, onProtect } =
      await render([], [{ ...clip(9), createdAtMs: 456, displayName: 'Renamed' }]);
    await click('Open project');
    expect(rows()).toHaveLength(2);
    expect(rows()[1]?.textContent).toContain('Renamed');
    expect(button('Undo').disabled).toBe(true);
    expect(document.body.textContent).toContain('unprotected');
    expect(onProtect).not.toHaveBeenCalled();
    await edit('in', '1');
    await click('Save as new clip');
    expect(onSave).not.toHaveBeenCalled();
    await click('Keep editing');
    await click('Update project');
    expect(readProjects()[0]?.cuts[0]?.start_ms).toBe(1000);
    await click('Save as new clip');
    expect(onSave).toHaveBeenCalledWith([{ id: 9, created_at_ms: 456, gain_bps: 10_000, start_ms: 1000, end_ms: 10000 }]);
  });

  it('previews, undoes and reopens cut and project levels without losing muted splits', async () => {
    const first = await render([clip(7)]);
    const sliders = () => document.querySelectorAll<HTMLInputElement>('input[type=range]');
    const drag = async (control: number, ...values: number[]) => {
      const input = sliders()[control]!;
      for (const value of values) {
        input.valueAsNumber = value;
        input.dispatchEvent(new Event('input', { bubbles: true }));
        await tick();
      }
      input.dispatchEvent(new Event('change', { bubbles: true }));
      await tick();
    };
    expect(first.video().volume).toBe(1);
    await drag(0, 80, 65, 55);
    expect(first.video().volume).toBe(0.55);
    await first.click('Undo');
    expect(first.video().volume).toBe(1);
    expect(first.button('Undo').disabled).toBe(true);
    await first.click('Redo');
    await drag(1, 65);
    expect(first.video().volume).toBe(0.3575);
    first.video().currentTime = 4;
    first.video().dispatchEvent(new Event('seeked'));
    await tick();
    await first.click('Split here');
    expect(first.video().volume).toBe(0.3575);
    await first.click('Mute cut');
    expect(first.video().volume).toBe(0);
    expect(first.rows()[1]?.textContent).toContain('Muted');
    await first.click('Projects');
    await first.nameProject('Audio');
    await first.click('Save project');
    expect(readProjects()).toEqual([{ name: 'Audio', masterVolume: 65, cuts: [
      { id: 7, createdAtMs: 0, start_ms: 0, end_ms: 4000, volume: 55 },
      { id: 7, createdAtMs: 0, start_ms: 4000, end_ms: 10000, volume: 0 },
    ] }]);
    await unmount(app!);
    const reopened = await render([], [clip(7)]);
    await reopened.click('Open project');
    expect(reopened.video().volume).toBe(0.3575);
    expect([...sliders()].map((s) => s.valueAsNumber)).toEqual([55, 65]);
    await reopened.click('Save as new clip');
    expect(reopened.onSave).toHaveBeenLastCalledWith([
      { id: 7, created_at_ms: 0, gain_bps: 3575, start_ms: 0, end_ms: 4000 },
      { id: 7, created_at_ms: 0, gain_bps: 0, start_ms: 4000, end_ms: 10000 },
    ]);
    await reopened.click('Mute project');
    expect(reopened.video().volume).toBe(0);
    await reopened.click('Cancel');
    expect(reopened.onCancel).not.toHaveBeenCalled();
    await reopened.click('Keep editing');
    await reopened.click('Undo');
    expect(reopened.video().volume).toBe(0.3575);
    await reopened.click('Redo');
    await reopened.click('Update project');
    expect(readProjects()[0]?.masterVolume).toBe(0);
    await reopened.click('Save as new clip');
    expect(reopened.onSave).toHaveBeenLastCalledWith([
      { id: 7, created_at_ms: 0, gain_bps: 0, start_ms: 0, end_ms: 10000 },
    ]);
    await reopened.click('Reset project volume to 100%');
    expect(reopened.video().volume).toBe(0.55);
  });

  it('renders only by choice and saves the canvas and framing of each individual cut', async () => {
    const first = await render([clip(7)]);
    expect(first.picker('Output').value).toBe('copy');
    await first.choose('Output', 2);
    expect(first.picker('Output').value).toBe('portrait');
    await first.choose('Cut framing', 1);
    expect(first.video().classList.contains('fill')).toBe(true);
    first.video().currentTime = 4;
    first.video().dispatchEvent(new Event('timeupdate'));
    await tick();
    await first.click('Split here');
    await first.choose('Cut framing', 0);
    expect(first.video().classList.contains('fill')).toBe(false);
    await first.click('Undo');
    expect(first.picker('Cut framing').value).toBe('fill');
    await first.click('Redo');
    await first.click('Projects');
    await first.nameProject('Crops');
    await first.click('Save project');
    expect(readProjects()).toEqual([{ name: 'Crops', aspect: 'portrait', cuts: [
      { id: 7, createdAtMs: 0, start_ms: 0, end_ms: 4000, fill: true },
      { id: 7, createdAtMs: 0, start_ms: 4000, end_ms: 10000 },
    ] }]);
    await unmount(app!);
    const reopened = await render([], [clip(7)]);
    await reopened.click('Open project');
    expect(reopened.picker('Output').value).toBe('portrait');
    expect(reopened.picker('Cut framing').value).toBe('fill');
    await reopened.click('Render MP4');
    expect(reopened.onSave).toHaveBeenLastCalledWith([
      { id: 7, created_at_ms: 0, gain_bps: 10000, start_ms: 0, end_ms: 4000 },
      { id: 7, created_at_ms: 0, gain_bps: 10000, start_ms: 4000, end_ms: 10000 },
    ], { aspect: 'portrait', fill: [true, false] });
  });

  it('never substitutes an unrelated clip when a project id is reused or trashed', async () => {
    writeProjects(null, { name: 'Old', cuts: [{ id: 3, createdAtMs: 5, start_ms: 10, end_ms: 50 }] });
    const { state, click, button, problem, video, onProtect } = await render([], [clip(3)]);
    await click('Open project');
    expect(problem()).toContain('Source removed');
    expect(video()).toBeNull();
    expect(button('Update project').disabled).toBe(true);
    expect(button('Save as new clip').disabled).toBe(true);
    state.library = [{ ...clip(3), createdAtMs: 5, trashedAtMs: 10 }];
    await tick();
    expect(video()).toBeNull();
    state.library = [{ ...clip(3), createdAtMs: 5 }];
    await tick();
    expect(video().currentTime).toBe(0.01);
    expect(onProtect).not.toHaveBeenCalled();
  });

  it('requires explicit discard and delete and never removes favourites with a project', async () => {
    const { click, nameProject, edit, onCancel, onProtect, button, state } = await render([clip(1)]);
    await click('Projects');
    await nameProject('Match');
    await click('Save project');
    await nameProject('match');
    expect(button('Save project').disabled).toBe(true);
    await edit('in', '1.5');
    await click('Cancel');
    expect(onCancel).not.toHaveBeenCalled();
    await click('Keep editing');
    await click('Open project');
    await click('Discard changes');
    expect(button('Undo').disabled).toBe(true);
    await click('Delete project');
    expect(readProjects()).toHaveLength(1);
    await click('Confirm deletion');
    expect(readProjects()).toHaveLength(0);
    expect(onProtect).toHaveBeenCalledOnce();
    expect(state.clips[0]?.favourite).toBe(true);
  });

  it('preserves edits when protection fails or storage is full and lets the user retry', async () => {
    const { click, nameProject, edit, onProtect, onCancel, problem } = await render([clip(2)]);
    await click('Projects');
    await nameProject('Match');
    await edit('in', '1.5');
    onProtect.mockRejectedValueOnce(new Error('Source unavailable'));
    await click('Save project');
    expect(problem()).toContain('Source unavailable');
    expect(readProjects()).toHaveLength(0);
    const full = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new Error('Storage full');
    });
    await click('Save project');
    expect(problem()).toContain('Storage full');
    await click('Cancel');
    expect(onCancel).not.toHaveBeenCalled();
    await click('Keep editing');
    full.mockRestore();
    await click('Save project');
    await click('Cancel');
    expect(onCancel).toHaveBeenCalledOnce();
    expect(readProjects()[0]?.cuts[0]?.start_ms).toBe(1500);
  });

  it('guards external navigation, forgets cancelled destinations and ignores busy requests', async () => {
    const { state, click, requestLeave } = await render();
    const first = vi.fn();
    const second = vi.fn();
    requestLeave(first);
    expect(first).toHaveBeenCalledOnce();
    first.mockClear();
    await click('Duplicate');
    requestLeave(first);
    await tick();
    await click('Keep editing');
    requestLeave(second);
    requestLeave(first);
    await tick();
    await click('Discard changes');
    expect(second).toHaveBeenCalledOnce();
    expect(first).not.toHaveBeenCalled();
    await click('Undo');
    state.busy = true;
    await tick();
    requestLeave(first);
    expect(first).not.toHaveBeenCalled();
  });

  it('blocks invalid sources and freezes edits while the command is in flight', async () => {
    const { state, save, onSave, onCancel, click } = await render([{ ...clip(1), isScreenshot: true }]);
    expect(save().disabled).toBe(true);
    expect(document.querySelector('video')).toBeNull();
    state.clips = [clip(1)];
    state.busy = true;
    await tick();
    expect([...document.querySelectorAll('button, input, select')].every((el) => el.matches(':disabled'))).toBe(true);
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
