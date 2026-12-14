<script lang="ts">
  import type { ClipView } from '../clips';
  import { formatDuration } from '../time';
  import type { ExportVideoEdits } from '../types';

  interface Props {
    clip: ClipView;
    candidates: ClipView[];
    inset: ClipView | undefined;
    preset: string;
    busy: boolean;
    canPan: boolean;
    edits: ExportVideoEdits;
  }
  let { clip, candidates, inset, preset, busy, canPan, edits = $bindable() }: Props = $props();

  let player = $state<HTMLVideoElement>();
  let small = $state<HTMLVideoElement>();
  let playing = $state(false);
  let failed = $state(false);
  let insetFailed = $state(false);
  let width = $state(0);
  let height = $state(0);
  let seconds = $state(0);

  const speed = $derived(edits.speed / 100);
  const duration = $derived(clip.durationMs / speed);
  const elapsed = $derived(seconds * 1000 / speed);
  const fade = $derived(Math.min(edits.fade_ms, duration / 2));
  const opacity = $derived(fade ? Math.max(0, Math.min(1, elapsed / fade, (duration - elapsed) / fade)) : 1);
  const sourceAspect = $derived(width && height ? width / height : 16 / 9);
  const aspect = $derived(preset === 'vertical' ? 9 / 16 : sourceAspect);
  const focus = $derived(edits.pan_x + '% ' + edits.pan_y + '%');
  const corner = $derived(edits.overlay?.corner);
  const showInset = $derived(!!inset && seconds * 1000 < inset.durationMs);

  $effect(() => {
    if (player) player.playbackRate = speed;
    if (small) small.playbackRate = speed;
  });

  // Keep the muted inset on the primary media clock. Do not repeatedly seek while
  // both decoders are playing in sync, or the second picture will never settle.
  $effect(() => {
    if (!small || !showInset) return;
    if (!playing || Math.abs(small.currentTime - seconds) > 0.1) small.currentTime = seconds;
  });

  $effect(() => {
    const video = small;
    if (!video) return;
    if (playing && showInset) {
      void video.play().catch(() => {
        if (video === small && playing && showInset) insetFailed = true;
      });
    } else if (!video.paused) video.pause();
  });

  async function toggle() {
    if (!player) return;
    if (!player.paused) {
      player.pause();
      return;
    }
    try {
      await player.play();
    } catch {
      failed = true;
    }
  }

  function chooseInset(id: number) {
    const row = candidates.find((candidate) => candidate.id === id);
    if (id !== 0 && !row) return;
    insetFailed = false;
    edits.overlay = row ? {
      clip_id: row.id,
      created_at_ms: row.createdAtMs,
      corner: edits.overlay?.corner ?? 'bottom_right',
      width: edits.overlay?.width ?? 25,
    } : null;
  }
</script>

<div class="editor" data-region="video-editor">
  <div class="preview">
    <div class="screen">
      <div class="frame" style:opacity style:aspect-ratio={aspect}
        style:width={'min(100%, ' + (260 * aspect) + 'px)'}>
        <video
          aria-label="Muted video preview"
          class="base"
          bind:this={player}
          bind:currentTime={seconds}
          bind:videoWidth={width}
          bind:videoHeight={height}
          src={clip.assetUrl}
          muted playsinline preload="auto"
          style:object-position={focus}
          style:transform-origin={focus}
          style:transform={'scale(' + edits.zoom / 100 + ')'}
          class:mono-look={edits.look === 'mono'}
          class:vivid={edits.look === 'vivid'}
          onplaying={() => (playing = true)}
          onpause={() => (playing = false)}
          onended={() => (playing = false)}
          onerror={() => (failed = true)}
        ></video>
        {#if inset && edits.overlay}
          {#key inset.id + ':' + inset.createdAtMs}
            <video
              aria-label="Muted inset preview"
              class="inset"
              class:left={corner?.endsWith('left')}
              class:top={corner?.startsWith('top')}
              hidden={!showInset}
              style:width={edits.overlay.width + '%'}
              bind:this={small}
              src={inset.assetUrl}
              muted playsinline preload="auto"
              onerror={() => (insetFailed = true)}
            ></video>
          {/key}
        {/if}
      </div>
    </div>
    <div class="playback">
      <button type="button" disabled={failed || busy} onclick={toggle}
        aria-label={playing ? 'Pause preview' : 'Play preview'}>{playing ? 'Pause' : 'Play'}</button>
      <input type="range" min="0" max={clip.durationMs} step="10" value={seconds * 1000}
        aria-label="Preview position" aria-valuetext={formatDuration(elapsed)}
        disabled={failed || busy} oninput={(e) => (seconds = e.currentTarget.valueAsNumber / 1000)} />
      <span class="num">{formatDuration(elapsed)} / {formatDuration(duration)}</span>
    </div>
    {#if failed || (inset && insetFailed)}
      <p role="status">This player couldn’t preview the {failed ? 'clip' : 'inset'}. You can still try exporting.</p>
    {:else}
      <p class="muted">Muted preview · Audio settings apply on export.</p>
    {/if}
  </div>

  <div class="options">
    <div class="pair">
      <label>Speed
        <select aria-label="Playback speed" bind:value={edits.speed} disabled={busy}>
          {#each [50, 75, 100, 125, 150, 175, 200] as rate}
            <option value={rate}>{rate / 100}×</option>
          {/each}
        </select>
      </label>
      <label>Colour
        <select aria-label="Colour" bind:value={edits.look} disabled={busy}>
          <option value="natural">Natural</option>
          <option value="vivid">Vivid</option>
          <option value="mono">Black &amp; white</option>
        </select>
      </label>
    </div>
    <label class="slider">
      Zoom
      <input type="range" min="100" max="300" step="5" bind:value={edits.zoom}
        aria-label="Zoom" aria-valuetext={edits.zoom + '%'} disabled={busy} />
      <span class="num">{edits.zoom}%</span>
    </label>
    {#if canPan && (edits.zoom > 100 || sourceAspect > aspect)}
      <label class="slider">
        Horizontal
        <input type="range" min="0" max="100" bind:value={edits.pan_x}
          aria-label="Horizontal position" aria-valuetext={edits.pan_x + '%'} disabled={busy} />
        <span class="num">{edits.pan_x}%</span>
      </label>
    {/if}
    {#if canPan && (edits.zoom > 100 || sourceAspect < aspect)}
      <label class="slider">
        Vertical
        <input type="range" min="0" max="100" bind:value={edits.pan_y}
          aria-label="Vertical position" aria-valuetext={edits.pan_y + '%'} disabled={busy} />
        <span class="num">{edits.pan_y}%</span>
      </label>
    {/if}
    <label>Fade in and out
      <select aria-label="Fade in and out" bind:value={edits.fade_ms} disabled={busy}>
        <option value={0}>Off</option>
        {#each [250, 500, 1000, 2000] as ms}
          <option value={ms}>{ms / 1000} s each</option>
        {/each}
      </select>
    </label>
    {#if edits.fade_ms > fade}
      <p class="muted">Each fade is limited to half the exported duration.</p>
    {/if}
    <label>Picture in picture
      <select aria-label="Inset clip" value={inset?.id ?? (edits.overlay ? -1 : 0)}
        onchange={(e) => chooseInset(Number(e.currentTarget.value))}
        disabled={busy || (!candidates.length && !edits.overlay)}>
        <option value={0}>{candidates.length ? 'Off' : 'No other videos available'}</option>
        {#if edits.overlay && !inset}<option value={-1} disabled>Unavailable</option>{/if}
        {#each candidates as row (row.id + ':' + row.createdAtMs)}
          <option value={row.id}>{row.displayName} · {row.durationLabel}</option>
        {/each}
      </select>
    </label>
    {#if edits.overlay}
      <div class="pair">
        <label>Corner
          <select aria-label="Inset corner" bind:value={edits.overlay.corner} disabled={busy}>
            <option value="top_left">Top left</option>
            <option value="top_right">Top right</option>
            <option value="bottom_left">Bottom left</option>
            <option value="bottom_right">Bottom right</option>
          </select>
        </label>
        <label>Width
          <select aria-label="Inset width" bind:value={edits.overlay.width} disabled={busy}>
            {#each [10, 15, 20, 25, 30, 35, 40, 45] as width}
              <option value={width}>{width}%</option>
            {/each}
          </select>
        </label>
      </div>
      <p class="muted">Both clips start together. The inset disappears when it ends. Its audio stays muted.</p>
    {/if}
  </div>
</div>

<style>
  .editor, .pair, .options, .preview, .playback, label {
    display: grid;
    gap: var(--s-2);
    min-width: 0;
    align-content: start;
  }
  .editor {
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 268px), 1fr));
    gap: var(--s-4);
  }
  .pair {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
  .screen {
    display: grid;
    place-items: center;
    background: black;
    border-radius: var(--r-sm);
  }
  .frame {
    position: relative;
    overflow: hidden;
  }
  video {
    position: absolute;
    width: 100%;
    height: 100%;
  }
  .base {
    inset: 0;
    object-fit: cover;
  }
  .mono-look { filter: grayscale(1); }
  .vivid { filter: saturate(1.35); }
  .inset {
    height: 45%;
    object-fit: contain;
    object-position: var(--x, right) var(--y, bottom);
    right: 3%;
    bottom: 3%;
  }
  .inset.left { --x: left; left: 3%; right: auto; }
  .inset.top { --y: top; top: 3%; bottom: auto; }
  .playback, .slider {
    grid-template-columns: auto minmax(0, 1fr) auto;
    align-items: center;
  }
  label {
    gap: var(--s-1);
  }
  select {
    min-width: 0;
    width: 100%;
    padding: 6px var(--s-2);
  }
  .slider {
    grid-template-columns: 72px minmax(0, 1fr) 5ch;
    gap: var(--s-2);
  }
  .slider span { text-align: right; }
  input[type='range'] {
    width: 100%;
    accent-color: var(--accent-strong);
    cursor: pointer;
    margin: 0;
  }
  [role='status'] { color: var(--warn); }
</style>
