// @vitest-environment jsdom
import { mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ClipSource, OverlayPlacement } from '../ipc';
import OverlayControls from './OverlayControls.svelte';

let app: ReturnType<typeof mount> | undefined;
afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.replaceChildren();
  vi.useRealTimers();
});

async function render() {
  vi.useFakeTimers();
  const state = $state({ running: false });
  let active: OverlayPlacement | null = null;
  const source = {
    overlayOptions: vi.fn(async () => ({ displays: ['Main', 'Second'], active })),
    setOverlay: vi.fn(async (value: OverlayPlacement | null) => { active = value; }),
  };
  app = mount(OverlayControls, {
    target: document.body,
    props: { source: source as unknown as ClipSource, get running() { return state.running; } },
  });
  const toggle = document.querySelector('button')!;
  const action = () => document.querySelector<HTMLButtonElement>('.primary')!;
  const field = (name: string) => [...document.querySelectorAll('label')]
    .find((el) => el.textContent.trim().startsWith(name))!.querySelector('select')!;
  async function choose(label: string, value: string) {
    const select = field(label);
    select.value = value;
    select.dispatchEvent(new Event('change'));
    await tick();
  }
  async function click(button: HTMLButtonElement) {
    button.click();
    await vi.advanceTimersByTimeAsync(0);
    await tick();
  }
  await click(toggle);
  return { state, source, field, choose, toggle, action, click };
}

describe('recording overlay controls', () => {
  it('requires an explicit choice to enable the dashboard buttons', async () => {
    const { source, choose, click, action } = await render();
    await choose('Show', 'dashboard_landscape');
    const checkbox = document.querySelector<HTMLInputElement>('input[type=checkbox]')!;
    expect(checkbox.checked).toBe(false);
    checkbox.click();
    await tick();
    expect(document.body.textContent).toContain('can take focus');
    await click(action());
    expect(source.setOverlay).toHaveBeenCalledWith(
      { mode: 'dashboard_landscape', display: 0, corner: 'top_right', controls: true },
    );
  });

  for (const mode of ['dashboard_portrait', 'dashboard_landscape']) {
    it('can place ' + mode + ' on a second display while idle and hide it again', async () => {
      const { source, field, choose, toggle, action, click } = await render();
      await choose('Show', mode);
      await choose('Display', '1');
      await choose('Corner', 'bottom_left');
      expect(document.querySelector('section')!.textContent).toContain('Clicks pass through');
      expect(action().disabled).toBe(false);
      await click(action());
      expect(source.setOverlay).toHaveBeenCalledExactlyOnceWith({ mode, display: 1, corner: 'bottom_left' });
      expect(document.activeElement).toBe(toggle);
      await vi.advanceTimersByTimeAsync(2000);
      expect(source.overlayOptions).toHaveBeenCalledOnce();
      await click(toggle);
      expect(field('Show').value).toBe(mode);
      expect(field('Show').disabled).toBe(true);
      await click(action());
      expect(source.setOverlay).toHaveBeenLastCalledWith(null);
    });
  }

  it('only enables webcam placement during a recording and sends size without device details', async () => {
    const { state, source, field, choose, toggle, action, click } = await render();
    await choose('Show', 'camera_status');
    expect(field('Size').value).toBe('standard');
    expect(action().disabled).toBe(true);
    await choose('Size', 'compact');
    state.running = true;
    await tick();
    await click(action());
    expect(source.setOverlay).toHaveBeenCalledExactlyOnceWith({
      mode: 'camera_status', display: 0, corner: 'top_right', camera_size: 'compact',
    });
    await click(toggle);
    expect(field('Size').value).toBe('compact');
    expect(field('Size').disabled).toBe(true);
    await click(action());
    await click(toggle);
    await choose('Show', 'status');
    await click(action());
    expect(source.setOverlay).toHaveBeenLastCalledWith({ mode: 'status', display: 0, corner: 'top_right' });
  });
});
