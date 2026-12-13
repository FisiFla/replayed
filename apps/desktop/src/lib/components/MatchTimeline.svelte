<script lang="ts">
  /**
   * The session split into matches: one bar per session with each match as a span, then a
   * card per match with its length, markers and (League) end-of-game scoreboard.
   * Extracting a match is the same lossless cut as extracting a range.
   */
  import MarkerCounts from './MarkerCounts.svelte';
  import {
    canExtractMatch,
    kda,
    localScore,
    matchCaveat,
    matchLength,
    matchSpan,
    matchTitle,
    scoreboardByTeam,
  } from '../matches';
  import { formatPrecise } from '../time';
  import type { MatchDto } from '../types';

  interface Props {
    matches: MatchDto[];
    /** Session media length, `0` when unknown. */
    durationMs: number;
    extractable: boolean;
    busy: boolean;
    onExtract: (index: number) => void;
  }

  let { matches, durationMs, extractable, busy, onExtract }: Props = $props();
</script>

{#if matches.length > 0}
  <section class="matches">
    <h3>Matches ({matches.length})</h3>
    {#if durationMs > 0}
      <div class="axis" aria-hidden="true">
        {#each matches as m (m.index)}
          {@const span = matchSpan(m, durationMs)}
          {#if span !== null}
            <div class="span" style:left="{span.leftPct}%" style:width="{span.widthPct}%">{m.index + 1}</div>
          {/if}
        {/each}
      </div>
    {/if}

    {#each matches as m (m.index)}
      {@const caveat = matchCaveat(m)}
      {@const player = localScore(m.scoreboard)}
      {@const teams = scoreboardByTeam(m.scoreboard)}
      <article class="match" data-region="match-summary">
        <header>
          <strong>{matchTitle(m)}{m.map ? ` · ${m.map}` : ''}</strong>
          <span class="muted mono">
            {formatPrecise(m.start_ms)}–{formatPrecise(m.end_ms)} ({matchLength(m)})
          </span>
          <button
            type="button"
            disabled={!extractable || busy || !canExtractMatch(m)}
            onclick={() => onExtract(m.index)}
          >
            Extract full match
          </button>
        </header>
        {#if caveat !== null}<p class="muted caveat">{caveat}</p>{/if}
        {#if player}
          <p class="player num" data-region="local-score">
            <strong>You{player.champion ? ` · ${player.champion}` : ''}</strong>
            <span><strong>{kda(player)}</strong> K/D/A</span>
            {#if Number.isSafeInteger(player.cs) && player.cs >= 0}
              <span><strong>{player.cs}</strong> CS</span>
            {/if}
          </p>
        {/if}
        <MarkerCounts events={m.events} />
        {#if teams.length > 0}
          <details>
            <summary>Full scoreboard</summary>
            <table class="score" aria-label="End-of-game scoreboard">
              <thead><tr><th>Player</th><th>Champion</th><th>K/D/A</th><th>CS</th></tr></thead>
              {#each teams as group (group.team)}
                <tbody>
                  <tr class="team"><th colspan="4">{group.team === '' ? 'Unassigned' : group.team}</th></tr>
                  {#each group.rows as r, i (i)}
                    <tr class:local={r.is_local === true}>
                      <td>{r.name ?? '—'}</td>
                      <td>{r.champion ?? '—'}</td>
                      <td class="mono">{kda(r)}</td>
                      <td class="mono">{r.cs ?? '—'}</td>
                    </tr>
                  {/each}
                </tbody>
              {/each}
            </table>
          </details>
        {/if}
      </article>
    {/each}
  </section>
{/if}

<style>
  .matches {
    display: flex;
    flex-direction: column;
    gap: var(--s-3);
  }
  h3 {
    margin: 0;
    font: var(--t-heading);
  }
  .axis {
    position: relative;
    height: 22px;
    background: var(--surface-3);
    border-radius: var(--r-sm);
  }
  .span {
    position: absolute;
    top: 0;
    bottom: 0;
    min-width: 4px;
    overflow: hidden;
    background: var(--accent-strong);
    color: #fff;
    font: var(--t-micro);
    line-height: 22px;
    text-align: center;
    border-radius: 4px;
    box-shadow: 0 0 0 1px var(--bg);
  }
  .match {
    overflow-wrap: anywhere;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--r-lg);
    padding: var(--s-3) var(--s-4);
    display: flex;
    flex-direction: column;
    gap: var(--s-2);
  }
  .match header {
    display: flex;
    align-items: center;
    gap: var(--s-3);
    flex-wrap: wrap;
  }
  .match header button {
    margin-left: auto;
  }
  .caveat {
    margin: 0;
    font: var(--t-small);
  }
  .player {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s-1) var(--s-4);
    font: var(--t-small);
    color: var(--text-muted);
  }
  .player strong {
    color: var(--text);
  }
  summary {
    font: var(--t-small);
    cursor: pointer;
    padding-block: var(--s-1);
  }
  .score {
    font: var(--t-small);
    border-collapse: collapse;
    width: 100%;
  }
  .score th,
  .score td {
    text-align: left;
    padding: 3px var(--s-3) 3px 0;
  }
  .score .team th {
    color: var(--text-muted);
    font: var(--t-micro);
    padding-top: var(--s-2);
  }
  .score .local td {
    font-weight: 600;
    background: var(--accent-soft);
  }
</style>
