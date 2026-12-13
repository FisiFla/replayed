<script lang="ts">
  import { tick, untrack } from 'svelte';
  import type { ClipView } from '../clips';
  import { formatPrecise } from '../time';
  import Icon from './Icon.svelte';

  interface Props {
    clips: ClipView[];
    busy: boolean;
    onCancel: () => void;
    onSave: (cuts: { id: number; start_ms: number; end_ms: number }[]) => void;
  }
  let { clips, busy, onCancel, onSave }: Props = $props();

  const maxCuts = 64;
  const maxMs = 30 * 60 * 1000;
  let nextKey = 0;
  // Only mounting seeds the sequence. A poll can update a source or remove it,
  // but must never rebuild the edits or change the order of repeated cuts.
  const rows = $state(untrack(() => clips.map((clip) => ({
    key: nextKey++, id: clip.id, name: clip.displayName,
    start: 0 as number | undefined, end: clip.durationMs / 1000 as number | undefined,
  }))));
  let index = $state(0);
  let list = $state<HTMLOListElement>();
  const sources = $derived(new Map(clips.map((clip) => [clip.id, clip])));
  const cuts = $derived(rows.map((row) => {
    const clip = sources.get(row.id);
    const start_ms = Math.round((row.start ?? NaN) * 1000);
    const end_ms = Math.round((row.end ?? NaN) * 1000);
    let error = '';
    if (!clip) error = 'Source removed from the library. Remove this cut or cancel.';
    else if (clip.isScreenshot || !(clip.durationMs > 0)) error = 'Choose a video with a duration.';
    else if (row.start !== start_ms / 1000 || row.end !== end_ms / 1000) {
      error = 'Enter both times in seconds with up to three decimal places.';
    } else if (start_ms < 0 || end_ms > clip.durationMs) {
      error = `Keep both times between 0 and ${clip.durationMs / 1000} seconds.`;
    } else if (end_ms <= start_ms) error = 'Out must be later than In.';
    return { row, clip, start_ms, end_ms, error };
  }));
  const active = $derived(cuts[index]);
  const total = $derived(cuts.reduce((ms, cut) => ms + cut.end_ms - cut.start_ms, 0));
  const invalid = $derived(active?.error ? index : cuts.findIndex((cut) => cut.error));
  const problem = $derived.by(() => {
    if (!cuts.length) return 'No cuts left. Cancel to choose clips again.';
    if (invalid >= 0) return `Cut ${invalid + 1} · ${cuts[invalid]?.error}`;
    if (cuts.length > maxCuts) return 'Remove cuts until 64 or fewer remain.';
    if (total > maxMs) return 'Shorten the sequence to 30 minutes or less.';
    return '';
  });

  function save() {
    if (busy || problem) return;
    onSave(cuts.map(({ row, start_ms, end_ms }) => ({ id: row.id, start_ms, end_ms })));
  }

  async function select(position: number) {
    index = position;
    await tick();
    list?.children[index]?.scrollIntoView?.({ block: 'nearest' });
  }

  function move(delta: -1 | 1) {
    if (!active) return;
    const destination = index + delta;
    const moving = active.row;
    rows.splice(index, 1);
    rows.splice(destination, 0, moving);
    void select(destination);
  }

  function duplicate() {
    if (!active || rows.length >= maxCuts) return;
    rows.splice(index + 1, 0, { ...active.row, key: nextKey++ });
    void select(index + 1);
  }

  function remove() {
    rows.splice(index, 1);
    void select(Math.max(0, Math.min(index, rows.length - 1)));
  }

  let video = $state<HTMLVideoElement>();
  let previewFailed = $state<number | null>(null);
  const start = $derived((active?.start_ms ?? 0) / 1000);
  const end = $derived((active?.end_ms ?? 0) / 1000);

  // Keep the player's clock untouched on library refresh. The primitive
  // boundaries only change when the user edits them or selects another cut.
  $effect(() => {
    const player = video;
    const from = start;
    const to = end;
    if (!player) return;
    let frame = 0;
    let resetting = false;
    const check = () => {
      if (player.seeking) return;
      // The decoder may round a seek by a fraction of a millisecond.
      if (player.currentTime + 0.0005 < from || player.currentTime >= to) {
        if (!player.paused) player.pause();
        // A non-seekable source can emit seeked at the old position. Never
        // respond by requesting that same failed seek in a tight loop.
        if (resetting) {
          previewFailed = active?.row.key ?? null;
          return;
        }
        resetting = true;
        player.currentTime = from;
      } else {
        resetting = false;
      }
    };
    const follow = () => {
      check();
      if (!player.paused) frame = requestAnimationFrame(follow);
    };
    function stop() {
      cancelAnimationFrame(frame);
    }
    player.currentTime = from;
    player.addEventListener('play', follow);
    player.addEventListener('pause', stop);
    player.addEventListener('timeupdate', check);
    player.addEventListener('seeked', check);
    return () => {
      stop();
      player.removeEventListener('play', follow);
      player.removeEventListener('pause', stop);
      player.removeEventListener('timeupdate', check);
      player.removeEventListener('seeked', check);
      if (!player.paused) player.pause();
    };
  });
</script>

<section class="sequence" data-region="sequence-editor" aria-label="Sequence editor">
  <header>
    <h2>Edit sequence</h2>
    <span class="num muted" aria-live="polite">
      {cuts.length} {cuts.length === 1 ? 'cut' : 'cuts'}
      {#if invalid < 0} · {formatPrecise(total)} requested{/if}
    </span>
    <div class="actions">
      <button type="button" class="ghost" disabled={busy} onclick={onCancel}>Cancel</button>
      <button type="button" class="primary" disabled={busy || !!problem} onclick={save}>
        {busy ? 'Saving…' : 'Save as new clip'}
      </button>
    </div>
  </header>
  {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
  {#if active}
    <div class="editor">
      <div class="preview">
        <h3 title={active.clip?.displayName ?? active.row.name}>
          Cut {index + 1} · {active.clip?.displayName ?? active.row.name}
        </h3>
        {#if active.clip && !active.error}
          {#key active.row.key}
            <!-- svelte-ignore a11y_media_has_caption -- local gameplay has no caption source -->
            <video
              bind:this={video}
              src={active.clip.assetUrl}
              aria-label={`Preview cut ${index + 1}`}
              controls
              preload="metadata"
              onloadedmetadata={(event) => {
                previewFailed = null;
                event.currentTarget.currentTime = start;
              }}
              onerror={() => (previewFailed = active?.row.key ?? null)}
            ></video>
          {/key}
          {#if previewFailed === active.row.key}
            <p class="problem">Preview unavailable. Check that the file is playable.</p>
          {/if}
        {:else}
          <div class="placeholder muted">Preview unavailable</div>
        {/if}
        {#if active.clip && !active.clip.isScreenshot}
          {@const full = active.clip.durationMs / 1000}
          <div class="timing">
            <label>In (seconds)
              <input type="number" min="0" max={full} step="0.001" required
                bind:value={active.row.start} disabled={busy} />
            </label>
            <label>Out (seconds)
              <input type="number" min="0" max={full} step="0.001" required
                bind:value={active.row.end} disabled={busy} />
            </label>
            <button type="button" disabled={busy} onclick={() => {
              if (!active) return;
              active.row.start = 0;
              active.row.end = full;
            }}>Full clip</button>
          </div>
        {/if}
        <p class="muted">
          Lossless cuts can start early at a keyframe. Keep the sequence within 30 minutes,
          including those extra frames. Video and audio tracks must match.
        </p>
      </div>
      <div class="order">
        <h3>Cut order <span class="num muted">{cuts.length} / {maxCuts}</span></h3>
        <div class="actions">
          <button type="button" class="icon up" aria-label="Move cut up" title="Move cut up"
            disabled={busy || index === 0} onclick={() => move(-1)}>
            <Icon name="chevron-down" />
          </button>
          <button type="button" class="icon" aria-label="Move cut down" title="Move cut down"
            disabled={busy || index === rows.length - 1} onclick={() => move(1)}>
            <Icon name="chevron-down" />
          </button>
          <button type="button" disabled={busy || rows.length >= maxCuts || !!active.error}
            onclick={duplicate}>Duplicate</button>
          <button type="button" class="danger" disabled={busy} onclick={remove}>Remove</button>
        </div>
        <ol bind:this={list} aria-label="Sequence cuts">
          {#each cuts as cut, i (cut.row.key)}
            {@const name = cut.clip?.displayName ?? cut.row.name}
            <li>
              <button type="button" class="row num" disabled={busy} title={name}
                aria-current={i === index ? 'true' : undefined} onclick={() => select(i)}>
                <span class="position">{i + 1}</span>
                <span class="name">{name}</span>
                {#if cut.error}
                  <span class="problem">{cut.clip ? 'Check range' : 'Source removed'}</span>
                {:else}
                  <span class="muted">{formatPrecise(cut.start_ms)} – {formatPrecise(cut.end_ms)}</span>
                {/if}
              </button>
            </li>
          {/each}
        </ol>
      </div>
    </div>
  {/if}
</section>

<style>
  .sequence {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: var(--s-4) var(--s-5);
    font: var(--t-small);
  }
  header, .actions, .timing {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-2);
  }
  header {
    gap: var(--s-3);
    margin-bottom: var(--s-4);
  }
  header .actions {
    margin-left: auto;
    font: var(--t-body);
  }
  h2 {
    font: var(--t-display);
    color: var(--text);
  }
  h3 {
    font: var(--t-heading);
    margin-bottom: var(--s-3);
  }
  .editor {
    display: grid;
    gap: var(--s-5);
    grid-template-columns: minmax(0, 1fr) clamp(254px, 32%, 360px);
  }
  .order {
    display: flex;
    flex-direction: column;
    min-width: 0;
    max-height: max(240px, calc(100vh - 170px));
  }
  .order h3, .order .actions {
    flex: none;
  }
  .order h3 span {
    margin-left: var(--s-2);
    font: var(--t-small);
  }
  .order .actions {
    gap: var(--s-1);
  }
  .up :global(svg) {
    transform: rotate(180deg);
  }
  ol {
    list-style: none;
    padding: var(--s-1);
    margin: var(--s-2) 0 0;
    overflow-y: auto;
  }
  .row {
    display: grid;
    grid-template-columns: 2ch minmax(0, 1fr);
    gap: var(--s-1) var(--s-3);
    width: 100%;
    text-align: left;
    background: transparent;
    border-color: transparent;
    padding: var(--s-2);
  }
  .row[aria-current] {
    border-color: var(--accent);
    background: var(--accent-soft);
  }
  .position {
    grid-row: span 2;
    align-self: center;
    text-align: right;
  }
  .name, h3 {
    white-space: nowrap;
    text-overflow: ellipsis;
    overflow: hidden;
  }
  .name { font-weight: 600; }
  .problem { color: var(--warn); }
  p.problem { margin-block: var(--s-2); }
  video, .placeholder {
    display: grid;
    place-items: center;
    width: 100%;
    aspect-ratio: 16 / 9;
    max-height: 52vh;
    border-radius: var(--r-md);
    background: var(--bg);
    object-fit: contain;
  }
  .timing {
    align-items: end;
    margin: var(--s-3) 0;
  }
  label {
    display: grid;
    gap: var(--s-1);
    width: 100px;
    color: var(--text-muted);
  }
  input {
    width: 100%;
    min-width: 0;
    padding: 5px var(--s-2);
    font-variant-numeric: tabular-nums;
  }
  @media (max-width: 820px) {
    .sequence { padding: var(--s-4); }
    .editor { gap: var(--s-3); }
    h2 { font: var(--t-title); }
  }
  @media (max-width: 660px) {
    .editor { grid-template-columns: minmax(0, 1fr); }
  }
</style>
