<script lang="ts">
  import { errorMessage, type ClipSource, type OverlayPlacement, type OverlayOptions } from '../ipc';
  import { tick } from 'svelte';
  import Icon from './Icon.svelte';
  let { source, running }: { source: ClipSource; running: boolean } = $props();

  let root: HTMLDivElement;
  let toggle: HTMLButtonElement;
  let open = $state(false);
  let saving = $state(false);
  let loading = $state(false);
  let error = $state('');
  let options = $state<OverlayOptions | null>(null);
  let mode = $state<OverlayPlacement['mode']>('status');
  let controls = $state(false);
  let cameraSize = $state<NonNullable<OverlayPlacement['camera_size']>>('standard');
  let corner = $state<OverlayPlacement['corner']>('top_right');
  let display = $state(0);
  let generation = 0;
  const active = $derived(options?.active ?? null);
  const dashboard = $derived(mode === 'dashboard_portrait' || mode === 'dashboard_landscape');
  const camera = $derived(mode === 'camera' || mode === 'camera_status');

  async function load() {
    const seq = ++generation;
    loading = true;
    error = '';
    try {
      const current = await source.overlayOptions();
      if (seq !== generation) return;
      options = current;
      controls = current.active?.controls === true;
      if (current.active) {
        mode = current.active.mode;
        if (current.active.camera_size) cameraSize = current.active.camera_size;
        corner = current.active.corner;
        display = current.active.display;
      } else if (display >= current.displays.length) display = 0;
    } catch (e) {
      if (seq === generation) {
        options = null;
        error = errorMessage(e);
      }
    } finally { if (seq === generation) loading = false; }
  }

  $effect(() => {
    if (!running && active && camera && !saving) {
      // The native guard closes a camera when this recording ends, including in the tray.
      const timer = setTimeout(() => { void load(); }, 750);
      return () => clearTimeout(timer);
    }
  });

  async function change() {
    if (saving || loading || !options || (!active && camera && !running)) return;
    saving = true;
    error = '';
    const placement = active ? null : {
      mode, corner, display, ...(camera && { camera_size: cameraSize }), ...(dashboard && controls && { controls }),
    };
    try {
      await source.setOverlay(placement);
      options = { ...options, active: placement };
      open = false;
    } catch (e) {
      error = errorMessage(e);
    } finally { saving = false; }
    if (!open) {
      await tick();
      toggle.focus();
    }
  }

  function dismiss(event: Event) {
    if (open && event.target instanceof Node && !root.contains(event.target)) open = false;
  }
  function escape(event: KeyboardEvent) {
    if (open && event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      open = false;
      toggle.focus();
    }
  }
</script>

<svelte:window onpointerdown={dismiss} onfocusin={dismiss} onkeydowncapture={escape} />
<div class="overlay-host" bind:this={root}>
  <button type="button" class:enabled={!!active} aria-expanded={open} aria-controls={open ? 'overlay-panel' : undefined}
    bind:this={toggle} disabled={saving} onclick={() => { open = !open; if (open) void load(); }}>
    <Icon name="video" size={15} />{active ? 'Overlay on' : 'Overlay'}
  </button>
  {#if open}
    <section id="overlay-panel" aria-label="Recording overlay" data-region="overlay-options">
      <h3>Recording overlay</h3>
      {#if loading}
        <p role="status">Reading displays…</p>
      {:else if options}
        <label>Show
          <select bind:value={mode} disabled={!!active || saving}>
            <option value="status">Recording status</option>
            <option value="dashboard_portrait">Dashboard · portrait</option>
            <option value="dashboard_landscape">Dashboard · landscape</option>
            <option value="camera">Webcam</option>
            <option value="camera_status">Webcam and status</option>
          </select>
        </label>
        {#if camera}
          <label>Size
            <select bind:value={cameraSize} disabled={!!active || saving}>
              <option value="standard">Standard · 320 × 180</option>
              <option value="compact">Compact · 256 × 144</option>
            </select>
          </label>
        {/if}
        <label>Display
          <select bind:value={display} disabled={!!active || saving}>
            {#each options.displays as name, index}
              <option value={index}>{name}</option>
            {/each}
          </select>
        </label>
        <label>Corner
          <select bind:value={corner} disabled={!!active || saving}>
            <option value="top_right">Top right</option>
            <option value="top_left">Top left</option>
            <option value="bottom_right">Bottom right</option>
            <option value="bottom_left">Bottom left</option>
          </select>
        </label>
        <p class="muted">
          Visible on top of windowed and borderless games. Monitor recordings can include the overlay.
          Recording only a game window leaves it out.
        </p>
        {#if camera}
          <p>
            {#if !running && !active}Start recording first. {/if}
            Choose a webcam in the overlay and select Turn on camera. It uses video only and closes when this recording ends.
          </p>
        {:else if dashboard}
          <label class="controls">
            <input type="checkbox" disabled={!!active || saving} bind:checked={controls} />
            Enable clip and bookmark buttons
          </label>
          <p>{controls
            ? 'The dashboard accepts clicks and can take focus. Use a second display while playing.'
            : 'Shows recording stats and recent markers. Clicks pass through to the window underneath.'}</p>
        {/if}
        <button type="button" class="primary" onclick={change}
          disabled={saving || (!active && (!options.displays.length || (camera && !running)))}>
          {active ? 'Hide overlay' : 'Show overlay'}
        </button>
      {:else if !error}
        <p role="status">Checking connected displays…</p>
      {/if}
      {#if error}
        <p class="problem" role="alert">{error}</p>
        <button type="button" onclick={load}>Refresh displays</button>
      {/if}
    </section>
  {/if}
</div>

<style>
  .overlay-host { display: flex; }
  label.controls { display: flex; align-items: center; gap: var(--s-2); }
  .overlay-host > button { display: inline-flex; gap: var(--s-1); align-items: center; }
  .enabled { background: var(--accent-soft); border-color: var(--accent); }
  section {
    position: absolute;
    top: calc(100% + 6px);
    right: var(--s-4);
    z-index: 22;
    display: grid;
    gap: var(--s-3);
    width: min(360px, calc(100vw - 96px));
    max-height: calc(100vh - 80px);
    overflow: auto;
    padding: var(--s-4);
    background: var(--surface-3);
    border-radius: var(--r-md);
    box-shadow: var(--shadow-pop);
    font: var(--t-small);
  }
  label { display: grid; align-items: center; grid-template-columns: 64px minmax(0, 1fr); gap: var(--s-2); }
  h3 { font: var(--t-heading); }
  .problem { color: var(--danger-soft); }
</style>
