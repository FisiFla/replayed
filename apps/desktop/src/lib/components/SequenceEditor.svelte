<script lang="ts">
  import { tick, untrack } from 'svelte';
  import type { ClipView } from '../clips';
  import { errorMessage } from '../ipc';
  import {
    assemblyCuts, maxCuts, maxMs, readProjects, validProjectName, writeProjects,
    type SequenceProject,
  } from '../sequence';
  import { formatPrecise } from '../time';
  import type { MontageAspect, SequenceCut, SequenceFraming } from '../types';
  import Icon from './Icon.svelte';

  interface Props {
    clips: ClipView[];
    library?: ClipView[];
    busy: boolean;
    onCancel: () => void;
    onSave: (cuts: SequenceCut[], framing?: SequenceFraming) => void;
    onProtect?: (clips: ClipView[]) => Promise<void>;
  }
  let { clips, library, busy: commandBusy, onCancel, onSave, onProtect }: Props = $props();

  interface Row {
    key: number;
    id: number;
    createdAtMs: number;
    name: string;
    start: number | undefined;
    end: number | undefined;
    volume: number;
    fill: boolean;
  }
  type Output = 'copy' | MontageAspect;
  type Snapshot = { rows: Row[]; masterVolume: number; output: Output; index: number; label: string };
  type Action = 'open' | 'delete' | 'cancel' | 'export';
  let pending = $state<Action | null>(null);
  let afterDiscard: (() => void) | null = null;
  let protecting = $state(false);
  const busy = $derived(commandBusy || protecting || pending !== null);

  let nextKey = 0;
  function fullCut(clip: ClipView): Row {
    return {
      key: nextKey++, id: clip.id, createdAtMs: clip.createdAtMs, name: clip.displayName,
      start: 0, end: clip.durationMs / 1000, volume: 100, fill: false,
    };
  }

  // Only mounting seeds the sequence. A poll can update a source or remove it,
  // but must never rebuild the edits or change the order of repeated cuts.
  let rows = $state<Row[]>(untrack(() => clips.map(fullCut)));
  let masterVolume = $state(100);
  let output = $state<Output>('copy');
  let index = $state(0);
  let list = $state<HTMLOListElement>();
  const sources = $derived(new Map((library ?? clips)
    .filter((clip) => clip.trashedAtMs === null).map((clip) => [clip.id, clip])));
  function source(id: number, createdAtMs: number) {
    const clip = sources.get(id);
    return clip?.createdAtMs === createdAtMs ? clip : undefined;
  }
  const cuts = $derived(rows.map((row) => {
    const clip = source(row.id, row.createdAtMs);
    const start_ms = Math.round((row.start ?? NaN) * 1000);
    const end_ms = Math.round((row.end ?? NaN) * 1000);
    let error = '';
    if (!clip) error = 'Source removed from the library. Restore the original or remove this cut.';
    else if (clip.isScreenshot || !(clip.durationMs > 0)) error = 'Choose a video with a duration.';
    else if (row.start !== start_ms / 1000 || row.end !== end_ms / 1000) {
      error = 'Enter both times in seconds with up to three decimal places.';
    } else if (start_ms < 0 || end_ms > clip.durationMs) {
      error = `Keep both times between 0 and ${clip.durationMs / 1000} seconds.`;
    } else if (end_ms <= start_ms) error = 'Out must be later than In.';
    return { row, clip, start_ms, end_ms, error };
  }));
  const active = $derived(cuts[index]);
  const total = $derived(cuts.reduce((ms, cut) => ms + cut.end_ms - cut.start_ms, 0));
  const invalid = $derived(active?.error ? index : cuts.findIndex((cut) => cut.error));
  const problem = $derived.by(() => {
    if (!cuts.length) return 'No cuts left. Add a library clip or open a project.';
    if (invalid >= 0) return `Cut ${invalid + 1} · ${cuts[invalid]?.error}`;
    if (cuts.length > maxCuts) return 'Remove cuts until 64 or fewer remain.';
    if (total > maxMs) return 'Shorten the sequence to 30 minutes or less.';
    return '';
  });

  async function select(position: number) {
    typing = null;
    index = position;
    await tick();
    list?.children[index]?.scrollIntoView?.({ block: 'nearest' });
  }

  // Keep the selected cut with its edits. Group a slider drag or successive
  // keystrokes in a time field into one undo step.
  const past = $state<Snapshot[]>([]);
  const future = $state<Snapshot[]>([]);
  let currentAction = $state('Initial sequence');
  let firstStep = $state(0);
  const history = $derived([
    ...past.map((step) => step.label), currentAction, ...future.map((step) => step.label).reverse(),
  ]);
  let typing: 'start' | 'end' | 'cut' | 'project' | null = null;
  function snapshot(): Snapshot {
    return { rows: rows.map((row) => ({ ...row })), masterVolume, output, index, label: currentAction };
  }

  function checkpoint(label: string, field: typeof typing = null) {
    if (!field || field !== typing) {
      past.push(snapshot());
      if (past.length > 50) {
        past.shift();
        firstStep++;
      }
    }
    currentAction = label;
    typing = field;
    future.length = 0;
    message = '';
  }

  function jump(position: number) {
    if (busy || position === past.length || !history[position]) return;
    // Move the intervening states to the other stack without replaying the
    // operations or resetting the video for every intermediate cut.
    let step = snapshot();
    while (past.length > position) {
      future.push(step);
      step = past.pop()!;
    }
    while (past.length < position) {
      past.push(step);
      step = future.pop()!;
    }
    typing = null;
    message = '';
    rows = step.rows;
    masterVolume = step.masterVolume;
    output = step.output;
    currentAction = step.label;
    void select(step.index);
  }

  function timeAction(field: 'start' | 'end', value: number | undefined) {
    const ms = Math.round((value ?? NaN) * 1000);
    const edge = field === 'start' ? 'in' : 'out';
    const time = Number.isSafeInteger(ms) && ms >= 0 ? ` at ${formatPrecise(ms)}` : '';
    return `Cut ${index + 1} · Set ${edge}${time}`;
  }

  function enterTime(field: 'start' | 'end', value: number | undefined) {
    if (busy || !active || active.row[field] === value) return;
    checkpoint(timeAction(field, value), field);
    active.row[field] = value;
  }

  function setOutput(value: Output) {
    if (busy || output === value) return;
    checkpoint(value === 'copy' ? 'Copy original video' : `Render · ${value}`);
    output = value;
  }

  function setCrop(fill: boolean) {
    if (busy || !active || active.row.fill === fill) return;
    checkpoint(`Cut ${index + 1} · ${fill ? 'Fill frame' : 'Fit inside'}`);
    active.row.fill = fill;
  }

  function setVolume(scope: 'cut' | 'project', value: number, dragging = false) {
    if (busy || !active || !Number.isInteger(value) || value < 0 || value > 100) return;
    if (value === (scope === 'cut' ? active.row.volume : masterVolume)) return;
    const label = scope === 'cut' ? `Cut ${index + 1}` : 'Project';
    checkpoint(`${label} volume · ${value}%`, dragging ? scope : null);
    if (scope === 'cut') active.row.volume = value;
    else masterVolume = value;
  }

  // Keep the source identity across polling. Never silently substitute a
  // different clip that has since been assigned the same library id.
  const choices = $derived([...sources.values()].filter((clip) =>
    !clip.isScreenshot && Number.isSafeInteger(clip.durationMs) && clip.durationMs > 0
    && Number.isSafeInteger(clip.id) && clip.id > 0
    && Number.isSafeInteger(clip.createdAtMs) && clip.createdAtMs >= 0));
  const keyOf = (clip: ClipView) => `${clip.id}:${clip.createdAtMs}`;
  let selectedClip = $state('');
  const addition = $derived(choices.find((clip) => keyOf(clip) === selectedClip));
  const addProblem = $derived.by(() => {
    if (rows.length >= maxCuts) return 'Remove a cut to add another clip.';
    if (!selectedClip) return '';
    if (!addition) return 'The selected clip is no longer available.';
    if (invalid >= 0) return 'Fix the invalid cut before adding a clip.';
    if (total + addition.durationMs > maxMs) return 'Choose a shorter clip or trim the sequence to fit 30 minutes.';
    return '';
  });

  function append() {
    if (busy || !addition || addProblem) return;
    checkpoint(`Added ${addition.displayName}`);
    rows.push(fullCut(addition));
    selectedClip = '';
    void select(rows.length - 1);
  }

  function move(delta: -1 | 1) {
    if (!active) return;
    const destination = index + delta;
    const moving = active.row;
    checkpoint(`Moved cut ${index + 1} to ${destination + 1}`);
    rows.splice(index, 1);
    rows.splice(destination, 0, moving);
    void select(destination);
  }

  function duplicate() {
    if (!active || rows.length >= maxCuts) return;
    checkpoint(`Duplicated cut ${index + 1}`);
    rows.splice(index + 1, 0, { ...active.row, key: nextKey++ });
    void select(index + 1);
  }

  function remove() {
    checkpoint(`Removed cut ${index + 1}`);
    rows.splice(index, 1);
    void select(Math.max(0, Math.min(index, rows.length - 1)));
  }

  let video = $state<HTMLVideoElement>();
  let previewFailed = $state<number | null>(null);
  const start = $derived((active?.start_ms ?? 0) / 1000);
  const end = $derived((active?.end_ms ?? 0) / 1000);
  let playhead = $state(0);
  const canMark = $derived(active && !active.error && previewFailed !== active.row.key
    && playhead > active.start_ms && playhead < active.end_ms);

  function mark(edge: 'start' | 'end' | 'split') {
    if (!active || !video || video.seeking || busy || !canMark) return;
    // The player may have advanced since the last frame update. Never create an
    // empty cut when a sub-millisecond position rounds to an existing boundary.
    const ms = Math.round(video.currentTime * 1000);
    if (!(ms > active.start_ms && ms < active.end_ms)) return;
    if (edge === 'split' && rows.length >= maxCuts) return;
    checkpoint(edge === 'split' ? `Split cut ${index + 1} at ${formatPrecise(ms)}` : timeAction(edge, ms / 1000));
    if (edge === 'split') {
      const second = { ...active.row, key: nextKey++, start: ms / 1000 };
      active.row.end = ms / 1000;
      rows.splice(index + 1, 0, second);
      void select(index + 1);
    } else active.row[edge] = ms / 1000;
  }

  let showProjects = $state(untrack(() => clips.length === 0));
  let projectName = $state('');
  let opened = $state<SequenceProject | null>(null);
  let projects = $state<SequenceProject[]>([]);
  let selectedName = $state('');
  let storageError = $state('');
  let unreadable = $state(false);
  let message = $state('');
  const selected = $derived(projects.find((p) => p.name === selectedName));
  const name = $derived(projectName.trim());
  const updating = $derived(opened !== null && opened.name === name);
  const conflict = $derived(!updating && projects.some((p) => p.name.toLowerCase() === name.toLowerCase()));
  const signature = $derived(JSON.stringify([
    masterVolume, output, rows.map((r) => [r.id, r.createdAtMs, r.start, r.end, r.volume, r.fill]),
  ]));
  let baseline = $state(untrack(() => signature));
  const dirty = $derived(baseline !== signature || name !== (opened?.name ?? ''));

  /** Escape, navigation and Cancel must share one unsaved-changes prompt. */
  export function requestLeave(leave: () => void) {
    if (busy) return;
    if (!dirty) {
      leave();
      return;
    }
    afterDiscard = leave;
    pending = 'cancel';
  }

  function dismiss() {
    afterDiscard = null;
    pending = null;
  }

  function loadProjects() {
    try {
      projects = readProjects();
      unreadable = false;
      if (!projects.some((p) => p.name === selectedName)) selectedName = projects[0]?.name ?? '';
      storageError = '';
    } catch {
      unreadable = true;
      storageError = 'Cannot read local projects. Existing projects have been left untouched.';
    }
  }
  loadProjects();

  function openProject(project: SequenceProject) {
    opened = project;
    projectName = project.name;
    masterVolume = project.masterVolume ?? 100;
    output = project.aspect ?? 'copy';
    rows = project.cuts.map(({ id, createdAtMs, start_ms, end_ms, volume, fill }) => ({
      key: nextKey++, id, createdAtMs,
      name: source(id, createdAtMs)?.displayName ?? `Clip ${id}`,
      start: start_ms / 1000, end: end_ms / 1000, volume: volume ?? 100, fill: fill ?? false,
    }));
    past.length = future.length = 0;
    firstStep = 0;
    currentAction = `Opened ${project.name}`;
    selectedClip = '';
    typing = null;
    baseline = signature;
    message = '';
    void select(0);
  }

  async function saveProject() {
    if (busy || unreadable || problem || conflict || !validProjectName(name) || !onProtect) return;
    const project = {
      name,
      ...(masterVolume === 100 ? {} : { masterVolume }),
      ...(output === 'copy' ? {} : { aspect: output }),
      cuts: cuts.map(({ row, start_ms, end_ms }) => ({
        id: row.id, createdAtMs: row.createdAtMs, start_ms, end_ms,
        ...(row.volume === 100 ? {} : { volume: row.volume }),
        ...(row.fill ? { fill: true } : {}),
      })),
    };
    const originals = new Map<number, ClipView>();
    for (const { clip } of cuts) {
      if (!clip) return;
      originals.set(clip.id, clip);
    }
    protecting = true;
    storageError = message = '';
    try {
      await onProtect([...originals.values()]);
      if (problem) throw new Error(problem);
      projects = writeProjects(updating ? opened : null, project);
      opened = project;
      projectName = selectedName = name;
      baseline = signature;
      message = `Saved “${name}” on this device.`;
    } catch (error) {
      const reason = errorMessage(error);
      storageError = `Project not saved. ${reason} Your edits are still open. Favourites may have changed.`;
    } finally {
      protecting = false;
    }
  }

  function act(action: Action) {
    if (commandBusy || protecting) return;
    // Exporting an unnamed sequence is the original one-step workflow. For a
    // named project make it explicit that exporting will not save its edits.
    if (pending !== action && (action === 'delete' || (dirty && (action !== 'export' || opened || name)))) {
      pending = action;
      return;
    }
    const leave = afterDiscard;
    dismiss();
    if (action === 'cancel') leave?.();
    else if (action === 'export' && !problem) {
      const timeline = cuts.map(({ row, start_ms, end_ms }) => ({
        id: row.id, created_at_ms: row.createdAtMs, start_ms, end_ms,
        gain_bps: masterVolume * row.volume,
      }));
      if (output === 'copy') onSave(assemblyCuts(timeline));
      else onSave(timeline, { aspect: output, fill: rows.map((row) => row.fill) });
    } else if (action === 'open' && selected) openProject(selected);
    else if (action === 'delete' && selected) {
      const deleting = selected;
      try {
        projects = writeProjects(deleting, null);
        if (opened?.name === deleting.name) {
          opened = null;
          baseline = '';
        }
        selectedName = projects[0]?.name ?? '';
        storageError = '';
        message = `Deleted “${deleting.name}”. Clips and favourites are unchanged.`;
      } catch {
        storageError = 'Could not delete the project. Reopen Projects and try again.';
      }
    }
  }

  const previewVolume = $derived(masterVolume * (active?.row.volume ?? 100) / 10_000);
  $effect(() => {
    if (video) video.volume = previewVolume;
  });

  // Keep the player's clock untouched on library refresh. The primitive
  // boundaries only change when the user edits them or selects another cut.
  $effect(() => {
    const player = video;
    const from = start;
    const to = end;
    if (!player) return;
    let frame = 0;
    let resetting = false;
    const check = () => {
      if (player.seeking) return;
      // The decoder may round a seek by a fraction of a millisecond.
      if (player.currentTime + 0.0005 < from || player.currentTime >= to) {
        playhead = Math.round(from * 1000);
        if (!player.paused) player.pause();
        // A non-seekable source can emit seeked at the old position. Never
        // respond by requesting that same failed seek in a tight loop.
        if (resetting) {
          previewFailed = active?.row.key ?? null;
          return;
        }
        resetting = true;
        player.currentTime = from;
      } else {
        resetting = false;
        playhead = Math.round(player.currentTime * 1000);
        if (!player.error) previewFailed = null;
      }
    };
    const follow = () => {
      check();
      if (!player.paused) frame = requestAnimationFrame(follow);
    };
    function stop() {
      cancelAnimationFrame(frame);
    }
    playhead = Math.round(from * 1000);
    player.currentTime = from;
    player.addEventListener('play', follow);
    player.addEventListener('pause', stop);
    player.addEventListener('timeupdate', check);
    player.addEventListener('seeked', check);
    return () => {
      stop();
      player.removeEventListener('play', follow);
      player.removeEventListener('pause', stop);
      player.removeEventListener('timeupdate', check);
      player.removeEventListener('seeked', check);
      if (!player.paused) player.pause();
    };
  });
</script>

{#snippet level(scope: 'cut' | 'project', value: number)}
  <div class="level">
    <label>
      {scope === 'cut' ? 'Cut volume' : 'Project volume'}
      <input type="range" min="0" max="100" step="1" {value} disabled={busy}
        aria-valuetext={value + '%'} oninput={(e) => setVolume(scope, e.currentTarget.valueAsNumber, true)}
        onchange={() => (typing = null)} onblur={() => (typing = null)} />
    </label>
    <span class="num">{value}%</span>
    <button type="button" disabled={busy}
      aria-label={value ? `Mute ${scope}` : `Reset ${scope} volume to 100%`}
      onclick={() => setVolume(scope, value ? 0 : 100)}>
      {value ? 'Mute' : 'Reset'}
    </button>
  </div>
{/snippet}

<section class="sequence" data-region="sequence-editor" aria-label="Sequence editor">
  <header>
    <h2>Edit sequence</h2>
    <span class="num muted" aria-live="polite">
      {cuts.length} {cuts.length === 1 ? 'cut' : 'cuts'}
      {#if invalid < 0} · {formatPrecise(total)} requested{/if}
    </span>
    <div class="actions">
      <button type="button" disabled={busy || !past.length} onclick={() => jump(past.length - 1)}>Undo</button>
      <button type="button" disabled={busy || !future.length} onclick={() => jump(past.length + 1)}>Redo</button>
      <button type="button" disabled={busy} aria-expanded={showProjects} onclick={() => {
        showProjects = !showProjects;
        if (showProjects) loadProjects();
      }}>Projects</button>
      <button type="button" class="ghost" disabled={busy} onclick={() => requestLeave(onCancel)}>Cancel</button>
      <button type="button" class="primary" disabled={busy || !!problem} onclick={() => act('export')}>
        {commandBusy && !protecting ? 'Saving…' : output === 'copy' ? 'Save as new clip' : 'Render MP4'}
      </button>
    </div>
  </header>
  <div class="actions tools">
    <label>Action history
      <select aria-label="Action history" disabled={busy || history.length < 2}
        value={String(past.length)} title={currentAction}
        onchange={(event) => jump(event.currentTarget.selectedIndex)}>
        {#each history as label, i}
          <option value={String(i)}>{firstStep + i} · {label}</option>
        {/each}
      </select>
    </label>
    <label>Output
      <select aria-label="Output" disabled={busy} value={output}
        onchange={(event) => setOutput(event.currentTarget.value as Output)}>
        <option value="copy">Copy video · matching clips</option>
        <option value="landscape">Landscape · 1920 × 1080</option>
        <option value="portrait">Portrait · 1080 × 1920</option>
        <option value="square">Square · 1080 × 1080</option>
      </select>
    </label>
    <div class="add">
      <select aria-label="Library clip" bind:value={selectedClip}
        disabled={busy || !choices.length || rows.length >= maxCuts}>
        <option value="">{choices.length ? 'Choose a library clip' : 'No library videos available'}</option>
        {#each choices as clip (keyOf(clip))}
          <option value={keyOf(clip)}>{clip.displayName} · {clip.durationLabel} · {clip.createdAtLabel}</option>
        {/each}
      </select>
      <button type="button" disabled={busy || !addition || !!addProblem} onclick={append}>Add clip</button>
    </div>
  </div>
  {#if addProblem}<p class="problem" role="status">{addProblem}</p>{/if}
  {#if showProjects}
    <div class="projects" role="group" aria-label="Local projects">
      <div class="actions">
        <input type="text" aria-label="Project name" maxlength="64" placeholder="Project name"
          bind:value={projectName} disabled={busy} oninput={() => (message = '')} />
        <button type="button" onclick={saveProject}
          disabled={busy || unreadable || !!problem || !validProjectName(name) || conflict || !onProtect}>
          {protecting ? 'Protecting clips…' : updating ? 'Update project' : 'Save project'}
        </button>
        {#if projects.length && !unreadable}
          <select aria-label="Saved projects" bind:value={selectedName} disabled={busy}>
            {#each projects as project (project.name)}
              <option value={project.name}>{project.name}</option>
            {/each}
          </select>
          <button type="button" onclick={() => act('open')} disabled={busy || !selected}>Open project</button>
          <button type="button" class="danger" onclick={() => act('delete')}
            disabled={busy || !selected}>Delete project</button>
        {/if}
      </div>
      <p class="muted">
        Projects stay on this device. Saving marks source clips as favourites to protect them
        from cleanup. Remove favourites separately in the Library.
      </p>
      {#if conflict}
        <p class="problem" role="alert">That name is taken. Open the saved project or choose another name.</p>
      {:else if name && !validProjectName(name)}
        <p class="problem" role="alert">Use up to 64 characters without control characters.</p>
      {/if}
      {#if storageError}<p class="problem" role="alert">{storageError}</p>{/if}
      {#if message}<p role="status">{message}</p>{/if}
    </div>
  {/if}
  {#if opened}
    <p class="project-title"><strong>{opened.name}</strong>{dirty ? ' · Unsaved changes' : ''}</p>
    {#if cuts.some(({ clip }) => clip && !clip.favourite)}
      <p class="problem">Some source clips are unprotected. Update the project to mark them as favourites again.</p>
    {/if}
  {/if}
  {#if pending}
    <div class="actions confirm" role="alert">
      {#if pending === 'delete'}
        <span>Delete “{selectedName}” from this device? Clips and favourites will stay in the Library.</span>
      {:else if pending === 'export'}
        <span>Saving a new clip closes the editor without saving your project changes.</span>
      {:else}
        <span>Discard unsaved changes{pending === 'open' ? ` and open “${selectedName}”` : ''}?</span>
      {/if}
      <button type="button" class="danger" onclick={() => act(pending!)}>
        {pending === 'delete' ? 'Confirm deletion' : pending === 'export' ? 'Save clip only' : 'Discard changes'}
      </button>
      <button type="button" onclick={dismiss}>Keep editing</button>
    </div>
  {/if}
  {#if problem && (cuts.length || past.length || !projects.length)}
    <p class="problem" role="alert">{problem}</p>
  {/if}
  {#if active}
    <div class="editor">
      <div class="preview">
        <div class="cut-head">
          <h3 title={active.clip?.displayName ?? active.row.name}>
            Cut {index + 1} · {active.clip?.displayName ?? active.row.name}
          </h3>
          {#if output !== 'copy'}
            <select aria-label="Cut framing" value={active.row.fill ? 'fill' : 'fit'} disabled={busy}
              onchange={(event) => setCrop(event.currentTarget.value === 'fill')}>
              <option value="fit">Fit inside</option>
              <option value="fill">Fill and crop</option>
            </select>
          {/if}
        </div>
        {#if active.clip && !active.error}
          {#key active.row.key}
            <!-- svelte-ignore a11y_media_has_caption -- local gameplay has no caption source -->
            <video
              bind:this={video}
              class:render={output !== 'copy'}
              class:square={output === 'square'}
              class:portrait={output === 'portrait'}
              class:fill={output !== 'copy' && active.row.fill}
              src={active.clip.assetUrl}
              aria-label={`Preview cut ${index + 1}`}
              controls
              preload="metadata"
              onloadedmetadata={(event) => {
                previewFailed = null;
                event.currentTarget.currentTime = start;
              }}
              onerror={() => (previewFailed = active?.row.key ?? null)}
            ></video>
          {/key}
          {#if previewFailed === active.row.key}
            <p class="problem">Preview unavailable. Check that the file is playable.</p>
          {/if}
        {:else}
          <div class="placeholder muted">Preview unavailable</div>
        {/if}
        {#if active.clip && !active.clip.isScreenshot}
          {@const full = active.clip.durationMs / 1000}
          <div class="timing">
            <div>
              <label>In (seconds)
                <input type="number" min="0" max={full} step="0.001" required
                  bind:value={() => active?.row.start, (value) => enterTime('start', value)}
                  onblur={() => (typing = null)} disabled={busy} />
              </label>
              <button type="button" disabled={busy || !canMark} onclick={() => mark('start')}>
                Set in here
              </button>
            </div>
            <div>
              <label>Out (seconds)
                <input type="number" min="0" max={full} step="0.001" required
                  bind:value={() => active?.row.end, (value) => enterTime('end', value)}
                  onblur={() => (typing = null)} disabled={busy} />
              </label>
              <button type="button" disabled={busy || !canMark} onclick={() => mark('end')}>
                Set out here
              </button>
            </div>
            <div>
              <span class="muted">Playhead</span>
              <span class="num">{active.error ? '—' : formatPrecise(playhead)}</span>
              <button type="button" disabled={busy || !canMark || rows.length >= maxCuts}
                onclick={() => mark('split')}>Split here</button>
            </div>
            <button type="button" disabled={busy} onclick={() => {
              if (!active || (active.row.start === 0 && active.row.end === full)) return;
              checkpoint(`Restored full clip for cut ${index + 1}`);
              active.row.start = 0;
              active.row.end = full;
            }}>Full clip</button>
          </div>
          {@render level('cut', active.row.volume)}
          {@render level('project', masterVolume)}
          <p class="muted">
            {#if output !== 'copy'}
              This cut plays at {active.row.volume * masterVolume / 100}%. The new clip uses the default audio mix.
            {:else if masterVolume !== 100 || rows.some((row) => row.volume !== 100)}
              This cut plays at {active.row.volume * masterVolume / 100}% after both adjustments.
              Changes apply to every audio track.
            {:else}
              Leave both at 100% to copy the original audio.
            {/if}
          </p>
        {/if}
        <p class="muted">
          {#if output === 'copy'}
            Video is copied and may start at an earlier keyframe or end a few frames late.
            To combine different formats, choose a render size under Output.
          {:else}
            Render saves a new 30 fps H.264 clip in your library. Fit adds black bars.
            Fill crops the edges. Each cut keeps its own framing.
          {/if}
        </p>
      </div>
      <div class="order">
        <h3>Cut order <span class="num muted">{cuts.length} / {maxCuts}</span></h3>
        <div class="actions">
          <button type="button" class="icon up" aria-label="Move cut up" title="Move cut up"
            disabled={busy || index === 0} onclick={() => move(-1)}>
            <Icon name="chevron-down" />
          </button>
          <button type="button" class="icon" aria-label="Move cut down" title="Move cut down"
            disabled={busy || index === rows.length - 1} onclick={() => move(1)}>
            <Icon name="chevron-down" />
          </button>
          <button type="button" disabled={busy || rows.length >= maxCuts || !!active.error}
            onclick={duplicate}>Duplicate</button>
          <button type="button" class="danger" disabled={busy} onclick={remove}>Remove</button>
        </div>
        <ol bind:this={list} aria-label="Sequence cuts">
          {#each cuts as cut, i (cut.row.key)}
            {@const name = cut.clip?.displayName ?? cut.row.name}
            <li>
              <button type="button" class="row num" disabled={busy} title={name}
                aria-current={i === index ? 'true' : undefined} onclick={() => select(i)}>
                <span class="position">{i + 1}</span>
                <span class="name">{name}</span>
                {#if cut.error}
                  <span class="problem">{cut.clip ? 'Check range' : 'Source removed'}</span>
                {:else}
                  <span class="muted">
                    {formatPrecise(cut.start_ms)} – {formatPrecise(cut.end_ms)}
                    {#if cut.row.volume !== 100} · {cut.row.volume ? cut.row.volume + '%' : 'Muted'}{/if}
                  </span>
                {/if}
              </button>
            </li>
          {/each}
        </ol>
      </div>
    </div>
  {/if}
</section>

<style>
  .sequence {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: var(--s-4) var(--s-5);
    font: var(--t-small);
  }
  header, .actions, .timing {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-2);
  }
  header {
    gap: var(--s-3);
    margin-bottom: var(--s-4);
  }
  header .actions {
    margin-left: auto;
    font: var(--t-body);
  }
  .tools, .projects, .confirm, .project-title {
    margin-bottom: var(--s-3);
    overflow-wrap: anywhere;
  }
  .tools label, .tools .add {
    display: flex;
    align-items: center;
    flex: 1 1 260px;
    min-width: 0;
    gap: var(--s-2);
    white-space: nowrap;
  }
  .tools select {
    flex: 1;
    width: 0;
    min-width: 0;
    padding: 6px var(--s-2);
    text-overflow: ellipsis;
  }
  .projects p {
    margin-top: var(--s-2);
  }
  .projects input, .projects select {
    flex: 1 1 150px;
    min-width: 0;
    max-width: 250px;
    padding: 6px var(--s-2);
  }
  .confirm span {
    color: var(--warn);
  }
  h2 {
    font: var(--t-display);
    color: var(--text);
  }
  h3 {
    font: var(--t-heading);
    margin-bottom: var(--s-3);
  }
  .cut-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--s-2);
    margin-bottom: var(--s-3);
  }
  .cut-head h3 { margin: 0; }
  .cut-head select { padding: 4px var(--s-2); }
  .editor {
    display: grid;
    gap: var(--s-5);
    grid-template-columns: minmax(0, 1fr) clamp(254px, 32%, 360px);
  }
  .order {
    display: flex;
    flex-direction: column;
    min-width: 0;
    max-height: max(240px, calc(100vh - 170px));
  }
  .order h3, .order .actions {
    flex: none;
  }
  .order h3 span {
    margin-left: var(--s-2);
    font: var(--t-small);
  }
  .order .actions {
    gap: var(--s-1);
  }
  .up :global(svg) {
    transform: rotate(180deg);
  }
  ol {
    list-style: none;
    padding: var(--s-1);
    margin: var(--s-2) 0 0;
    overflow-y: auto;
  }
  .row {
    display: grid;
    grid-template-columns: 2ch minmax(0, 1fr);
    gap: var(--s-1) var(--s-3);
    width: 100%;
    text-align: left;
    background: transparent;
    border-color: transparent;
    padding: var(--s-2);
  }
  .row[aria-current] {
    border-color: var(--accent);
    background: var(--accent-soft);
  }
  .position {
    grid-row: span 2;
    align-self: center;
    text-align: right;
  }
  .name, h3 {
    white-space: nowrap;
    text-overflow: ellipsis;
    overflow: hidden;
  }
  .name { font-weight: 600; }
  .problem { color: var(--warn); }
  p.problem { margin-block: var(--s-2); }
  video, .placeholder {
    display: grid;
    place-items: center;
    width: 100%;
    aspect-ratio: 16 / 9;
    max-height: 52vh;
    border-radius: var(--r-md);
    background: var(--bg);
    object-fit: contain;
  }
  video.render {
    width: min(100%, calc(52vh * 16 / 9));
    background: black;
    margin-inline: auto;
  }
  video.square { width: min(100%, 52vh); aspect-ratio: 1; }
  video.portrait { width: min(100%, calc(52vh * 9 / 16)); aspect-ratio: 9 / 16; }
  video.fill { object-fit: cover; }
  .timing {
    align-items: end;
    margin: var(--s-3) 0;
  }
  .timing > div, label {
    display: grid;
    gap: var(--s-1);
    width: 100px;
  }
  label { color: var(--text-muted); }
  .timing .num {
    padding: 6px 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .level, .level label {
    display: grid;
    align-items: center;
    grid-template-columns: minmax(0, 1fr) 5ch 64px;
    gap: var(--s-2);
    margin-bottom: var(--s-1);
  }
  .level label {
    grid-template-columns: 96px minmax(0, 1fr);
    width: auto;
    margin: 0;
  }
  .level input {
    margin: 0;
    padding: 0;
    accent-color: var(--accent-strong);
  }
  .level .num { text-align: right; }
  input {
    width: 100%;
    min-width: 0;
    padding: 5px var(--s-2);
    font-variant-numeric: tabular-nums;
  }
  @media (max-width: 820px) {
    .sequence { padding: var(--s-4); }
    .editor { gap: var(--s-3); }
    h2 { font: var(--t-title); }
  }
  @media (max-width: 660px) {
    .editor { grid-template-columns: minmax(0, 1fr); }
  }
</style>
