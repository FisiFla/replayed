<script lang="ts">
  import { tick } from 'svelte';
  import { markerActivity, MINUTE, readReplay, sessionScore } from '../analytics';
  import { markerLabel, seekTargetMs } from '../markers';
  import { markerCounts } from '../matches';
  import { formatDuration } from '../time';
  import type { MatchDto, SessionEvent } from '../types';

  interface Props {
    events: SessionEvent[];
    matches: MatchDto[];
    game?: string | null;
    durationMs: number;
    onSeek: (ms: number) => void;
  }
  let { events, matches, game, durationMs, onSeek }: Props = $props();

  const activity = $derived(markerActivity(events, durationMs));
  const score = $derived(sessionScore(events, matches));
  const canImport = $derived(game ? /^dota\s*2(?:\.exe)?$/i.test(game.trim()) : durationMs > 0);
  const pageSize = 12;
  let selected = $state<number | null>(null);
  const minute = $derived(activity ? Math.min(activity.minutes - 1, selected ?? activity.busiest[0]!) : 0);
  const page = $derived(Math.floor(minute / pageSize) * pageSize);
  const visible = $derived(Array.from(
    { length: activity ? Math.min(pageSize, activity.minutes - page) : 0 },
    (_, i) => page + i,
  ));
  const breakdown = $derived(markerCounts(activity?.buckets.get(minute) ?? []));
  const time = (ms: number) => formatDuration(ms).replace(/\.0$/, '');
  const interval = (i: number) => `${time(i * MINUTE)}–${time(Math.min(durationMs, (i + 1) * MINUTE))}`;
  const markers = (n: number) => `${n} marker${n === 1 ? '' : 's'}`;

  function jump(index: number) {
    if (!activity) return;
    selected = Math.min(activity.minutes - 1, Math.max(0, index));
    const bucket = activity.buckets.get(selected);
    const start = selected * MINUTE;
    const first = bucket?.reduce((at, e) => Math.min(at, e.offset_ms), durationMs);
    onSeek(first === undefined ? start : Math.max(start, seekTargetMs(first)));
  }

  async function navigate(event: KeyboardEvent & { currentTarget: HTMLButtonElement }, index: number) {
    if (!activity || event.altKey || event.ctrlKey || event.metaKey) return;
    const next = event.key === 'ArrowLeft' ? index - 1 : event.key === 'ArrowRight' ? index + 1
      : event.key === 'Home' ? 0 : event.key === 'End' ? activity.minutes - 1 : null;
    if (next === null) return;
    event.preventDefault();
    const row = event.currentTarget.parentElement;
    jump(next);
    await tick();
    row?.querySelector<HTMLButtonElement>('[tabindex="0"]')?.focus();
  }

  // SessionDetail keys this component by session ID. No file or player data
  // survives navigation, and the file never goes to an IPC or network endpoint.
  let replay = $state.raw<Awaited<ReturnType<typeof readReplay>> | null>(null);
  let reading = $state(false);
  let problem = $state('');
  let playerIndex = $state(0);
  let pointIndex = $state(0);
  const player = $derived(replay?.players[playerIndex]);
  const point = $derived(player?.points[pointIndex]);

  async function load(input: HTMLInputElement) {
    const file = input.files?.[0];
    if (!file || reading) return;
    input.value = '';
    reading = true;
    problem = '';
    replay = null;
    try {
      replay = await readReplay(file);
      playerIndex = 0;
      pointIndex = 0;
    } catch (error) {
      problem = error instanceof Error ? error.message : 'Choose a parsed OpenDota match.';
    } finally {
      reading = false;
    }
  }
</script>

{#if activity || score || canImport}
  <details data-region="session-analytics">
    <summary>
      {activity || score ? 'Session activity' : 'Dota 2 replay stats'}
      {#if activity}
        <span class="num muted">{activity.rate < 0.01 ? '<0.01' : activity.rate.toFixed(2)} markers/min</span>
      {/if}
      {#if canImport && (activity || score)}<span class="muted">Dota 2 replay stats</span>{/if}
    </summary>
    {#if score}
      <p class="num"><strong>{score.value}</strong> K/D/A from {score.source}</p>
    {/if}
    {#if activity}
      <div class="line">
        <strong>Markers by minute</strong>
        {#if activity.minutes > pageSize}
          <div class="line pagination">
            <button type="button" disabled={page === 0} onclick={() => jump(page - pageSize)}>Previous 12</button>
            <button type="button" disabled={page + pageSize >= activity.minutes} onclick={() => jump(page + pageSize)}>Next 12</button>
          </div>
        {/if}
      </div>
      <div class="bars num" role="group" aria-label="Seek by minute">
        {#each visible as i (i)}
          {@const count = activity.buckets.get(i)?.length ?? 0}
          <button
            type="button"
            aria-label={`Seek to ${interval(i)}, ${markers(count)}`}
            aria-pressed={i === minute}
            tabindex={i === minute ? 0 : -1}
            onclick={() => jump(i)}
            onkeydown={(e) => navigate(e, i)}
          >
            {count}
            <span class="bar" style:height={`${count ? Math.max(3, 38 * count / activity.peak) : 0}px`}></span>
            <span class="muted">{i + 1}</span>
          </button>
        {/each}
      </div>
      <p class="num" aria-live="polite">
        <strong>{interval(minute)}</strong>
        {#each breakdown.slice(0, 3) as { kind, count } (kind)}
          · {markerLabel(kind)} × {count}
        {:else}
          · No markers
        {/each}
        {#if breakdown.length > 3} · {breakdown.length - 3} more types{/if}
      </p>
      <div class="line num">
        <span class="muted">Busiest minutes</span>
        {#each activity.busiest as i (i)}
          <button type="button" onclick={() => jump(i)}>{time(i * MINUTE)} · {markers(activity.buckets.get(i)!.length)}</button>
        {/each}
      </div>
      <p class="muted">Select a minute or use the arrow keys to seek. Marker rate counts saved events. APM counts player actions.</p>
    {/if}

    {#if canImport}
      <div class="replay">
        <label>
          OpenDota match JSON
          <input type="file" accept=".json,application/json" disabled={reading} onchange={(e) => load(e.currentTarget)} />
        </label>
        <p class="muted">Choose a parsed match up to 4 MiB. Stats stay in this view and clear when you leave.</p>
        {#if reading}<p role="status">Reading match…</p>{/if}
        {#if problem}<p role="alert">{problem}</p>{/if}
        {#if replay && player}
          <div class="line">
            {#if replay.id !== null}<strong>Match #{replay.id}</strong>{/if}
            <label>
              Player
              <select bind:value={playerIndex} onchange={() => (pointIndex = 0)}>
                {#each replay.players as item, i (i)}
                  <option value={i}>{item.label}</option>
                {/each}
              </select>
            </label>
            <button type="button" onclick={() => (replay = null)}>Clear stats</button>
          </div>
          <p class="num" aria-live="polite">
            <strong>{player.apm} APM</strong>
            {#if player.kda} · {player.kda} K/D/A{/if}
            {#if player.gpm !== null} · {player.gpm} gold/min{/if}
            {#if player.xpm !== null} · {player.xpm} XP/min{/if}
          </p>
          {#if point}
            <div class="line num">
              <span>Game time {time(point.seconds * 1000)}</span>
              {#if player.points.length > 1}
                <input type="range" min="0" max={player.points.length - 1} step="1" bind:value={pointIndex}
                  aria-label="Replay game time" aria-valuetext={time(point.seconds * 1000)} />
              {/if}
            </div>
            <p class="num" aria-live="polite">
              {point.gold ?? '—'} gold · {point.xp ?? '—'} XP · {point.lastHits ?? '—'} last hits
            </p>
          {/if}
          <p class="muted">APM is the player’s match average. Replay time is separate from the recording timeline.</p>
        {/if}
      </div>
    {/if}
  </details>
{/if}

<style>
  details {
    font: var(--t-small);
    overflow-wrap: anywhere;
    border-block: 1px solid var(--border);
    padding-block: var(--s-2);
  }
  summary {
    cursor: pointer;
    font: var(--t-heading);
    padding-block: var(--s-1);
  }
  summary:hover {
    color: var(--text);
    background: var(--surface-2);
  }
  summary span {
    font: var(--t-small);
    margin-left: var(--s-3);
  }
  details > :not(summary) { margin-top: var(--s-2); }
  .line, label {
    display: flex;
    align-items: center;
    gap: var(--s-2);
    flex-wrap: wrap;
    min-width: 0;
  }
  .pagination { margin-left: auto; }
  .bars {
    display: grid;
    grid-auto-flow: column;
    grid-auto-columns: minmax(28px, 1fr);
    gap: var(--s-1);
    overflow-x: auto;
    padding: var(--s-1);
  }
  .bars button {
    padding: var(--s-1) 0;
    min-height: 88px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: end;
    gap: var(--s-1);
    font: var(--t-micro);
  }
  .bar {
    width: min(60%, 48px);
    background: var(--text-muted);
  }
  .bars button[aria-pressed='true'] {
    background: var(--accent-soft);
    border-color: var(--accent);
  }
  [aria-pressed='true'] .bar { background: var(--accent); }
  .replay {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--s-2);
    padding-block: var(--s-2);
  }
  input, select {
    max-width: 100%;
    min-width: 0;
    padding: 5px var(--s-2);
    accent-color: var(--accent);
  }
  input[type='range'] { flex: 1; }
  [role='alert'] { color: var(--danger-soft); }
</style>
