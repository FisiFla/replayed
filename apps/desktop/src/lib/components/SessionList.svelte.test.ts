// @vitest-environment jsdom
import { mount, tick, unmount } from 'svelte';
import { expect, it, vi } from 'vitest';
import SessionList from './SessionList.svelte';
import { toSessionView } from '../sessions';

it('requires the current session ID and its start time for the recording label', async () => {
  const row = toSessionView({
    id: 8, game: 'Test', mode: 'session', started_at_ms: 100, ended_at_ms: null,
    final_path: null, size_bytes: 0, favourite: false, scratch_dir: '/s/1', duration_ms: 0,
  });
  const state = $state<{ active: [number, number] | null }>({ active: null });
  const target = document.createElement('div');
  const app = mount(SessionList, { target, props: {
    sessions: [row], get activeSession() { return state.active; }, selectedId: null,
    onSelect: vi.fn(), onDelete: vi.fn(), onFavourite: vi.fn(),
  } });
  try {
    expect(target.textContent).toContain('not finalized');
    state.active = [8, 200];
    await tick();
    expect(target.querySelector('.live')).toBeNull();
    state.active = [8, 100];
    await tick();
    expect(target.querySelector('.live')?.textContent).toContain('recording');
    state.active = null;
    await tick();
    expect(target.querySelector('.live')).toBeNull();
  } finally {
    await unmount(app);
  }
});

it('never transfers a delete confirmation to a reused session ID', async () => {
  const row = toSessionView({
    id: 8, game: 'Test', mode: 'session', started_at_ms: 100, ended_at_ms: 1100,
    final_path: '/s/1.mp4', size_bytes: 100, favourite: false, scratch_dir: '/s/1', duration_ms: 1000,
  });
  const props = $state({ sessions: [row] });
  const target = document.createElement('div');
  const onDelete = vi.fn();
  const onFavourite = vi.fn();
  const app = mount(SessionList, {
    target,
    props: { get sessions() { return props.sessions; }, selectedId: null, onSelect: vi.fn(), onDelete, onFavourite },
  });
  try {
    const click = async (label: string) => {
      target.querySelector<HTMLButtonElement>(`[aria-label="${label}"]`)!.click();
      await tick();
    };
    await click('Delete this session');
    expect(target.textContent).toContain('Confirm');
    props.sessions = [{ ...row, startedAtMs: 2000 }];
    await tick();
    expect(target.textContent).not.toContain('Confirm');
    expect(onDelete).not.toHaveBeenCalled();
    await click('Favourite session');
    expect(onFavourite).toHaveBeenCalledWith(8, 2000, true);
    await click('Delete this session');
    target.querySelector<HTMLButtonElement>('button.danger')!.click();
    expect(onDelete).toHaveBeenCalledWith(8, 2000);
  } finally {
    await unmount(app);
  }
});
