// @vitest-environment jsdom
/**
 * The session's cut, and the rule that decides whether it can be made.
 *
 * The rule itself is `validateRange`, shared with the clip page; what is tested here is
 * that the session view asks it the same question, so a selection the command would refuse
 * is not offered from either place.
 */

import { mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';

import SessionDetail from './SessionDetail.svelte';
import { toSessionView } from '../sessions';
import type { SessionView } from '../sessions';
import type { MatchDto, SessionDto, SessionEvent } from '../types';

const session: SessionDto = {
  id: 1, game: 'Valorant', mode: 'session', started_at_ms: 1_700_000_000_000,
  ended_at_ms: 1_700_000_600_000, final_path: '/s/1.mp4', size_bytes: 9_000_000,
  favourite: false, scratch_dir: '/s/scratch', duration_ms: 600_000,
};

describe('the session detail', () => {
  let app: ReturnType<typeof mount> | undefined;
  afterEach(() => {
    if (app) void unmount(app);
    app = undefined;
    document.body.innerHTML = '';
  });

  async function mountDetail(
    view: SessionView,
    overrides: {
      onDelete?: () => void;
      busy?: boolean;
      events?: SessionEvent[];
      matches?: MatchDto[];
      onExtractHighlights?: (matchIndex: number | null, kinds: string[], beforeSecs: number, afterSecs: number) => void;
    } = {},
  ): Promise<HTMLElement> {
    const target = document.createElement('div');
    document.body.appendChild(target);
    app = mount(SessionDetail, {
      target,
      props: {
        session: view,
        events: overrides.events ?? [],
        matches: overrides.matches ?? [],
        busy: overrides.busy ?? false,
        onExtract: () => {},
        onExtractMatch: () => {},
        onExtractHighlights: overrides.onExtractHighlights ?? (() => {}),
        onFavourite: () => {},
        onDelete: overrides.onDelete ?? (() => {}),
      },
    });
    // The selection is seeded in an effect, so the component has to be given a tick
    // before the button knows what it is offering.
    await tick();
    return target;
  }

  /** The button that cuts the selected range out of the session. */
  function extractButton(target: HTMLElement): HTMLButtonElement | null {
    return (
      [...target.querySelectorAll<HTMLButtonElement>('button')].find((b) =>
        b.textContent?.includes('Extract clip'),
      ) ?? null
    );
  }

  it('offers the cut when the session is long enough to cut', async () => {
    const target = await mountDetail(toSessionView(session));
    expect(extractButton(target)?.disabled).toBe(false);
  });

  it('refuses a selection the command would refuse, as the clip page does', async () => {
    // The clip page asks `validateRange` before it offers the cut; the session page used
    // to ask only whether the selection was empty, and would send a one-millisecond cut.
    const target = await mountDetail(toSessionView({ ...session, duration_ms: 40 }));
    expect(extractButton(target)?.disabled).toBe(true);
    expect(target.textContent).toContain('shortest selection');
  });

  /** The button whose text is exactly `label`. */
  function button(target: HTMLElement, label: string): HTMLButtonElement | null {
    return (
      [...target.querySelectorAll<HTMLButtonElement>('button')].find(
        (b) => (b.textContent ?? '').replace(/\s+/g, ' ').trim() === label,
      ) ?? null
    );
  }

  it('does not delete the whole session on the first click', async () => {
    // One unconfirmed click used to remove the row, the scratch segments and the concatenated
    // file, next to a Favourite button that is harmless to hit by mistake.
    const onDelete = vi.fn();
    const target = await mountDetail(toSessionView(session), { onDelete });

    button(target, 'Delete session')!.click();
    await tick();

    expect(onDelete).not.toHaveBeenCalled();
    expect(button(target, 'Confirm delete'), 'the click armed the button').not.toBeNull();
  });

  it('deletes once, on the confirmation', async () => {
    const onDelete = vi.fn();
    const target = await mountDetail(toSessionView(session), { onDelete });

    button(target, 'Delete session')!.click();
    await tick();
    button(target, 'Confirm delete')!.click();
    await tick();

    expect(onDelete).toHaveBeenCalledTimes(1);
    // It is disarmed again: the next delete asks again.
    expect(button(target, 'Delete session')).not.toBeNull();
    expect(button(target, 'Confirm delete')).toBeNull();
  });

  it('lets the user back out of a delete', async () => {
    const onDelete = vi.fn();
    const target = await mountDetail(toSessionView(session), { onDelete });

    button(target, 'Delete session')!.click();
    await tick();
    button(target, 'Cancel')!.click();
    await tick();

    expect(onDelete).not.toHaveBeenCalled();
    expect(button(target, 'Delete session')).not.toBeNull();
  });

  it('holds the delete button while a command is in flight', async () => {
    const target = await mountDetail(toSessionView(session), { busy: true });
    expect(button(target, 'Delete session')?.disabled).toBe(true);
  });

  const events: SessionEvent[] = [
    { id: 1, kind: 'kill', offset_ms: 10_000, payload: null, clip_id: 8 },
    { id: 2, kind: 'dragon', offset_ms: 13_000, payload: null, clip_id: 8 },
    { id: 3, kind: 'game_end', offset_ms: 20_000, payload: null, clip_id: null },
    { id: 4, kind: 'kill', offset_ms: 40_000, payload: null, clip_id: null },
  ];
  const match: MatchDto = {
    index: 0, start_ms: 6_000, end_ms: 20_000, complete: true, start_inferred: false,
    game_mode: 'CLASSIC', map: 'Rift', result: 'Win', events: events.slice(0, 3),
    scoreboard: [{ name: 'Me', team: 'Blue', champion: 'Ahri', is_local: true,
      kills: 8, deaths: 2, assists: 3, cs: 120, ward_score: 7 }],
  };

  it('distinguishes captured markers, distinct linked clips and the local scoreboard', async () => {
    const target = await mountDetail(toSessionView(session), { events, matches: [match] });
    const summary = target.querySelector('[data-region=session-summary]')!;
    expect(summary.textContent).toMatch(/Markers\s*4/);
    expect(summary.textContent).toMatch(/Linked clips\s*1/);
    expect(summary.textContent).toMatch(/kill\s*2/);
    const review = target.querySelector('[data-region=match-summary]')!;
    expect(review.textContent).toContain('Match 1 · Classic · Win');
    expect(review.textContent).toMatch(/dragon\s*1/);
    expect(review.querySelector('[data-region=local-score]')?.textContent).toContain('8/2/3');
  });

  it('does not present marker counts as a missing scoreboard', async () => {
    const target = await mountDetail(toSessionView(session), { events, matches: [{ ...match, scoreboard: [] }] });
    expect(target.querySelector('[data-region=local-score]')).toBeNull();
    expect(target.querySelector('[data-region=match-summary]')?.textContent).toMatch(/kill\s*1/);
  });

  it('previews combined cuts, submits the chosen scope and never sends an invalid range', async () => {
    const onExtractHighlights = vi.fn();
    const target = await mountDetail(toSessionView(session), { events, matches: [match], onExtractHighlights });
    const create = button(target, 'Create highlight reel')!;
    const preview = target.querySelector('[data-region=highlight-preview]')!;
    expect(preview.textContent).toContain('3 markers');
    expect(preview.textContent).toContain('2 cuts');
    create.click();
    expect(onExtractHighlights).toHaveBeenCalledWith(null, ['kill', 'dragon'], 10, 5);
    const scope = target.querySelector<HTMLSelectElement>('[data-region=highlight-builder] select')!;
    scope.value = '0';
    scope.dispatchEvent(new Event('change', { bubbles: true }));
    await tick();
    expect(preview.textContent).toContain('1 cut');
    target.querySelector<HTMLInputElement>('input[value="dragon"]')!.click();
    const before = target.querySelector<HTMLInputElement>('[data-region=highlight-builder] input[type=number]')!;
    before.value = '61';
    before.dispatchEvent(new Event('input', { bubbles: true }));
    await tick();
    expect(create.disabled).toBe(true);
    before.value = '2';
    before.dispatchEvent(new Event('input', { bubbles: true }));
    await tick();
    create.click();
    expect(onExtractHighlights).toHaveBeenLastCalledWith(0, ['kill'], 2, 5);
    target.querySelector<HTMLInputElement>('input[value="kill"]')!.click();
    await tick();
    expect(create.disabled).toBe(true);
    button(target, 'Restore defaults')!.click();
    await tick();
    expect(create.disabled).toBe(false);
    expect(target.querySelector<HTMLInputElement>('input[value="game_end"]')!.checked).toBe(false);
    button(target, 'Clear selection')!.click();
    await tick();
    expect(create.disabled).toBe(true);
  });

  it.each([
    { ended_at_ms: null }, { final_path: null }, { duration_ms: 0 },
  ])('offers no reel without usable media (%o)', async (over) => {
    const target = await mountDetail(toSessionView({ ...session, ...over }), { events });
    expect(target.querySelector('[data-region=highlight-builder]')).toBeNull();
    expect(target.querySelector('[data-region=session-summary]')).not.toBeNull();
  });

  it('disables the reel while the shell is busy', async () => {
    const target = await mountDetail(toSessionView(session), { events, busy: true });
    expect(button(target, 'Create highlight reel')?.disabled).toBe(true);
  });
});
