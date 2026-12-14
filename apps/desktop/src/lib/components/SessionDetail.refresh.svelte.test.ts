// @vitest-environment jsdom
/**
 * What a library refresh does to a session that is open.
 *
 * `App.svelte` rebuilds every `SessionView` on each refresh, so the detail page is handed a
 * new object whenever the clip hotkey, a favourite toggle or an extraction refreshes the
 * library. That must not undo the user's trim handles. This file is `.svelte.test.ts` so that
 * it can hold the props in `$state` and replace the session the way the window does.
 */

import { mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';

import SessionDetail from './SessionDetail.svelte';
import { toSessionView } from '../sessions';
import type { SessionView } from '../sessions';
import type { ClipSource } from '../ipc';
import type { MatchDto, SessionDto, SessionEvent } from '../types';

const dto: SessionDto = {
  id: 1, game: 'Valorant', mode: 'session', started_at_ms: 1_700_000_000_000,
  ended_at_ms: 1_700_000_600_000, final_path: '/s/1.mp4', size_bytes: 9_000_000,
  favourite: false, scratch_dir: '/s/scratch', duration_ms: 600_000,
};

describe('the session detail across library refreshes', () => {
  let app: ReturnType<typeof mount> | undefined;
  afterEach(() => {
    if (app) void unmount(app);
    app = undefined;
    document.body.innerHTML = '';
  });

  function mountDetail(props: { session: SessionView; events?: SessionEvent[]; matches?: MatchDto[] }, source?: ClipSource) {
    const target = document.createElement('div');
    document.body.appendChild(target);
    app = mount(SessionDetail, {
      target,
      props: {
        ...(source && { source }),
        get session() {
          return props.session;
        },
        get events() {
          return props.events ?? [];
        },
        get matches() {
          return props.matches ?? [];
        },
        busy: false,
        onExtract: () => {},
        onExtractMatch: () => {},
        onExtractHighlights: () => {},
        onFavourite: () => {},
        onDelete: () => {},
      },
    });
    return target;
  }

  function handle(target: HTMLElement, label: 'Trim start' | 'Trim end'): HTMLElement {
    return target.querySelector<HTMLElement>(`[aria-label="${label}"]`)!;
  }

  it('uses the live video time for cuts, survives a refresh and pauses when closed', async () => {
    const props = $state({ session: toSessionView(dto) });
    const sessionVideo = vi.fn(async () => '/s/1.mp4');
    const target = mountDetail(props, { sessionVideo, assetUrl: () => 'blob:recording' } as unknown as ClipSource);
    const button = (text: string) => [...target.querySelectorAll('button')].find((b) => b.textContent.trim() === text)!;
    button('Watch session').click();
    await vi.waitFor(() => expect(target.querySelector('video')).not.toBeNull());
    const player = target.querySelector('video')!;
    const pause = vi.fn();
    let seeking = false;
    Object.defineProperties(player, {
      readyState: { value: 4 }, paused: { value: false }, pause: { value: pause },
      seeking: { get: () => seeking },
    });
    player.currentTime = 1.21;
    player.dispatchEvent(new Event('timeupdate'));
    await tick();
    player.currentTime = 1.43;
    button('Set start here').click();
    await tick();
    expect(handle(target, 'Trim start').getAttribute('aria-valuenow')).toBe('1430');
    props.session = toSessionView({ ...dto, favourite: true });
    player.currentTime = 3.2;
    player.dispatchEvent(new Event('timeupdate'));
    await tick();
    expect(sessionVideo).toHaveBeenCalledExactlyOnceWith(dto.id, dto.started_at_ms);
    expect(target.querySelector('video')).toBe(player);
    expect(pause).not.toHaveBeenCalled();
    seeking = true;
    button('Set end here').click();
    await tick();
    expect(handle(target, 'Trim end').getAttribute('aria-valuenow')).toBe('600000');
    seeking = false;
    player.currentTime = 3.415;
    button('Set end here').click();
    await tick();
    expect(handle(target, 'Trim end').getAttribute('aria-valuenow')).toBe('3415');
    button('Close player').click();
    await tick();
    expect(pause).toHaveBeenCalledOnce();
  });

  it('keeps the reel draft on refresh but never expands a vanished match to the whole session', async () => {
    const events = [
      { id: 1, kind: 'kill', offset_ms: 10_000, payload: null, clip_id: null },
      { id: 2, kind: 'assist', offset_ms: 15_000, payload: null, clip_id: null },
    ];
    const match: MatchDto = {
      index: 0, start_ms: 0, end_ms: 20_000, complete: true, start_inferred: false,
      game_mode: null, map: null, result: null, scoreboard: [], events,
    };
    const props = $state({ session: toSessionView(dto), events, matches: [match] });
    const target = mountDetail(props);
    await tick();
    const builder = target.querySelector('[data-region=highlight-builder]')!;
    const scope = builder.querySelector('select')!;
    scope.value = '0';
    scope.dispatchEvent(new Event('change', { bubbles: true }));
    await tick();
    const assist = () => builder.querySelector<HTMLInputElement>('input[value=assist]')!;
    assist().click();
    await tick();
    props.session = toSessionView({ ...dto, favourite: true });
    props.matches = [{ ...match }];
    await tick();
    expect(assist().checked).toBe(false);
    props.matches = [];
    await tick();
    expect(builder.querySelector('button.primary')).toBeNull();
    scope.value = 'all';
    scope.dispatchEvent(new Event('change', { bubbles: true }));
    await tick();
    expect(assist().checked).toBe(true);
  });

  it('keeps the trim range when the refresh brings back a session of the same length', async () => {
    const props = $state({ session: toSessionView(dto) });
    const target = mountDetail(props);
    await tick();
    expect(handle(target, 'Trim start').getAttribute('aria-valuenow')).toBe('0');

    // The user moves the start handle in from the left.
    handle(target, 'Trim start').dispatchEvent(
      new KeyboardEvent('keydown', { key: 'PageDown', bubbles: true }),
    );
    await tick();
    const moved = handle(target, 'Trim start').getAttribute('aria-valuenow');
    expect(moved, 'the handle moved').not.toBe('0');

    // A refresh: a different object, the same length — and a changed favourite, as a toggle does.
    props.session = toSessionView({ ...dto, favourite: true });
    await tick();
    await tick();

    expect(handle(target, 'Trim start').getAttribute('aria-valuenow')).toBe(moved);
  });

  it('still resets the range when the session’s length really changes', async () => {
    const props = $state({ session: toSessionView({ ...dto, duration_ms: 600_000 }) });
    const target = mountDetail(props);
    await tick();
    handle(target, 'Trim start').dispatchEvent(
      new KeyboardEvent('keydown', { key: 'PageDown', bubbles: true }),
    );
    await tick();
    expect(handle(target, 'Trim start').getAttribute('aria-valuenow')).not.toBe('0');

    // A recording that finished: the length went from one value to another.
    props.session = toSessionView({ ...dto, duration_ms: 300_000 });
    await tick();
    await tick();

    expect(handle(target, 'Trim start').getAttribute('aria-valuenow')).toBe('0');
    expect(handle(target, 'Trim end').getAttribute('aria-valuenow')).toBe('300000');
  });
});
