<script lang="ts">
  import { EXPORT_PRESETS } from '../clips';
  import type { ClipAudioLayout, ExportAudioMix } from '../types';

  interface Props {
    clipId: number;
    busy: boolean;
    onAudioLayout: (id: number) => Promise<ClipAudioLayout>;
    onExport: (preset: string, audio?: ExportAudioMix) => void;
  }
  let { clipId, busy, onAudioLayout, onExport }: Props = $props();

  let preset = $state('original');
  let audio = $state('default');
  let layout = $state<ClipAudioLayout | 'loading' | 'failed' | null>(null);
  let game = $state(100);
  let mic = $state(100);
  let application = $state(100);
  const hasMic = $derived(layout === 'separate' || layout === 'game_mic_app');
  const hasApp = $derived(layout === 'game_app' || layout === 'game_mic_app');

  async function checkTracks() {
    layout = 'loading';
    try {
      layout = await onAudioLayout(clipId);
    } catch {
      layout = 'failed';
    }
  }

  // An unavailable custom mix must never silently export the default microphone track.
  const adjusting = $derived(preset !== 'gif' && audio === 'levels' && layout !== 'none');
  const blocked = $derived(adjusting && layout !== 'single' && !hasMic && !hasApp);

  function save() {
    if (busy || blocked) return;
    if (preset === 'gif') onExport(preset);
    else if (layout === 'none' || audio === 'silent') onExport(preset, { game: 0, mic: 0 });
    else if (adjusting) onExport(preset, {
      game, mic: layout === 'single' ? game : hasMic ? mic : 0,
      ...(hasApp ? { application } : {}),
    });
    else onExport(preset);
  }
</script>

{#snippet level(label: string, value: number, change: (next: number) => void)}
  <div class="level">
    <label>
      {label}
      <input
        type="range"
        min="0"
        max="100"
        step="1"
        {value}
        aria-valuetext={`${value}%`}
        oninput={(event) => change(event.currentTarget.valueAsNumber)}
        disabled={busy}
      />
    </label>
    <span class="num">{value}%</span>
    <button
      type="button"
      aria-label={value ? `Mute ${label.toLowerCase()}` : `Reset ${label.toLowerCase()} to 100%`}
      onclick={() => change(value ? 0 : 100)}
      disabled={busy}
    >
      {value ? 'Mute' : 'Reset'}
    </button>
  </div>
{/snippet}

<section class="panel" data-region="clip-export">
  <h2>Export</h2>
  <div class="settings">
    <label>
      Format
      <select aria-label="Export format" bind:value={preset} disabled={busy}>
        {#each EXPORT_PRESETS as option (option.value)}
          <option value={option.value}>{option.label}</option>
        {/each}
      </select>
    </label>
    {#if preset !== 'gif' && layout !== 'none'}
      <label>
        Audio
        <select
          aria-label="Export audio"
          bind:value={audio}
          disabled={busy}
          onchange={(e) => {
            if (e.currentTarget.value === 'levels' && layout === null) void checkTracks();
          }}
        >
          <option value="default">Default audio</option>
          <option value="levels" disabled={layout === 'unknown'}>Adjust levels</option>
          <option value="silent">Remove all audio</option>
        </select>
      </label>
    {/if}
  </div>
  {#if preset === 'gif'}
    <p class="muted">GIFs have no audio.</p>
  {:else if layout === 'none'}
    <p class="muted">This clip has no audio.</p>
  {:else if adjusting}
    {#if layout === 'single' || hasMic || hasApp}
      <div class="mixer">
        {#if layout === 'single'}
          {@render level('Clip volume', game, (n) => (game = n))}
          <p class="muted">This clip has one audio track. Its sources share one volume.</p>
        {:else}
          {@render level('Game audio', game, (n) => (game = n))}
          {#if hasMic}{@render level('Microphone', mic, (n) => (mic = n))}{/if}
          {#if hasApp}{@render level('Application', application, (n) => (application = n))}{/if}
        {/if}
        <p>These levels affect only the exported file. A level of 0% removes that track.</p>
      </div>
    {:else if layout === 'failed'}
      <div class="retry-row">
        <p role="alert">Couldn’t read the audio tracks. Retry or choose another audio option.</p>
        <button type="button" class="retry" disabled={busy} onclick={checkTracks}>Retry</button>
      </div>
    {:else if layout === 'unknown'}
      <p role="alert">The tracks have no clear labels. Choose Default audio or Remove all audio.</p>
    {:else}
      <p class="muted" role="status">Checking audio tracks…</p>
    {/if}
  {/if}
  <footer>
    <p class="muted">
      {#if preset === 'original'}Original resolution copies the video without re-encoding. {/if}
      Saves the full clip beside the original, outside the library.
    </p>
    <button type="button" class="primary" onclick={save} disabled={busy || blocked}>
      {preset === 'gif' ? 'Export GIF' : 'Export MP4'}
    </button>
  </footer>
</section>

<style>
  .panel {
    font: var(--t-small);
    gap: var(--s-3);
  }
  .settings, footer, .retry-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-3);
  }
  .settings label {
    display: grid;
    gap: var(--s-1);
    flex: 1 1 210px;
    min-width: 0;
  }
  select {
    padding: 6px var(--s-2);
    min-width: 0;
  }
  .mixer {
    display: grid;
    gap: var(--s-2);
  }
  .level, .level label {
    display: grid;
    align-items: center;
    grid-template-columns: minmax(0, 1fr) 5ch 68px;
    gap: var(--s-3);
  }
  .level label {
    grid-template-columns: 90px minmax(0, 1fr);
  }
  input[type='range'] {
    width: 100%;
    accent-color: var(--accent-strong);
    cursor: pointer;
    margin: 0;
  }
  .level span {
    text-align: right;
  }
  [role='alert'] {
    color: var(--warn);
  }
  footer p {
    flex: 1 1 300px;
  }
</style>
