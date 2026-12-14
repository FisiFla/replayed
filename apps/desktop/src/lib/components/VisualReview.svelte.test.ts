// @vitest-environment jsdom
import { mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ClipSource } from '../ipc';
import type { SessionView } from '../sessions';
import { emptyProfile, readProfile, saveProfile } from '../visual';
import VisualReview from './VisualReview.svelte';

const session: SessionView = { id: 8, startedAtMs: 100, durationMs: 2000, title: 'Game', game: 'Game',
  mode: 'session', hasLength: true, hasFile: true, sizeBytes: 123, running: false, favourite: false, scratchDir: '' };
const template = { region: { x: 0, y: 0, width: 800, height: 900 }, width: 4, height: 4,
  pixels: Array.from({ length: 16 }, (_, i) => i * 17) };

let app: ReturnType<typeof mount> | undefined;
afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.replaceChildren();
  localStorage.clear();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function openReview() {
  vi.useFakeTimers();
  const create = vi.fn(() => 'blob:visual-preview');
  const revoke = vi.fn();
  vi.stubGlobal('URL', class extends URL {
    static createObjectURL = create;
    static revokeObjectURL = revoke;
  });
  const state = $state({ session, cursorMs: 0, playing: false });
  const commands = {
    sessionFrame: vi.fn(async () => new ArrayBuffer(16)),
    sampleVisual: vi.fn(async () => template),
    scanVisual: vi.fn(async () => []),
  };
  app = mount(VisualReview, { target: document.body, props: {
    source: commands as unknown as ClipSource, busy: false, onSeek: vi.fn(), onChanged: vi.fn(),
    get session() { return state.session; },
    get cursorMs() { return state.cursorMs; },
    get playing() { return state.playing; },
  } });
  await tick();
  const panel = document.querySelector('details')!;
  panel.open = true;
  panel.dispatchEvent(new Event('toggle'));
  await tick();
  const button = (text: string) => [...panel.querySelectorAll('button')].find((b) => b.textContent.trim() === text)!;
  return { state, button, create, revoke, ...commands };
}

describe('visual review on the selected recording', () => {
  it('coalesces slow preview requests and keeps unrelated refreshes from discarding the frame', async () => {
    const { state, create, revoke, sessionFrame, sampleVisual, scanVisual, button } = await openReview();
    let finish!: (value: ArrayBuffer) => void;
    sessionFrame.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    await vi.advanceTimersByTimeAsync(200);
    expect(sessionFrame).toHaveBeenCalledWith(8, 100, 0);
    for (const ms of [200, 400, 600]) {
      state.cursorMs = ms;
      await tick();
      await vi.advanceTimersByTimeAsync(200);
    }
    expect(sessionFrame).toHaveBeenCalledTimes(1);
    finish(new ArrayBuffer(16));
    await vi.advanceTimersByTimeAsync(0);
    expect(sessionFrame).toHaveBeenCalledTimes(2);
    expect(sessionFrame).toHaveBeenLastCalledWith(8, 100, 600);
    expect(create).toHaveBeenCalledOnce();
    expect(button('Save cue').disabled).toBe(true);
    document.querySelector('img')!.dispatchEvent(new Event('load'));
    await tick();
    state.session = { ...session, favourite: true };
    await tick();
    await vi.advanceTimersByTimeAsync(200);
    expect(sessionFrame).toHaveBeenCalledTimes(2);
    expect(button('Save cue').disabled).toBe(false);
    button('Save cue').click();
    await vi.advanceTimersByTimeAsync(0);
    expect(sampleVisual).toHaveBeenCalledWith(8, 100, 600, expect.any(Object));
    button('Scan session').click();
    await vi.advanceTimersByTimeAsync(0);
    expect(scanVisual).toHaveBeenCalledWith(8, 100, expect.any(Number), [template], 88, 2000, expect.any(Function));
    state.playing = true;
    await tick();
    expect(revoke).toHaveBeenCalledWith('blob:visual-preview');
    expect(document.querySelector('img')).toBeNull();
  });

  it('keeps the previous opt-ins visible when device storage rejects a change', async () => {
    const profile = { ...emptyProfile(), cues: [{ kind: 'goal', template }], autoFrom: 50, saveReel: true };
    saveProfile(session.game, profile);
    await openReview();
    const options = document.querySelectorAll<HTMLInputElement>('input[type=checkbox]');
    expect(options).toHaveLength(2);
    const fail = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('Storage unavailable'); });
    for (const option of options) {
      option.click();
      await tick();
      expect(option.checked).toBe(true);
    }
    expect(readProfile(session.game)).toEqual(profile);
    expect(document.querySelector('[role=alert]')?.textContent).toContain('Previous settings still apply');
    fail.mockRestore();
    options[0]!.click();
    await tick();
    expect(options[0]!.checked).toBe(false);
    expect(readProfile(session.game)).toMatchObject({ autoFrom: null, saveReel: false });
  });
});
