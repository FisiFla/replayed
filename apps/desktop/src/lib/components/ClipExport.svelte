<script lang="ts">
  import { EXPORT_PRESETS, type ClipView } from '../clips';
  import { formatDuration } from '../time';
  import type { ClipAudioLayout, ExportAudioMix, ExportVideoEdits } from '../types';
  import ClipVideoEditor from './ClipVideoEditor.svelte';
  import Icon from './Icon.svelte';

  interface Props {
    clip: ClipView;
    clips: ClipView[];
    busy: boolean;
    onAudioLayout: (id: number) => Promise<ClipAudioLayout>;
    onExport: (preset: string, audio?: ExportAudioMix, video?: ExportVideoEdits) => void;
  }
  let { clip, clips, busy, onAudioLayout, onExport }: Props = $props();

  let preset = $state('original');
  let expanded = $state(false);
  const defaults: ExportVideoEdits = {
    zoom: 100, pan_x: 50, pan_y: 50, speed: 100, look: 'natural', fade_ms: 0, overlay: null,
  };
  let edits = $state<ExportVideoEdits>({ ...defaults });
  const canPan = $derived(preset === 'vertical' || edits.zoom > 100);
  const edited = $derived(edits.zoom !== 100 || edits.speed !== 100 || edits.look !== 'natural'
    || edits.overlay !== null || edits.fade_ms > 0
    || (canPan && (edits.pan_x !== 50 || edits.pan_y !== 50)));
  const candidates = $derived(clips.filter(
    (row) => row.id !== clip.id && !row.isScreenshot && row.trashedAtMs === null,
  ));
  const inset = $derived(candidates.find((row) =>
    row.id === edits.overlay?.clip_id && row.createdAtMs === edits.overlay?.created_at_ms));
  const missingInset = $derived(!!edits.overlay && !inset);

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
      layout = await onAudioLayout(clip.id);
    } catch {
      layout = 'failed';
    }
  }

  // An unavailable custom mix must never silently export the default microphone track.
  const adjusting = $derived(preset !== 'gif' && audio === 'levels' && layout !== 'none');
  const blocked = $derived(clip.trashedAtMs !== null || missingInset || (adjusting && layout !== 'single' && !hasMic && !hasApp));

  function save() {
    if (busy || blocked) return;
    let levels: ExportAudioMix | undefined;
    if (preset !== 'gif') {
      if (layout === 'none' || audio === 'silent') levels = { game: 0, mic: 0 };
      else if (adjusting) levels = {
        game, mic: layout === 'single' ? game : hasMic ? mic : 0,
        ...(hasApp ? { application } : {}),
      };
    }
    if (edited) {
      // Retain the framing draft across format changes without panning an uncropped frame.
      const video = $state.snapshot(edits);
      if (!canPan) video.pan_x = video.pan_y = 50;
      onExport(preset, levels, video);
    } else if (levels) onExport(preset, levels);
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
  <div class="edit-bar">
    <button type="button" class="edit" aria-expanded={expanded} disabled={busy}
      onclick={() => (expanded = !expanded)}>
      <Icon name={expanded ? 'chevron-down' : 'chevron-right'} size={15} />
      Edit video
    </button>
    {#if edited}
      <span class="num">Edited · {formatDuration(clip.durationMs * 100 / edits.speed)}</span>
      <button type="button" class="ghost" disabled={busy} onclick={() => (edits = { ...defaults })}>
        Reset video
      </button>
    {:else if !expanded}
      <span class="muted">Crop, speed, colour, fades and picture in picture</span>
    {/if}
  </div>
  {#if expanded}
    <ClipVideoEditor {clip} {candidates} {inset} {preset} {busy} {canPan} bind:edits />
  {/if}
  {#if clip.trashedAtMs !== null}
    <p role="alert">Restore this clip from Recently deleted before exporting.</p>
  {:else if missingInset}
    <p role="alert">The inset clip is unavailable. Choose another video or reset the edits.</p>
  {/if}
  <footer>
    <p class="muted">
      {#if edited}Video edits re-encode the picture.
      {:else if preset === 'original'}Original resolution copies the video without re-encoding. {/if}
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
  .settings, footer, .retry-row, .edit-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-3);
  }
  .edit-bar {
    gap: var(--s-2);
  }
  .edit {
    display: inline-flex;
    align-items: center;
    gap: var(--s-1);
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
