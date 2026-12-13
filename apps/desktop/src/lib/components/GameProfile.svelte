<script lang="ts">
  import type { CaptureProfile, HighlightRule, WatchGame } from '../types';
  import { basename } from '../clips';
  import { highlightKinds } from '../settings';
  import { markerLabel } from '../markers';
  import Icon from './Icon.svelte';

  interface Props {
    game: WatchGame;
    busy: boolean;
    onChange: (game: WatchGame) => void;
    onRemove: () => void;
  }

  let { game, busy, onChange, onRemove }: Props = $props();
  const kinds = $derived(highlightKinds(game));
  const league = $derived(basename(game.exe.trim()).toLowerCase() === 'league of legends.exe');
  const rocket = $derived(basename(game.exe.trim()).toLowerCase() === 'rocketleague.exe');
  const mode = $derived(game.capture?.mode ?? 'default');
  const rules = $derived(game.capture?.events ?? []);
  const hasMatches = $derived(kinds.length > 0 && (!league || game.signal === 'live_client_api'));

  function defaultRule(kind: string): HighlightRule {
    return { kind, pre_seconds: 30, post_seconds: 5 };
  }

  // A mode change is a draft until Apply. Preserve custom timings through a detour.
  let previousRules: HighlightRule[] | undefined;
  function changeMode(value: string) {
    if (mode === 'highlights') previousRules = rules;
    const next = { ...game };
    if (value === 'default') {
      delete next.capture;
    } else {
      next.capture = {
        mode: value as CaptureProfile['mode'],
        events: value === 'highlights' ? previousRules ?? kinds.slice(0, rocket ? 1 : 3).map(defaultRule) : [],
      };
    }
    onChange(next);
  }

  function update(events: HighlightRule[]) {
    onChange({ ...game, capture: { mode: 'highlights', events } });
  }

  function toggle(kind: string, checked: boolean) {
    update(checked ? [...rules, defaultRule(kind)] : rules.filter((r) => r.kind !== kind));
  }

  function setTime(kind: string, key: 'pre_seconds' | 'post_seconds', seconds: number) {
    update(rules.map((r) => r.kind === kind ? { ...r, [key]: seconds } : r));
  }
</script>

<div class="line" data-region="watch-profile">
  <div class="identity">
    <strong class="watch-name">{game.name}</strong>
    <span class="muted">{game.exe}{game.signal === 'live_client_api' ? ' · Live Client API' : ''}</span>
  </div>
  <select
    aria-label={'Capture mode for ' + game.name}
    value={mode}
    onchange={(event) => changeMode(event.currentTarget.value)}
    disabled={busy}
  >
    <option value="default">Use default</option>
    <option value="manual">Manual clips</option>
    {#if kinds.length}
      <option value="highlights">Highlights</option>
    {/if}
    {#if hasMatches}
      <option value="full_match">Full match</option>
    {/if}
    <option value="full_session">Full session</option>
  </select>
  <button
    type="button" class="icon" aria-label={'Stop watching ' + game.name}
    title="Remove from the watch list" onclick={onRemove} disabled={busy}
  >
    <Icon name="trash-2" size={15} />
  </button>
</div>

{#if rocket && (mode === 'highlights' || mode === 'full_match' || mode === 'full_session')}
  <p class="muted">
    Events cover both teams. Enable the Stats API in TAStatsAPI.ini before starting Rocket League.
    Set PacketSendRate to 1, Port to 49123 and WebPort to 0. Check the connection in Health.
  </p>
{/if}

{#if mode === 'highlights'}
  <details open>
    <summary>Highlight events · {rules.length} of {kinds.length} selected</summary>
    <p class="muted">
      Selected events save clips. Other events stay on the timeline.
      {#if league}League supplies events during a match.{:else if !rocket}Install the game integration below to receive events.{/if}
    </p>
    <div class="times muted" aria-hidden="true">
      <span>Event</span><span>Before (s)</span><span>After (s)</span>
    </div>
    {#each kinds as kind (kind)}
      {@const rule = rules.find((r) => r.kind === kind)}
      {@const label = markerLabel(kind)}
      <div class="times">
        <label>
          <input type="checkbox" checked={!!rule} disabled={busy}
            aria-label={'Save ' + label + ' for ' + game.name}
            onchange={(event) => toggle(kind, event.currentTarget.checked)} />
          <span>{label}</span>
        </label>
        {#if rule}
          <input type="number" min="1" max="120" step="1" disabled={busy}
            aria-label={'Seconds before ' + label + ' for ' + game.name}
            value={rule.pre_seconds}
            oninput={(event) => setTime(kind, 'pre_seconds', event.currentTarget.valueAsNumber)} />
          <input type="number" min="0" max="60" step="1" disabled={busy}
            aria-label={'Seconds after ' + label + ' for ' + game.name}
            value={rule.post_seconds}
            oninput={(event) => setTime(kind, 'post_seconds', event.currentTarget.valueAsNumber)} />
        {/if}
      </div>
    {/each}
  </details>
{:else if mode === 'manual'}
  <p class="muted">Buffers while the game is detected. Save clips with the hotkey or Save clip. Game events and full video stay off.</p>
{:else if mode === 'full_match'}
  <p class="muted">
    {#if league}
      The Live Client API starts and stops recording for each detected match.
    {:else}
      {#if !rocket}Requires the game integration below.{/if}
      Recording waits for a match start and stops at match end or game exit.
    {/if}
    Use the hotkey to save individual clips.
  </p>
{:else if mode === 'full_session'}
  <p class="muted">
    Saves one video while the game is detected, plus hotkey clips and available markers.
    {#if game.signal === 'live_client_api'}League is detected only during a match.{/if}
  </p>
{/if}

<style>
  .line, .times {
    display: grid;
    grid-template-columns: minmax(0, 1fr) min(39%, 164px) auto;
    align-items: center;
    gap: var(--s-2);
    font: var(--t-small);
  }
  .identity {
    display: grid;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .identity span {
    font-size: 12px;
  }
  .icon:hover:not(:disabled) {
    color: var(--danger-soft);
    border-color: var(--danger);
  }
  details {
    margin-top: var(--s-2);
    font: var(--t-small);
  }
  summary {
    cursor: pointer;
    width: fit-content;
    font-weight: 600;
    padding: var(--s-1) 0;
  }
  summary:hover {
    text-decoration: underline;
  }
  p {
    font: var(--t-small);
    max-width: 68ch;
    margin: var(--s-2) 0 0;
  }
  select, input[type='number'] {
    font: inherit;
    color: inherit;
    background: var(--surface-1);
    border: 1px solid var(--border-strong);
    border-radius: var(--r-sm);
    padding: 6px 8px;
    min-width: 0;
    width: 100%;
    font-variant-numeric: tabular-nums;
  }
  select:disabled, input:disabled {
    opacity: 0.55;
  }
  select:hover:enabled, input:hover:enabled {
    border-color: var(--text-muted);
  }
  .times {
    grid-template-columns: minmax(0, 1fr) min(28%, 86px) min(28%, 86px);
    min-height: 34px;
    border-bottom: 1px solid var(--border);
    padding: 2px 0;
  }
  .times:last-child {
    border-bottom: 0;
  }
  .times.muted {
    margin-top: var(--s-2);
    font-weight: 600;
  }
  label {
    display: flex;
    align-items: center;
    gap: var(--s-2);
    cursor: pointer;
    overflow-wrap: anywhere;
  }
  label span::first-letter {
    text-transform: uppercase;
  }
  input[type='checkbox'] {
    width: 15px;
    height: 15px;
    flex-shrink: 0;
    margin: 0;
    accent-color: var(--accent);
  }
</style>
