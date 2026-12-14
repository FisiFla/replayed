// @vitest-environment jsdom
import { mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import ScreenRecorder from './ScreenRecorder.svelte';

const primary = { capture_monitor: 0, capture_window: '', output_device: '' };
let app: ReturnType<typeof mount>;

afterEach(async () => {
  await unmount(app);
  document.body.replaceChildren();
});

function render(settings: typeof primary | null = primary, disabled = false) {
  const onStart = vi.fn();
  app = mount(ScreenRecorder, { target: document.body, props: { settings, disabled, onStart } });
  const button = (text: string) => [...document.querySelectorAll('button')]
    .find((element) => element.textContent?.trim() === text)!;
  const toggle = button('Record screen');
  const open = async () => {
    toggle.click();
    await tick();
    return document.querySelector<HTMLInputElement>('input[type=checkbox]')!;
  };
  return { onStart, button, toggle, open };
}

describe('one-off screen recording', () => {
  it('requires an explicit start and forgets desktop sound after every recording', async () => {
    const { button, open, onStart } = render();
    const sound = await open();
    expect(sound.checked).toBe(false);
    expect(document.body.textContent).toContain('Primary monitor');
    expect(document.body.textContent).toContain('default Windows output');
    expect(document.body.textContent).toContain('calls and notifications');
    expect(onStart).not.toHaveBeenCalled();
    button('Record video only').click();
    await tick();
    expect(onStart.mock.calls).toEqual([[false]]);
    (await open()).click();
    await tick();
    expect(onStart).toHaveBeenCalledOnce();
    button('Record with sound').click();
    await tick();
    expect(onStart.mock.calls).toEqual([[false], [true]]);
    expect((await open()).checked).toBe(false);
  });

  it('shows a matching window and selected output, and clears consent on Escape or Cancel', async () => {
    const { button, open, onStart, toggle } = render({
      capture_monitor: 2, capture_window: ' Design ', output_device: 'test-id',
    });
    (await open()).click();
    expect(document.querySelector('h3')?.textContent?.trim()).toBe('Window matching “Design”');
    expect(document.body.textContent).toContain('output selected in Settings');
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    await tick();
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    expect(document.activeElement).toBe(toggle);
    const sound = await open();
    expect(sound.checked).toBe(false);
    sound.click();
    button('Cancel').click();
    await tick();
    expect((await open()).checked).toBe(false);
    expect(onStart).not.toHaveBeenCalled();
  });

  it('dismisses the panel on focus leaving and shows the configured monitor', async () => {
    const { open, toggle, onStart } = render({ ...primary, capture_monitor: 2 });
    (await open()).click();
    expect(document.querySelector('h3')?.textContent?.trim()).toBe('Monitor 2');
    document.body.appendChild(document.createElement('button')).focus();
    await tick();
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    expect((await open()).checked).toBe(false);
    expect(onStart).not.toHaveBeenCalled();
  });

  it.each([
    { settings: null, busy: false },
    { settings: primary, busy: true },
  ])('stays closed while busy or missing the recording target', async ({ settings, busy }) => {
    const { toggle, open } = render(settings, busy);
    expect(toggle.disabled).toBe(true);
    await open();
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
  });
});
