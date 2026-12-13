<script lang="ts">
  import type { ClipView } from '../clips';

  interface Props {
    selected: ClipView[];
    collections: string[];
    busy: boolean;
    onCollection: (name: string, add: boolean) => void;
    onCombine: () => void;
    onEdit: () => void;
    onClear: () => void;
  }
  let { selected, collections, busy, onCollection, onCombine, onEdit, onClear }: Props = $props();
  let pending = $state('');
  const name = $derived(pending.trim());
  const valid = $derived(!!name && Array.from(name).length <= 64 && !/\p{Control}/u.test(pending));
  const removable = $derived(selected.some((item) => item.collections.includes(name)));
  const videos = $derived(selected.every((item) => !item.isScreenshot));
</script>

<div class="selection" data-region="combine-bar">
  <strong class="num">{selected.length} selected</strong>
  {#if videos}
    <button type="button" class="primary" onclick={onEdit} disabled={busy || selected.length > 64}>
      Edit sequence
    </button>
    {#if selected.length > 1}
      <button type="button" onclick={onCombine} disabled={busy}>Combine {selected.length} clips</button>
    {/if}
  {/if}
  <form onsubmit={(e) => { e.preventDefault(); if (!busy && valid) onCollection(name, true); }}>
    <input type="text" list="collection-names" aria-label="Collection name" placeholder="New or existing collection"
      bind:value={pending} disabled={busy} />
    <datalist id="collection-names">
      {#each collections as collection (collection)}
        <option value={collection}></option>
      {/each}
    </datalist>
    <button type="submit" disabled={busy || !valid}>Add</button>
    {#if removable}
      <button type="button" onclick={() => onCollection(name, false)} disabled={busy || !valid}>
        Remove from collection
      </button>
    {/if}
  </form>
  <button type="button" class="ghost" onclick={onClear} disabled={busy}>Clear selection</button>
  {#if name && !valid}
    <span role="alert">Use up to 64 characters without control characters.</span>
  {:else if !videos && selected.length > 1}
    <span class="muted">Select only videos to edit or combine.</span>
  {:else if selected.length > 64}
    <span class="muted">Select up to 64 videos for the editor.</span>
  {/if}
</div>

<style>
  .selection, form {
    display: flex;
    align-items: center;
    gap: var(--s-2);
    flex-wrap: wrap;
    min-width: 0;
    font: var(--t-small);
  }
  .selection {
    padding: 0 var(--s-5) var(--s-3);
  }
  form {
    flex: 1 1 240px;
    max-width: 520px;
  }
  input {
    min-width: 0;
    flex: 1 1 156px;
    padding: 6px 10px;
  }
  strong {
    font-weight: 600;
  }
</style>
