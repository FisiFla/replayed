// @vitest-environment jsdom
import axe from 'axe-core';
import { mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MINUTE } from '../analytics';
import SessionAnalytics from './SessionAnalytics.svelte';

describe('session analytics', () => {
  let app: ReturnType<typeof mount> | undefined;
  afterEach(async () => {
    if (app) await unmount(app);
    app = undefined;
    document.body.replaceChildren();
    vi.unstubAllGlobals();
  });

  async function render(game: string | null, offsets: number[]) {
    const target = document.createElement('main');
    document.body.appendChild(target);
    const onSeek = vi.fn();
    const events = offsets.map((offset_ms, id) => ({ id, offset_ms, kind: 'bookmark', payload: null, clip_id: null }));
    app = mount(SessionAnalytics, { target, props: { game, onSeek, events, durationMs: MINUTE * 14, matches: [] } });
    await tick();
    target.querySelector('summary')?.click();
    const button = (text: string) => [...target.querySelectorAll('button')].find((b) => b.textContent.includes(text))!;
    return { target, button, onSeek };
  }

  it('navigates the busiest minute with lead-in and keeps keyboard focus across pages', async () => {
    const { target, button, onSeek } = await render('Rainbow Six Siege', [5_000, 11 * MINUTE + 10_000, 11 * MINUTE + 8_000]);
    expect(target.querySelector('input[type=file]')).toBeNull();
    button('11:00 · 2 markers').click();
    await tick();
    expect(onSeek).toHaveBeenLastCalledWith(11 * MINUTE + 5_000);
    const selected = target.querySelector<HTMLButtonElement>('[tabindex="0"]')!;
    selected.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    await tick();
    expect(onSeek).toHaveBeenLastCalledWith(12 * MINUTE);
    expect(document.activeElement?.getAttribute('aria-label')).toContain('12:00–13:00');
    expect(target.textContent).toContain('No markers');
  });

  it('leaves a session with no activity or supported import uncluttered', async () => {
    const { target } = await render('Fortnite', []);
    expect(target.querySelector('details')).toBeNull();
  });

  it('displays the chosen player’s own APM without sending data or seeking to an unrelated clock', async () => {
    const network = vi.fn();
    vi.stubGlobal('fetch', network);
    const { target, button, onSeek } = await render('Dota 2', [100, 300]);
    const input = target.querySelector<HTMLInputElement>('input[type=file]')!;
    async function importData(data: unknown) {
      const file = { size: 200, text: async () => JSON.stringify(data) };
      Object.defineProperty(input, 'files', { configurable: true, value: [file] });
      input.dispatchEvent(new Event('change', { bubbles: true }));
      await vi.waitFor(() => expect(input.disabled).toBe(false));
      await tick();
    }
    await importData({ players: [{ actions_per_min: null }] });
    expect(target.querySelector('[role=alert]')?.textContent).toContain('actions_per_min');
    await importData({ match_id: 54321, players: [
      { actions_per_min: 191, personaname: '<img src="network">', times: [0, 75], gold_t: [90, 1_000] },
      { actions_per_min: 84, kills: 4, deaths: 2, assists: 3 },
    ] });
    expect(target.querySelector('[role=alert]')).toBeNull();
    expect(target.querySelector('img')).toBeNull();
    expect(target.textContent).toContain('191 APM');
    const slider = target.querySelector<HTMLInputElement>('input[type=range]')!;
    slider.value = '1';
    slider.dispatchEvent(new Event('input', { bubbles: true }));
    await tick();
    expect(target.textContent).toContain('Game time 1:15');
    expect(target.textContent).toContain('1000 gold');
    const report = await axe.run(target, { rules: { 'color-contrast': { enabled: false } } });
    expect(report.violations.map((v) => v.id)).toEqual([]);
    const select = target.querySelector('select')!;
    select.selectedIndex = 1;
    select.dispatchEvent(new Event('change', { bubbles: true }));
    await tick();
    expect(target.textContent).toContain('84 APM');
    expect(target.textContent).toContain('4/2/3 K/D/A');
    expect(target.querySelector('input[type=range]')).toBeNull();
    button('Clear stats').click();
    await tick();
    expect(target.textContent).not.toContain('54321');
    expect(onSeek).not.toHaveBeenCalled();
    expect(network).not.toHaveBeenCalled();
  });
});
