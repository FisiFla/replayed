<script lang="ts">
  import { markerColor, markerLabel } from '../markers';
  import { markerCounts } from '../matches';
  import type { SessionEvent } from '../types';

  let { events }: { events: SessionEvent[] } = $props();
  const counts = $derived(markerCounts(events));
</script>

{#if counts.length}
  <dl aria-label="Recorded markers">
    {#each counts as { kind, count } (kind)}
      <div>
        <dt><span style:background={markerColor(kind)}></span>{markerLabel(kind)}</dt>
        <dd class="num">{count}</dd>
      </div>
    {/each}
  </dl>
{/if}

<style>
  dl {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s-1) var(--s-4);
    margin: 0;
    font: var(--t-small);
  }
  div, dt {
    display: flex;
    align-items: center;
    min-width: 0;
    gap: 6px;
  }
  dt {
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }
  dt span {
    flex: none;
    width: 8px;
    height: 8px;
    border-radius: 50%;
  }
  dd {
    margin: 0;
    font-weight: 600;
  }
</style>
