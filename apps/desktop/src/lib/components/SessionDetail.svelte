<script lang="ts">
  // Review, playback and lossless cuts share one cursor on the recording's media clock.
  import Icon from './Icon.svelte';
  import VisualReview from './VisualReview.svelte';
  import SessionAnalytics from './SessionAnalytics.svelte';
  import { errorMessage, type ClipSource } from '../ipc';
  import { annotationLabel } from '../visual';
  import HighlightBuilder from './HighlightBuilder.svelte';
  import MarkerCounts from './MarkerCounts.svelte';
  import MatchTimeline from './MatchTimeline.svelte';
  import Timeline from './Timeline.svelte';
  import {
    canExtract,
    describeSession,
    extractionBlocker,
    sessionLengthLabel,
    sessionTitle,
  } from '../sessions';
  import type { SessionView } from '../sessions';
  import { markerColor, markerLabel } from '../markers';
  import { formatPrecise } from '../time';
  import { validateRange } from '../trim';
  import type { MatchDto, SessionEvent, TrimRange } from '../types';

  interface Props {
    session: SessionView;
    source?: ClipSource;
    onMarkersChanged?: () => void;
    /** The session's markers, in the store's media-time order. */
    events: SessionEvent[];
    /** The session split into matches (Full Match segments). */
    matches: MatchDto[];
    busy: boolean;
    onExtract: (range: TrimRange) => void;
    onExtractMatch: (index: number) => void;
    onExtractHighlights: (matchIndex: number | null, kinds: string[], beforeSecs: number, afterSecs: number) => void;
    onFavourite: (favourite: boolean) => void;
    onDelete: () => void;
  }

  let {
    session, source, onMarkersChanged = () => {}, events, matches, busy, onExtract, onExtractMatch, onExtractHighlights, onFavourite, onDelete,
  }: Props = $props();

  /**
   * The range to cut out. The whole session until the user says otherwise.
   *
   * Seeded empty and set in the effect below rather than in this initialiser, which would
   * capture the session's length as it was on the first render and never notice it change —
   * and it does change: a session's length is only known once its segments have been
   * concatenated, so a view watching a recording finish sees it go from unknown to real.
   */
  let range = $state<TrimRange>({ startMs: 0, endMs: 0 });
  let cursorMs = $state(0);
  let watch = $state(false);
  let video = $state<HTMLVideoElement>();
  let playing = $state(false);
  let videoUrl = $state('');
  let videoError = $state('');

  const blocker = $derived(extractionBlocker(session));
  const extractable = $derived(canExtract(session));
  const linkedClips = $derived(new Set(events.map((e) => e.clip_id).filter((id) => id !== null)).size);
  /**
   * Whether the range can be cut, by the same rule the clip page uses.
   *
   * One rule for both places a cut is asked for: a selection the command would refuse is
   * not offered here either, and the reason is shown rather than discovered as an error.
   */
  const validation = $derived(validateRange(range, session.durationMs));

  // Resolve a single recording only when the user asks to play it. Refreshing
  // a favourite or re-reading annotations must leave the player in place.
  const key = $derived(session.id);
  const started = $derived(session.startedAtMs);
  $effect(() => {
    videoUrl = '';
    videoError = '';
    playing = false;
    if (!watch || !source || !extractable) return;
    const ipc = source;
    let stale = false;
    ipc.sessionVideo(key, started)
      .then((path) => { if (!stale) videoUrl = ipc.assetUrl(path); })
      .catch((e) => { if (!stale) videoError = errorMessage(e); });
    return () => { stale = true; };
  });

  $effect(() => {
    const player = video;
    return () => { if (player && !player.paused) player.pause(); };
  });

  function seek(ms: number) {
    cursorMs = Math.max(0, Math.min(session.durationMs, Math.round(ms)));
    if (video && video.readyState >= 1) {
      video.pause();
      video.currentTime = Math.min(video.duration, cursorMs / 1000);
    }
  }

  function syncCursor() {
    if (video && !video.seeking && video.readyState >= 1) {
      cursorMs = Math.min(session.durationMs, Math.round(video.currentTime * 1000));
    }
  }

  // During playback timeupdate can lag several frames behind the actual click.
  function setEndpoint(edge: keyof TrimRange) {
    if (!video || video.seeking || video.readyState < 1) return;
    syncCursor();
    const next = { ...range, [edge]: cursorMs };
    if (validateRange(next, session.durationMs).ok) range = next;
  }

  /** Cut the selection, but only one the command will accept. */
  function extract() {
    if (validation.ok) onExtract(validation.range);
  }

  /**
   * The session's length, as a number of its own.
   *
   * The `session` prop is a new object after every library refresh (`toSessionViews` rebuilds
   * every row), so an effect that read `session.durationMs` itself would run again each time
   * even though the length had not moved — a clip hotkey, a favourite toggle or an extraction
   * all refresh the library, and each would snap the user's handles back to the whole session
   * and the cursor to 0 mid-edit. A `$derived` number only notifies when the number changes,
   * which is the one thing the reset below is about.
   */
  const length = $derived(session.durationMs);

  // A change of axis resets both, so neither can be left sitting past the end of a shorter
  // recording. Reads only `length`, so it runs when the session's length changes and at no
  // other time — not on a refresh that brought the same length back, and not by itself.
  $effect(() => {
    range = { startMs: 0, endMs: length };
    cursorMs = 0;
  });

  /**
   * Whether the delete button is armed. Deleting a session removes its row, its scratch
   * segments and the concatenated file, none of which comes back; the clips already cut from it
   * survive, the rest of the recording does not. The session list asks twice before it does
   * that, and so does this page: a second click on the same spot would otherwise be the whole
   * of the safeguard, next to a Favourite button that is harmless to hit.
   */
  let confirmingDelete = $state(false);

  let removing = $state(false);
  let markerError = $state('');
  const editable = $derived(!!source && events.some((event) => annotationLabel(event) !== null));

  async function removeMarker(id: number) {
    if (!source || busy || removing) return;
    removing = true;
    markerError = '';
    try {
      await source.editMarkers(session.id, session.startedAtMs, [], [id]);
      onMarkersChanged();
    } catch (e) { markerError = errorMessage(e); }
    finally { removing = false; }
  }

  function confirmDelete() {
    confirmingDelete = false;
    onDelete();
  }
</script>

<section class="detail">
  <header>
    <div class="heading">
      <h2>{sessionTitle(session)}</h2>
      <span class="muted">{describeSession(session)}</span>
    </div>
    <div class="toolbar">
      <button
        type="button"
        class="fav"
        disabled={busy}
        aria-pressed={session.favourite}
        onclick={() => onFavourite(!session.favourite)}
      >
        <Icon name="star" size={14} />
        {session.favourite ? 'Un-favourite' : 'Favourite'}
      </button>
      {#if confirmingDelete}
        <button type="button" class="danger" disabled={busy} onclick={confirmDelete}>
          <Icon name="trash-2" size={14} />
          Confirm delete
        </button>
        <button type="button" onclick={() => (confirmingDelete = false)}>Cancel</button>
      {:else}
        <button
          type="button"
          class="danger"
          disabled={busy}
          onclick={() => (confirmingDelete = true)}
        >
          <Icon name="trash-2" size={14} />
          Delete session
        </button>
      {/if}
    </div>
  </header>

  <section class="summary" data-region="session-summary">
    <div class="totals">
      <h3>Session summary</h3>
      <dl class="facts num">
        <div><dt>Markers</dt><dd>{events.length}</dd></div>
        <div><dt>Linked clips</dt><dd>{linkedClips}</dd></div>
        {#if matches.length}
          <div><dt>Matches</dt><dd>{matches.length}</dd></div>
        {/if}
      </dl>
    </div>
    {#if events.length}
      <MarkerCounts {events} />
    {:else}
      <p class="muted">No markers available for this session.</p>
    {/if}
  </section>

  {#if session.hasLength && !session.running}
    <SessionAnalytics {events} {matches} durationMs={session.durationMs} game={session.game}
      onSeek={seek} />
  {/if}
  {#if source && extractable && session.hasLength}
    <VisualReview {session} {source} {busy} {cursorMs} {playing} onSeek={seek} onChanged={onMarkersChanged} />
  {/if}

  {#if extractable && session.hasLength && events.length}
    <HighlightBuilder
      {events}
      {matches}
      durationMs={session.durationMs}
      {busy}
      {onExtractHighlights}
    />
  {/if}

  <MatchTimeline
    {matches}
    durationMs={session.durationMs}
    extractable={extractable}
    {busy}
    onExtract={onExtractMatch}
  />

  <div class="card">
    <div class="totals">
      <h3>Extract a range</h3>
      {#if source && extractable}
        <button type="button" class="ghost" aria-expanded={watch} onclick={() => (watch = !watch)}>
          {watch ? 'Close player' : 'Watch session'}
        </button>
      {/if}
    </div>
    {#if watch && source && extractable}
      {#if videoError}
        <p role="alert" class="invalid">{videoError}</p>
      {:else if videoUrl}
        <!-- svelte-ignore a11y_media_has_caption (A private local recording has no caption track.) -->
        <video bind:this={video} src={videoUrl} controls muted playsinline preload="metadata"
          aria-label="Session recording" onloadedmetadata={() => seek(cursorMs)}
          onplay={() => (playing = true)} onpause={() => { playing = false; syncCursor(); }}
          ontimeupdate={syncCursor} onseeked={syncCursor}
          onerror={() => {
            playing = false;
            videoError = 'This recording could not play. Check the file and Windows video codecs. You can still select a range.';
          }}></video>
        <div class="toolbar">
          <button type="button" disabled={!validateRange({ ...range, startMs: cursorMs }, session.durationMs).ok}
            onclick={() => setEndpoint('startMs')}>Set start here</button>
          <button type="button" disabled={!validateRange({ ...range, endMs: cursorMs }, session.durationMs).ok}
            onclick={() => setEndpoint('endMs')}>Set end here</button>
          <span class="num muted">{formatPrecise(cursorMs)}</span>
        </div>
      {:else}
        <span class="muted" role="status">Opening recording…</span>
      {/if}
    {/if}
    {#if session.hasLength}
      <Timeline
        durationMs={session.durationMs}
        playheadMs={cursorMs}
        {range}
        markers={events}
        onSeek={seek}
        onRangeChange={(next) => (range = next)}
      />
    {:else}
      <p class="empty">
        This session's media length is not known, so there is no timeline to draw. That is the
        case while it is still recording, and for a session recovered after a crash.
      </p>
    {/if}

    <div class="controls">
      <button
        type="button"
        class="primary"
        disabled={!extractable || busy || !validation.ok}
        onclick={extract}
      >
        <Icon name="scissors" size={14} />
        {busy ? 'Working…' : 'Extract clip'}
      </button>
      <span class="muted mono range">
        {formatPrecise(range.startMs)}–{formatPrecise(range.endMs)}
        ({formatPrecise(range.endMs - range.startMs)})
      </span>
    </div>

    {#if !validation.ok}
      <p class="invalid">{validation.reason}</p>
    {/if}

    {#if blocker !== null}
      <p class="blocked">{blocker}</p>
    {:else}
      <p class="hint muted">
        The cut is lossless (<code class="mono">-c copy</code>), so it snaps to the nearest
        keyframe before the start rather than re-encoding: the clip may begin slightly earlier
        than the range, and it is never re-encoded.
      </p>
    {/if}
  </div>

  {#if events.length > 0}
    <section class="card">
      <h3>Markers</h3>
      {#if markerError}<p class="invalid" role="alert">{markerError}</p>{/if}
      <table class="markers">
        <caption class="muted">Every marker on this session, in media time.</caption>
        <thead>
          <tr><th>Marker</th><th>At</th><th>Clip</th>{#if editable}<th>Review</th>{/if}</tr>
        </thead>
        <tbody>
          {#each events as event (event.id)}
            <tr>
              <td>
                <span class="dot" style:background={markerColor(event.kind)} aria-hidden="true"></span>
                {markerLabel(event.kind)}
              </td>
              <td class="mono">
                {#if watch && videoUrl && !videoError}
                  <button type="button" class="ghost num" onclick={() => seek(event.offset_ms)}>
                    {formatPrecise(event.offset_ms)}
                  </button>
                {:else}
                  {formatPrecise(event.offset_ms)}
                {/if}
              </td>
              <td class="mono muted">{event.clip_id === null ? '—' : `#${event.clip_id}`}</td>
              {#if editable}
                {@const label = annotationLabel(event)}
                <td>
                  {#if label}
                    <span class="muted">{label}</span>
                    <button class="ghost" type="button" disabled={busy || removing} onclick={() => removeMarker(event.id)}
                      aria-label="Remove {markerLabel(event.kind)} marker at {formatPrecise(event.offset_ms)}">Remove</button>
                  {/if}
                </td>
              {/if}
            </tr>
          {/each}
        </tbody>
      </table>
    </section>
  {/if}
  <details class="file">
    <summary>Session details</summary>
    <p>{session.mode} · {sessionLengthLabel(session)}</p>
    <p class="muted">Session directory</p>
    <p class="mono">{session.scratchDir}</p>
  </details>
</section>

<style>
  video {
    display: block;
    width: 100%;
    max-height: 45vh;
    background: #000;
    border-radius: var(--r-lg);
  }

  .detail {
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
    padding: var(--s-4) var(--s-5) var(--s-5);
    overflow-y: auto;
  }

  header {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--s-3);
  }

  .heading {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }

  h2 {
    margin: 0;
    font: var(--t-title);
    color: var(--text);
    overflow-wrap: anywhere;
  }

  .heading .muted {
    font: var(--t-small);
  }

  h3 {
    margin: 0;
    font: var(--t-heading);
  }

  .toolbar {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s-2);
  }

  .toolbar button,
  .controls button {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }

  .fav[aria-pressed='true'] {
    color: var(--star);
    border-color: var(--star);
  }

  .fav[aria-pressed='true'] :global(svg) {
    fill: currentColor;
  }

  .card {
    display: flex;
    flex-direction: column;
    gap: var(--s-3);
    padding: var(--s-4);
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--r-lg);
  }

  .summary, .file {
    font: var(--t-small);
    border-top: 1px solid var(--border);
    padding-top: var(--s-3);
  }
  .totals, .facts, .facts div {
    display: flex;
    align-items: baseline;
    flex-wrap: wrap;
    gap: var(--s-1) var(--s-4);
    margin: 0;
  }
  .totals {
    justify-content: space-between;
    margin-bottom: var(--s-2);
  }
  .facts div {
    gap: 6px;
  }
  .facts dt {
    color: var(--text-muted);
  }
  .facts dd {
    font-weight: 600;
    margin: 0;
  }
  .file summary {
    cursor: pointer;
    font-weight: 600;
    margin-bottom: var(--s-2);
  }
  .file, .markers {
    overflow-wrap: anywhere;
  }

  .markers {
    width: 100%;
    border-collapse: collapse;
    font: var(--t-small);
  }

  .markers caption {
    text-align: left;
    padding-bottom: var(--s-2);
    font: var(--t-small);
  }

  .markers th {
    color: var(--text-muted);
    font: var(--t-micro);
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }

  .markers th,
  .markers td {
    text-align: left;
    padding: 6px var(--s-3) 6px 0;
    border-bottom: 1px solid var(--border);
  }

  .markers tbody tr:last-child td {
    border-bottom: 0;
  }

  .markers td:first-child {
    display: flex;
    align-items: center;
    gap: var(--s-2);
  }

  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    flex: none;
  }

  .controls {
    display: flex;
    align-items: center;
    gap: var(--s-3);
    flex-wrap: wrap;
  }

  .primary {
    font-weight: 600;
  }

  .range {
    font: var(--t-small);
  }

  .invalid {
    color: var(--warn);
  }

  .blocked {
    margin: 0;
    padding: var(--s-2) var(--s-3);
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    background: var(--surface-3);
    font: var(--t-small);
  }

  .hint {
    margin: 0;
    font: var(--t-small);
  }

  .empty {
    margin: 0;
    color: var(--text-muted);
  }
</style>
