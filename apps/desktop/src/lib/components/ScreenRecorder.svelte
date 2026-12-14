<script lang="ts">
  import type { SettingsDto } from '../types';

  interface Props {
    settings: Pick<SettingsDto, 'capture_monitor' | 'capture_window' | 'output_device'> | null;
    disabled: boolean;
    onStart: (desktopAudio: boolean) => void;
    onOpen?: () => void;
  }

  let { settings, disabled, onStart, onOpen }: Props = $props();
  let open = $state(false);
  let desktopAudio = $state(false);
  let root: HTMLDivElement;
  let toggle: HTMLButtonElement;

  function close(restoreFocus = false) {
    open = false;
    desktopAudio = false;
    if (restoreFocus) toggle.focus();
  }

  function dismiss(event: Event) {
    if (open && event.target instanceof Node && !root.contains(event.target)) close();
  }

  function escape(event: KeyboardEvent) {
    if (open && event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      close(true);
    }
  }

  function start() {
    if (!open || disabled || !settings) return;
    const includeSound = desktopAudio;
    close(true);
    onStart(includeSound);
  }

  $effect(() => {
    if (disabled || !settings) close();
  });
</script>

<svelte:window onpointerdown={dismiss} onfocusin={dismiss} onkeydowncapture={escape} />

<div class="screen-host" bind:this={root}>
  <button
    type="button"
    bind:this={toggle}
    disabled={disabled || !settings}
    aria-expanded={open}
    aria-controls={open ? 'screen-options' : undefined}
    onclick={() => {
      if (open) close();
      else {
        onOpen?.();
        open = true;
      }
    }}
  >Record screen</button>

  {#if open && settings}
    <section id="screen-options" aria-label="Screen recording" data-region="screen-options">
      <h3>
        {#if settings.capture_window.trim()}
          Window matching “{settings.capture_window.trim()}”
        {:else if settings.capture_monitor === 0}
          Primary monitor
        {:else}
          Monitor {settings.capture_monitor}
        {/if}
      </h3>
      <p>When you stop, the full video appears in Sessions. The microphone and automatic highlights stay off.</p>
      <label>
        <input type="checkbox" bind:checked={desktopAudio} aria-describedby="desktop-sound-warning" />
        Include all desktop sound this time
      </label>
      <p id="desktop-sound-warning" class="muted">
        This includes calls and notifications from every app on
        {settings.output_device ? 'the output selected in Settings' : 'the default Windows output'}.
      </p>
      <div class="actions">
        <button type="button" class="ghost" onclick={() => close(true)}>Cancel</button>
        <button type="button" class="primary" onclick={start} {disabled}>
          {desktopAudio ? 'Record with sound' : 'Record video only'}
        </button>
      </div>
    </section>
  {/if}
</div>

<style>
  .screen-host {
    display: flex;
  }

  section {
    position: absolute;
    top: calc(100% + 6px);
    right: var(--s-4);
    z-index: 22;
    display: grid;
    gap: var(--s-2);
    width: min(348px, calc(100vw - 96px));
    max-height: calc(100vh - 128px);
    overflow: auto;
    padding: var(--s-4);
    border-radius: var(--r-md);
    background: var(--surface-3);
    box-shadow: var(--shadow-pop);
    font: var(--t-small);
  }

  h3 {
    font: var(--t-heading);
    overflow-wrap: anywhere;
  }

  p {
    margin: 0;
  }

  label,
  .actions {
    display: flex;
    align-items: center;
    gap: var(--s-2);
    margin-top: var(--s-2);
  }

  label {
    cursor: pointer;
    font-weight: 600;
  }

  input {
    margin: 0;
    accent-color: var(--accent-strong);
  }

  .actions {
    flex-wrap: wrap;
    justify-content: flex-end;
  }
</style>
