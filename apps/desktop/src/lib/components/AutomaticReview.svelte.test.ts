// @vitest-environment jsdom
import { mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ClipSource } from '../ipc';
import type { SessionView } from '../sessions';
import type { RecordingStatus } from '../types';
import { emptyProfile, readProfile, saveProfile, type VisualHit } from '../visual';
import AutomaticReview from './AutomaticReview.svelte';

const game = 'Game';
const template = { region: { x: 0, y: 0, width: 800, height: 900 }, width: 4, height: 4,
  pixels: Array.from({ length: 16 }, (_, i) => i * 17) };
const profile = { ...emptyProfile(), cues: [{ kind: 'goal', template }], autoFrom: 50, saveReel: true };
const hit = { template_index: 0, offset_ms: 505, confidence: 96 };
const session: SessionView = { id: 8, startedAtMs: 100, durationMs: 2000, title: game, game, mode: 'session',
  hasLength: true, hasFile: true, sizeBytes: 123, running: false, favourite: false, scratchDir: '' };
let app: ReturnType<typeof mount> | undefined;
afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.replaceChildren();
  localStorage.clear();
  vi.restoreAllMocks();
});

function render() {
  saveProfile(game, profile);
  const state = $state({ recording: true, ready: true, status: {} as RecordingStatus, sessions: [session] });
  let resolve!: (hits: VisualHit[]) => void;
  let reject!: (e: Error) => void;
  const promise = new Promise<VisualHit[]>((yes, no) => { resolve = yes; reject = no; });
  const result = { promise, resolve, reject };
  const commands = {
    scanVisual: vi.fn(() => result.promise), cancelVisual: vi.fn(async () => {}),
    editMarkers: vi.fn(async () => 1), extractHighlights: vi.fn(async () => ({})),
  };
  const onNotice = vi.fn();
  const onChanged = vi.fn();
  app = mount(AutomaticReview, { target: document.body, props: {
    source: commands as unknown as ClipSource, onChanged, onNotice,
    get ready() { return state.ready; },
    get recording() { return state.recording; },
    get status() { return state.status; },
    get sessions() { return state.sessions; },
  } });
  return { state, result, ...commands, onNotice, onChanged };
}

describe('automatic review of new recordings', () => {
  it('only starts when idle, writes the selected event and makes one requested reel', async () => {
    const { state, result, scanVisual, editMarkers, extractHighlights, onChanged } = render();
    await tick();
    expect(scanVisual).not.toHaveBeenCalled();
    state.ready = false;
    state.recording = false;
    await tick();
    expect(scanVisual).not.toHaveBeenCalled();
    state.ready = true;
    await tick();
    expect(scanVisual).toHaveBeenCalledWith(8, 100, expect.any(Number), [template], 88, 2000, expect.any(Function));
    result.resolve([hit]);
    await vi.waitFor(() => expect(onChanged).toHaveBeenCalledWith(8, true));
    expect(editMarkers).toHaveBeenCalledWith(8, 100, [{kind: 'goal', offset_ms: 505, confidence: 96}], []);
    expect(extractHighlights).toHaveBeenCalledWith(8, 100, null, ['goal'], 10, 5);
    expect(readProfile(game).autoFrom).toBe(101);
    state.sessions = [{...session}];
    await tick();
    expect(scanVisual).toHaveBeenCalledTimes(1);
    expect(document.querySelector('progress')).toBeNull();
  });

  for (const reason of ['recording', 'cues removed', 'session replaced', 'cancel']) {
    it('discards late results after ' + reason, async () => {
      const { state, result, scanVisual, cancelVisual, editMarkers, extractHighlights } = render();
      state.recording = false;
      await tick();
      expect(scanVisual).toHaveBeenCalledOnce();
      if (reason === 'recording') state.recording = true;
      if (reason === 'cues removed') saveProfile(game, emptyProfile());
      if (reason === 'session replaced') state.sessions = [{ ...session, startedAtMs: 1 }];
      if (reason === 'cancel') document.querySelector('button')!.click();
      await tick();
      if (reason !== 'session replaced') expect(cancelVisual).toHaveBeenCalledOnce();
      result.resolve([hit]);
      await vi.waitFor(() => expect(document.querySelector('progress')).toBeNull());
      expect(editMarkers).not.toHaveBeenCalled();
      expect(extractHighlights).not.toHaveBeenCalled();
      expect(readProfile(game).autoFrom).toBe(reason === 'cues removed' ? null : 50);
    });
  }

  for (const code of ['recording_active', 'scan_busy']) {
    it('waits for a fresh idle status after ' + code + ' before retrying ahead of later sessions', async () => {
      const { state, scanVisual, result, onNotice } = render();
      scanVisual.mockRejectedValueOnce({ code, message: 'temporarily unavailable' });
      state.recording = false;
      await tick();
      await tick();
      state.sessions = [{ ...session, id: 9, startedAtMs: 200 }, session];
      await tick();
      expect(scanVisual).toHaveBeenCalledTimes(1);
      expect(readProfile(game).autoFrom).toBe(50);
      expect(onNotice).not.toHaveBeenCalled();
      state.status = { ...state.status };
      state.recording = true;
      await tick();
      expect(scanVisual).toHaveBeenCalledTimes(1);
      state.status = { ...state.status };
      state.recording = false;
      result.resolve([hit]);
      await vi.waitFor(() => expect(readProfile(game).autoFrom).toBe(201));
      expect(scanVisual.mock.calls.map((args: unknown[]) => args[0])).toEqual([8, 8, 9]);
    });
  }

  it('does not save a reel if the source is replaced while markers are being written', async () => {
    const { state, result, editMarkers, extractHighlights, onChanged } = render();
    editMarkers.mockImplementation(async () => {
      state.sessions = [{ ...session, startedAtMs: 1 }];
      return 1;
    });
    state.recording = false;
    result.resolve([hit]);
    await vi.waitFor(() => expect(onChanged).toHaveBeenCalledWith(8, false));
    expect(extractHighlights).not.toHaveBeenCalled();
    expect(readProfile(game).autoFrom).toBe(50);
  });

  it('refreshes written markers even if persisting progress fails', async () => {
    const { state, result, extractHighlights, onChanged, onNotice } = render();
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('Storage unavailable'); });
    state.recording = false;
    result.resolve([hit]);
    await vi.waitFor(() => expect(onChanged).toHaveBeenCalledWith(8, false));
    expect(extractHighlights).not.toHaveBeenCalled();
    expect(onNotice).toHaveBeenCalledWith(expect.stringContaining('Storage unavailable'));
    expect(readProfile(game).autoFrom).toBe(50);
  });

  it('resumes an interrupted session first when the next recording finishes', async () => {
    const { state, result, scanVisual, cancelVisual, editMarkers } = render();
    state.recording = false;
    await tick();
    state.recording = true;
    await tick();
    expect(cancelVisual).toHaveBeenCalledOnce();
    result.resolve([hit]);
    await vi.waitFor(() => expect(document.querySelector('progress')).toBeNull());
    expect(editMarkers).not.toHaveBeenCalled();
    state.sessions = [{ ...session, id: 9, startedAtMs: 200 }, session];
    state.recording = false;
    await vi.waitFor(() => expect(readProfile(game).autoFrom).toBe(201));
    expect(scanVisual.mock.calls.map((args: unknown[]) => args[0])).toEqual([8, 8, 9]);
    expect(editMarkers).toHaveBeenCalledTimes(2);
  });

  it('can scan several finished games in order and does not export empty or duplicate reels', async () => {
    const { state, result, scanVisual, editMarkers, extractHighlights } = render();
    state.sessions = [{...session, id: 9, startedAtMs: 200}, session];
    state.recording = false;
    editMarkers.mockResolvedValue(0);
    result.resolve([hit]);
    await vi.waitFor(() => expect(readProfile(game).autoFrom).toBe(201));
    expect(scanVisual.mock.calls.map((args: unknown[]) => args[0])).toEqual([8, 9]);
    expect(extractHighlights).not.toHaveBeenCalled();
  });

  it('does not silently retry a failed scan in a loop', async () => {
    const { state, result, scanVisual, onNotice } = render();
    state.recording = false;
    await tick();
    result.reject(new Error('decode failed'));
    await vi.waitFor(() => expect(onNotice).toHaveBeenCalledWith(expect.stringContaining('decode failed')));
    expect(scanVisual).toHaveBeenCalledTimes(1);
    expect(readProfile(game).autoFrom).toBe(50);
  });
});
