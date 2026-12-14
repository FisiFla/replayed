<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { errorMessage, type ClipSource } from '../ipc';
  import { markerLabel } from '../markers';
  import { formatPrecise } from '../time';
  import type { SessionView } from '../sessions';
  import {
    emptyProfile, nextJobId, readProfile, saveProfile, toAnnotations, validRegion, visualKinds,
    type Annotation, type Profile, type VisualRegion,
  } from '../visual';

  interface Props {
    session: SessionView;
    source: ClipSource;
    busy: boolean;
    cursorMs: number;
    playing?: boolean;
    onSeek: (at: number) => void;
    onChanged: () => void;
  }
  let { session, source, busy, cursorMs, playing = false, onSeek, onChanged }: Props = $props();
  let open = $state(false);
  let profile = $state<Profile>(emptyProfile());
  let region = $state<VisualRegion>({ x: 3500, y: 4300, width: 3000, height: 1400 });
  let kind = $state('kill');
  let error = $state('');
  let message = $state('');
  let preview = $state('');
  let previewError = $state('');
  let loadedAt = $state(-1);
  let working = $state(false);
  let progress = $state(0);
  let scanning = $state<number | null>(null);
  let cancelling = $state(false);
  let candidates = $state<Annotation[]>([]);
  let checked = $state<boolean[]>([]);
  let destroyed = false;
  const count = $derived(checked.filter(Boolean).length);
  const locked = $derived(busy || working || scanning !== null);
  const sessionId = $derived(session.id);
  const startedAtMs = $derived(session.startedAtMs);
  const end = $derived(Math.max(0, session.durationMs - 1));
  const at = $derived(Math.max(0, Math.min(end, Math.round(cursorMs))));
  const canSample = $derived(!playing && loadedAt === at && !previewError && validRegion(region));

  onMount(() => { profile = readProfile(session.game); });
  onDestroy(() => {
    destroyed = true;
    if (scanning !== null) void source.cancelVisual(scanning).catch(() => {});
  });

  // Keep at most one decode in flight. Coalesce seeks made during a slow
  // preview instead of queuing stale FFmpeg work behind the native lock.
  let frameRead: Promise<ArrayBuffer> | undefined;
  $effect(() => {
    if (!open || playing) return;
    const id = sessionId;
    const started = startedAtMs;
    const time = at;
    let stale = false;
    let url = '';
    previewError = '';
    preview = '';
    loadedAt = -1;
    const timer = setTimeout(async () => {
      if (frameRead) await frameRead.catch(() => {});
      if (stale) return;
      try {
        frameRead = source.sessionFrame(id, started, time);
        const bytes = await frameRead;
        if (stale) return;
        url = URL.createObjectURL(new Blob([bytes], { type: 'image/jpeg' }));
        preview = url;
      } catch (e) {
        if (!stale) previewError = errorMessage(e);
      } finally { frameRead = undefined; }
    }, 180);
    return () => {
      stale = true;
      clearTimeout(timer);
      if (url) URL.revokeObjectURL(url);
    };
  });

  let origin: { x: number; y: number; id: number } | null = null;
  function point(e: PointerEvent & { currentTarget: HTMLDivElement }) {
    const rect = e.currentTarget.getBoundingClientRect();
    const fraction = (v: number) => Math.round(Math.max(0, Math.min(1, v)) * 10000);
    return { x: fraction((e.clientX - rect.left) / rect.width), y: fraction((e.clientY - rect.top) / rect.height) };
  }

  function startBox(e: PointerEvent & { currentTarget: HTMLDivElement }) {
    if (locked || e.button !== 0 || !e.isPrimary || loadedAt !== at) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    origin = { ...point(e), id: e.pointerId };
  }

  function dragBox(e: PointerEvent & { currentTarget: HTMLDivElement }) {
    if (origin?.id !== e.pointerId || locked) return;
    const to = point(e);
    region = {
      x: Math.min(origin.x, to.x), y: Math.min(origin.y, to.y),
      width: Math.abs(origin.x - to.x), height: Math.abs(origin.y - to.y),
    };
  }

  function save(next: Profile) {
    try {
      // Preserve the auto-scan watermark if a scan completed while this pane was open.
      const current = readProfile(session.game);
      if (next.autoFrom !== null && current.autoFrom !== null) next.autoFrom = Math.max(next.autoFrom, current.autoFrom);
      if (!next.cues.length) next = emptyProfile();
      saveProfile(session.game, next);
      profile = next;
      candidates = [];
      checked = [];
      error = '';
      message = '';
    } catch {
      error = 'Could not save these changes. Previous settings still apply. Check local storage and try again.';
    }
  }

  async function addCue() {
    if (!canSample || locked || profile.cues.length >= 8) return;
    working = true;
    error = '';
    try {
      const sample = { ...region };
      const label = kind;
      const template = await source.sampleVisual(sessionId, startedAtMs, at, sample);
      if (!destroyed) save({ ...profile, cues: [...profile.cues, { kind: label, template }] });
    } catch (e) { error = errorMessage(e); }
    finally { working = false; }
  }

  async function scan() {
    if (!profile.cues.length || locked) return;
    const id = nextJobId();
    scanning = id;
    progress = 0;
    candidates = [];
    checked = [];
    error = '';
    message = '';
    cancelling = false;
    try {
      const hits = await source.scanVisual(sessionId, startedAtMs, id, profile.cues.map((cue) => cue.template),
        profile.threshold, profile.cooldownMs, (value) => { if (scanning === id) progress = value; });
      if (cancelling || destroyed) return;
      candidates = toAnnotations(profile.cues, hits, session.durationMs);
      checked = candidates.map(() => true);
      if (!candidates.length) message = 'No cues matched. Try a tighter selection or a lower similarity.';
    } catch (e) {
      if (!cancelling) error = errorMessage(e);
    } finally {
      if (cancelling) message = 'Scan cancelled. No markers added.';
      scanning = null;
      cancelling = false;
    }
  }

  async function cancel() {
    if (scanning === null || cancelling) return;
    cancelling = true;
    try { await source.cancelVisual(scanning); }
    catch (e) { cancelling = false; error = errorMessage(e); }
  }

  async function apply(additions: Annotation[], fromScan: boolean) {
    if (locked || !additions.length) return;
    working = true;
    error = '';
    try {
      const n = await source.editMarkers(session.id, session.startedAtMs, additions, []);
      if (destroyed) return;
      if (fromScan) { candidates = []; checked = []; }
      message = n ? 'Added ' + n + (n === 1 ? ' marker.' : ' markers.') : 'These markers are already on the timeline.';
      onChanged();
    } catch (e) { error = errorMessage(e); }
    finally { working = false; }
  }
</script>

<details bind:open class="review" data-region="visual-review">
  <summary>Find visual highlights <span class="muted">{profile.cues.length} of 8 cues</span></summary>
  {#if open}
    <div class="stack">
      <p class="muted">
        Choose a frame with a recurring indicator, such as a round win. Drag around its fixed text or symbol.
        Avoid names and changing scores. Scans use this saved video only.
      </p>
      <div class="picture">
        {#if playing}
          <span class="muted" role="status">Pause playback to pick a cue.</span>
        {:else if preview && !previewError}
          <div class="frame" role="group" aria-label="Frame selection" onpointerdown={startBox}
            onpointermove={dragBox} onlostpointercapture={() => (origin = null)}>
            <img src={preview} alt="Recorded frame at {formatPrecise(at)}" draggable="false"
              onload={(e) => { if (e.currentTarget instanceof HTMLImageElement && e.currentTarget.src === preview) loadedAt = at; }}
              onerror={() => (previewError = 'Could not display this frame. Choose a different time.')} />
            <span class="box" style:left={region.x / 100 + '%'} style:top={region.y / 100 + '%'}
              style:width={region.width / 100 + '%'} style:height={region.height / 100 + '%'}></span>
          </div>
        {:else}
          <span class="muted" role="status">{previewError || 'Loading frame…'}</span>
        {/if}
      </div>
      <div class="row scrub">
        <button type="button" disabled={at <= 0} onclick={() => onSeek(Math.max(0, at - 250))}
          aria-label="Back a quarter second">−0.25 s</button>
        <input aria-label="Frame time" type="range" min="0" max={end} step="1" value={at}
          aria-valuetext={formatPrecise(at)} oninput={(e) => onSeek(e.currentTarget.valueAsNumber)} />
        <button type="button" disabled={at >= end} onclick={() => onSeek(Math.min(end, at + 250))}
          aria-label="Forward a quarter second">+0.25 s</button>
        <output class="num">{formatPrecise(at)}</output>
      </div>
      <details class="numeric">
        <summary>Adjust selection by percentage</summary>
        <div class="row">
          {#each ['x', 'y', 'width', 'height'] as key (key)}
            {@const axis = key as keyof VisualRegion}
            <label>{axis === 'x' ? 'Left' : axis === 'y' ? 'Top' : axis === 'width' ? 'Width' : 'Height'} %
              <input type="number" min={axis === 'x' || axis === 'y' ? 0 : 1} max="100" step="0.01"
                value={region[axis] / 100} disabled={locked}
                onchange={(e) => (region[axis] = Math.round(e.currentTarget.valueAsNumber * 100))} />
            </label>
          {/each}
        </div>
      </details>
      {#if !validRegion(region)}<p class="problem">Choose a box inside the frame at least 1% wide and tall.</p>{/if}
      <div class="row">
        <label>Event
          <select bind:value={kind} disabled={locked}>
            {#each visualKinds as tag}<option value={tag}>{markerLabel(tag)}</option>{/each}
          </select>
        </label>
        <button type="button" disabled={locked || !canSample || profile.cues.length >= 8} onclick={addCue}>Save cue</button>
        <button type="button" class="ghost" disabled={locked}
          onclick={() => apply([{ kind, offset_ms: at, confidence: null }], false)}>Add marker here</button>
      </div>
      <p class="muted hint">
        Saved cues keep a small grayscale sample for {session.game || 'manual recordings'} on this device.
        Remove a cue to clear its sample.
      </p>
      {#if profile.cues.length}
        <div class="cues">
          {#each profile.cues as cue, index}
            <div class="row cue">
              <strong>{markerLabel(cue.kind)}</strong>
              <button type="button" class="ghost" disabled={locked}
                onclick={() => { region = { ...cue.template.region }; kind = cue.kind; }}>
                Show area {index + 1}
              </button>
              <button type="button" class="ghost" disabled={locked} aria-label="Remove {markerLabel(cue.kind)} cue {index + 1}"
                onclick={() => save({ ...profile, cues: profile.cues.filter((_, i) => i !== index) })}>Remove</button>
            </div>
          {/each}
        </div>
        <div class="row">
          <label>Similarity {profile.threshold}%
            <input type="range" min="65" max="99" value={profile.threshold} disabled={locked}
              onchange={({ currentTarget: input }) => {
                save({ ...profile, threshold: input.valueAsNumber });
                input.valueAsNumber = profile.threshold;
              }} />
          </label>
          <label>Min. gap
            <select value={profile.cooldownMs} disabled={locked} onchange={({ currentTarget: input }) => {
              save({ ...profile, cooldownMs: Number(input.value) });
              input.value = String(profile.cooldownMs);
            }}>
              {#each [500, 1000, 2000, 5000, 10000, 30000, 60000] as gap}
                <option value={gap}>{gap / 1000} s</option>
              {/each}
            </select>
          </label>
        </div>
        {#if session.game}
          <label class="auto">
            <input type="checkbox" checked={profile.autoFrom !== null} disabled={locked}
              onchange={({ currentTarget: input }) => {
                save({ ...profile, autoFrom: input.checked ? Date.now() : null, saveReel: false });
                input.checked = profile.autoFrom !== null;
              }} />
            Add visual markers automatically to future {session.game} sessions
          </label>
          {#if profile.autoFrom !== null}
            <label class="auto">
              <input type="checkbox" checked={profile.saveReel} disabled={locked}
                onchange={({ currentTarget: input }) => {
                  save({ ...profile, saveReel: input.checked });
                  input.checked = profile.saveReel;
                }} />
              Also save a reel for these event types, including game markers, with 10 seconds before and 5 after
            </label>
            <p class="muted hint">Automatic matches can be wrong. Review them under Markers. Scans run after recording when the library refreshes.</p>
          {/if}
        {/if}
        <div class="row">
          {#if scanning !== null}
            <progress value={progress} max="100" aria-label="Scan progress"></progress>
            <span class="num">{progress}%</span>
            <button type="button" disabled={cancelling} onclick={cancel}>{cancelling ? 'Cancelling…' : 'Cancel scan'}</button>
          {:else}
            <button type="button" class="primary" disabled={locked} onclick={scan}>Scan session</button>
          {/if}
          <span class="muted hint">Checks four frames per second. Brief flashes can be missed.</span>
        </div>
      {/if}
      {#if candidates.length}
        <div class="row">
          <strong>{count} of {candidates.length} selected</strong>
          <button type="button" class="ghost" disabled={locked}
            onclick={() => (checked = candidates.map(() => count !== candidates.length))}>
            {count === candidates.length ? 'Clear selection' : 'Select all'}
          </button>
        </div>
        <div class="results">
          {#each candidates as hit, i (i)}
            <div class="row cue">
              <label><input type="checkbox" bind:checked={checked[i]} disabled={locked} />{markerLabel(hit.kind)}</label>
              <span class="muted num">{hit.confidence}%</span>
              <button type="button" class="num" onclick={() => onSeek(hit.offset_ms)}>Preview {formatPrecise(hit.offset_ms)}</button>
            </div>
          {/each}
        </div>
        <button type="button" class="primary commit" disabled={locked || !count}
          onclick={() => apply(candidates.filter((_, i) => checked[i]), true)}>Add selected markers</button>
      {/if}
      {#if error}<p class="problem" role="alert">{error}</p>{/if}
      {#if message}<p role="status">{message}</p>{/if}
    </div>
  {/if}
</details>

<style>
  .review { border-block: 1px solid var(--border); padding-block: var(--s-3); }
  summary { cursor: pointer; font: var(--t-heading); }
  summary span { font: var(--t-small); margin-left: var(--s-2); }
  .stack { display: grid; gap: var(--s-3); padding-top: var(--s-3); }
  .stack p { max-width: 72ch; }
  .picture { display: grid; grid-template-columns: minmax(0, 1fr); place-items: center; min-height: 12rem; background: var(--bg); overflow: hidden; }
  .frame { position: relative; max-width: 100%; max-height: 100%; overflow: hidden; touch-action: none; user-select: none; cursor: crosshair; }
  img { display: block; width: auto; height: auto; max-width: 100%; max-height: min(52vh, 30rem); }
  .box { position: absolute; pointer-events: none; outline: 2px solid var(--accent); box-shadow: 0 0 0 3000px rgb(0 0 0 / 44%); }
  .row, label { display: flex; align-items: center; flex-wrap: wrap; gap: var(--s-2); }
  .scrub input { flex: 1; min-width: 80px; }
  .numeric summary, .hint { font: var(--t-small); }
  .numeric .row { margin-top: var(--s-2); }
  .numeric input { width: 6rem; }
  .problem { color: var(--danger-soft); }
  .cue { padding-block: var(--s-1); border-bottom: 1px solid var(--border); }
  .cue > :first-child { flex: 1; }
  .results { max-height: 220px; overflow: auto; }
  .auto { display: grid; grid-template-columns: auto 1fr; }
  .commit { justify-self: start; }
  input[type='range'], progress { accent-color: var(--accent); }
</style>
