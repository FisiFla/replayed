<script lang="ts">
  import Icon from './Icon.svelte';
  import { markerLabel } from '../markers';
  import { highlightPlan, markerCounts, matchTitle, selectableKind } from '../matches';
  import { formatDuration, formatPrecise } from '../time';
  import type { MatchDto, SessionEvent } from '../types';

  interface Props {
    events: SessionEvent[];
    matches: MatchDto[];
    durationMs: number;
    busy: boolean;
    onExtractHighlights: (index: number | null, kinds: string[], beforeSecs: number, afterSecs: number) => void;
  }
  let { events, matches, durationMs, busy, onExtractHighlights }: Props = $props();
  let scope = $state('all');
  let before = $state<number | undefined>(10);
  let after = $state<number | undefined>(5);
  let picked = $state<string[] | null>(null);

  const match = $derived(matches.find((item) => String(item.index) === scope));
  const bounds = $derived({
    startMs: Math.max(0, match?.start_ms ?? 0),
    endMs: Math.min(durationMs, match?.end_ms ?? durationMs),
  });
  const source = $derived(scope === 'all' ? events : match?.events ?? []);
  const choices = $derived(
    markerCounts(source.filter((e) => e.offset_ms >= bounds.startMs && e.offset_ms <= bounds.endMs))
      .filter(({ kind }) => selectableKind(kind)),
  );
  const kinds = $derived(choices.map((choice) => choice.kind));
  // Default to the action. Boundary markers remain available even for a sparse session.
  const action = $derived(kinds.filter((kind) => !/^(game|match|round)_(start|end)$/.test(kind)));
  const selected = $derived(picked === null
    ? (action.length ? action : kinds).slice(0, 64)
    : kinds.filter((kind) => picked?.includes(kind)));
  const plan = $derived(highlightPlan(source, bounds, selected, before, after));

  function create() {
    if (busy || !plan.ok || before === undefined || after === undefined) return;
    onExtractHighlights(match?.index ?? null, [...selected], before, after);
  }
</script>

<section class="card builder" data-region="highlight-builder">
  <header>
    <h3><Icon name="clapperboard" size={16} />Highlight reel</h3>
    {#if matches.length || scope !== 'all'}
      <label>
        Reel source
        <select bind:value={scope} onchange={() => (picked = null)} disabled={busy}>
          <option value="all">Entire session</option>
          {#if scope !== 'all' && !match}
            <option value={scope} disabled>Match unavailable</option>
          {/if}
          {#each matches as item (item.index)}
            <option value={String(item.index)}>{matchTitle(item)}</option>
          {/each}
        </select>
      </label>
    {/if}
  </header>
  {#if choices.length}
    <fieldset disabled={busy} aria-label="Marker selection">
      <div class="legend">
        <span class="muted">Include markers</span>
        {#if choices.length > 1}
          <button type="button" class="ghost" onclick={() => (picked = selected.length ? [] : null)}>
            {selected.length ? 'Clear selection' : 'Restore defaults'}
          </button>
        {/if}
      </div>
      <div class="choices">
        {#each choices as { kind, count } (kind)}
          <label>
            <input
              type="checkbox"
              value={kind}
              checked={selected.includes(kind)}
              onchange={(e) => (picked = e.currentTarget.checked
                ? [...selected, kind]
                : selected.filter((item) => item !== kind))}
            />
            {markerLabel(kind)}
            {#if match}<span class="num muted">{count}</span>{/if}
          </label>
        {/each}
      </div>
    </fieldset>
    <div class="timing">
      <label>Seconds before <input type="number" min="0" max="60" step="1" bind:value={before} disabled={busy} /></label>
      <label>Seconds after <input type="number" min="0" max="60" step="1" bind:value={after} disabled={busy} /></label>
    </div>
    <div class="result">
      <div data-region="highlight-preview" aria-live="polite">
        {#if plan.ok}
          <details>
            <summary class="num">
              {plan.markers} {plan.markers === 1 ? 'marker' : 'markers'} ·
              {plan.windows.length} {plan.windows.length === 1 ? 'cut' : 'cuts'} ·
              {formatDuration(plan.durationMs)} requested
            </summary>
            <ol>
              {#each plan.windows as range (range.startMs)}
                <li class="mono">{formatPrecise(range.startMs)} – {formatPrecise(range.endMs)}</li>
              {/each}
            </ol>
          </details>
        {:else}
          <p class="problem">{plan.reason}</p>
        {/if}
      </div>
      <button type="button" class="primary" onclick={create} disabled={!plan.ok || busy}>
        Create highlight reel
      </button>
    </div>
    <p class="muted">Saves one clip to the library. Overlapping cuts merge and each cut can start slightly early at a keyframe.</p>
  {:else}
    <p class="muted">No usable markers in this recording range.</p>
  {/if}
</section>

<style>
  .builder {
    display: grid;
    gap: var(--s-3);
    grid-template-columns: minmax(0, 1fr);
    padding: var(--s-4);
    font: var(--t-small);
  }
  header, .timing, .choices, .result, label, h3, .legend {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--s-2) var(--s-4);
  }
  header, .result, .legend {
    justify-content: space-between;
  }
  h3 {
    font: var(--t-heading);
    gap: var(--s-2);
  }
  fieldset {
    margin: 0;
    min-width: 0;
    padding: 0;
    border: 0;
  }
  .legend button {
    padding-block: 3px;
  }
  label {
    min-width: 0;
    gap: var(--s-2);
    overflow-wrap: anywhere;
  }
  .choices label {
    cursor: pointer;
    min-height: 28px;
    flex-wrap: nowrap;
  }
  input[type='checkbox'] {
    accent-color: var(--accent-strong);
    margin: 0;
    width: 15px;
    height: 15px;
    flex: none;
  }
  select, input[type='number'] {
    padding: 5px var(--s-2);
    width: 68px;
  }
  select {
    width: auto;
    max-width: min(250px, 100%);
  }
  .result {
    border-top: 1px solid var(--border);
    padding-top: var(--s-3);
  }
  summary {
    cursor: pointer;
    font-weight: 600;
  }
  ol {
    padding-left: var(--s-5);
    margin: var(--s-2) 0 0;
    color: var(--text-muted);
  }
  .problem {
    color: var(--warn);
  }
</style>
