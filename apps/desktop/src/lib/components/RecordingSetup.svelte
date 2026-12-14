<script lang="ts">
  import { errorMessage, type ClipSource } from '../ipc';
  import { markerLabel } from '../markers';
  import { HOTKEY_FIELDS, hotkeyUpdate, QUALITY_OPTIONS, sameWatchList } from '../settings';
  import type { PortableSetup, SettingsDto, SettingsUpdate } from '../types';

  interface Props {
    source: Pick<ClipSource, 'exportSetup' | 'previewSetup'>;
    settings: Pick<SettingsDto, 'auto_record' | 'watch_on_launch' | 'watch_games' | 'quality' |
      'output_size' | 'fps' | 'clip_hotkey' | 'bookmark_hotkey' | 'toggle_recording_hotkey' | 'screenshot_hotkey'>;
    busy: boolean;
    idle: boolean;
    dirty: boolean;
    onApply: (update: SettingsUpdate) => void | Promise<boolean>;
  }

  let { source, settings, busy, idle, dirty, onApply }: Props = $props();
  let pending = $state(false);
  let preview = $state<PortableSetup | null>(null);
  let message = $state('');
  let video = $state(false);
  let keys = $state(false);
  let games = $state(false);
  const blocked = $derived(busy || pending);
  const automatic = $derived(settings.auto_record || settings.watch_on_launch);
  const updates = $derived.by(() => {
    const result: SettingsUpdate = {};
    if (!preview) return result;
    if (video) {
      if (settings.fps !== preview.fps) result.fps = preview.fps;
      if (settings.output_size !== preview.output_size) result.output_size = preview.output_size;
      if (preview.quality && settings.quality !== preview.quality) result.quality = preview.quality;
    }
    if (keys) Object.assign(result, hotkeyUpdate(settings, preview));
    if (games && !automatic && !sameWatchList(settings.watch_games, preview.watch_games)) {
      result.watch_games = preview.watch_games;
    }
    return result;
  });
  const changed = $derived(Object.keys(updates).length > 0);

  async function choose(action: 'export' | 'preview') {
    if (blocked) return;
    pending = true;
    message = '';
    try {
      if (action === 'export') {
        const name = await source.exportSetup();
        if (name) message = 'Saved ' + name;
      } else {
        preview = await source.previewSetup();
        video = keys = games = false;
      }
    } catch (error) {
      message = errorMessage(error);
    } finally {
      pending = false;
    }
  }

  async function save() {
    if (blocked || !idle || dirty || !changed) return;
    pending = true;
    try {
      if (await onApply(updates) !== false) preview = null;
    } catch (error) {
      message = errorMessage(error);
    } finally {
      pending = false;
    }
  }
</script>

{#if preview}
  <p>Select the saved settings to replace. Devices, recording folders and startup choices stay as they are.</p>
  <div class="options">
    <label>
      <input type="checkbox" bind:checked={video} disabled={blocked} />
      <span><strong>Video</strong>
        <span class="muted">{preview.fps} fps · {preview.output_size || 'Native size'} ·
          {QUALITY_OPTIONS.find((option) => option.value === preview?.quality)?.label ?? 'Keep current bitrate'}</span>
      </span>
    </label>
    <label>
      <input type="checkbox" bind:checked={keys} disabled={blocked} />
      <span><strong>Hotkeys</strong>
        <span class="muted">{HOTKEY_FIELDS.map(({ key, label }) => label + ' ' + (preview?.[key] || 'off')).join(' · ')}</span>
      </span>
    </label>
    <label>
      <input type="checkbox" bind:checked={games} disabled={blocked || automatic} />
      <span><strong>Replace game profiles</strong>
        <span class="muted">Replace the current list of {settings.watch_games.length} with {preview.watch_games.length} {preview.watch_games.length === 1 ? 'profile' : 'profiles'}.</span>
        {#if automatic}
          <span class="muted">Turn off automatic recording and watching on launch before replacing profiles.</span>
        {/if}
      </span>
    </label>
    <ul>
      {#each preview.watch_games as game (game.exe)}
        <li>{game.name} · {game.exe} · {game.capture?.mode.replaceAll('_', ' ') ?? 'default'}
          {#if game.signal === 'live_client_api'} · Live Client API{/if}
          {#each game.capture?.events ?? [] as rule}
            <span class="muted">{markerLabel(rule.kind)} · {rule.pre_seconds}s before, {rule.post_seconds}s after</span>
          {/each}
        </li>
      {/each}
    </ul>
  </div>
  {#if !idle}
    <p class="muted">Stop recording and watching to apply settings.</p>
  {:else if dirty}
    <p class="muted">Save your pending video, hotkey or game profile edits first.</p>
  {:else if (video || keys || (games && !automatic)) && !changed}
    <p class="muted">The selected settings already match.</p>
  {/if}
  <div class="actions">
    <button type="button" class="primary" disabled={blocked || !idle || dirty || !changed} onclick={save}>Apply selected</button>
    <button type="button" class="ghost" disabled={blocked} onclick={() => { preview = null; message = ''; }}>Cancel</button>
  </div>
{:else}
  <p class="muted">Save game profiles, hotkeys and video presets to a local file.
    This includes game names and executable names. Devices, paths and automatic recording stay on this PC.</p>
  {#if settings.quality === 'custom'}
    <p class="muted">Custom bitrate is omitted. Restoring keeps the bitrate on the destination PC.</p>
  {/if}
  {#if dirty}<p class="muted">The backup uses your last saved settings.</p>{/if}
  <div class="actions">
    <button type="button" disabled={blocked} onclick={() => choose('export')}>Back up settings…</button>
    <button type="button" class="ghost" disabled={blocked} onclick={() => choose('preview')}>Review backup…</button>
  </div>
{/if}
{#if message}<p role="status">{message}</p>{/if}

<style>
  p, li { margin: 0; overflow-wrap: anywhere; }
  .actions { display: flex; flex-wrap: wrap; gap: var(--s-2); }
  .options { display: grid; gap: var(--s-3); padding-block: var(--s-2); }
  label { display: flex; align-items: flex-start; gap: var(--s-2); }
  input { margin-top: 3px; }
  ul { margin: 0; padding-left: var(--s-6); max-height: 180px; overflow-y: auto; }
  li + li { margin-top: var(--s-1); }
  span { display: block; min-width: 0; }
  .muted, li { font-size: 13px; line-height: 1.5; }
</style>
