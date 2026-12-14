<script lang="ts">
  import { onMount } from 'svelte';
  import { errorMessage, type ClipSource, type DashboardAction, type DashboardInfo, type OverlayMode } from '../ipc';
  import { markerColor, markerLabel } from '../markers';
  import { formatBytes, formatDuration } from '../time';
  import type { RecordingStatus } from '../types';

  let { mode, source }: {
    mode: OverlayMode;
    source: Pick<ClipSource, 'recordingStatus' | 'cameraOverlayReady' | 'cameraOverlayLost' | 'dashboardInfo' | 'dashboardAction'>;
  } = $props();
  const camera = $derived(mode === 'camera' || mode === 'camera_status');
  const dashboard = $derived(mode === 'dashboard_portrait' || mode === 'dashboard_landscape');
  let status = $state<RecordingStatus | null>(null);
  let preview = $state<HTMLVideoElement>();
  let stream: MediaStream | null = null;
  let cameras = $state.raw<{ id: string; name: string }[]>([]);
  let device = $state('');
  let opening: ReturnType<typeof setTimeout>;
  let closing = $state(false);
  let live = $state(false);
  let asking = $state(false);
  let problem = $state('');
  let disconnected = $state(false);
  let destroyed = false;
  let generation = 0;
  let savedUntil = 0;
  let saved = $state(false);
  const recording = $derived(status?.running ? status : null);
  const recent = $derived(dashboard ? recording?.recent_events?.slice(0, 4) ?? [] : []);
  const buffer = $derived(recording?.recorder_mode === 'buffer');
  const capture = $derived(buffer ? recording?.saving_session ? 'Buffer + full session' : 'Replay buffer' : 'Full session');
  const title = $derived(status?.error ? 'Recording stopped'
    : status?.running ? (status.matched_game || (dashboard ? 'replayed' : capture))
    : status?.watching_games ? 'Waiting for a game' : 'Recorder idle');
  const summary = $derived(!status ? '' : status.stalled_for_ms ? 'No new frames'
    : status?.game_audio_silent || status?.app_audio_silent ? 'Silent audio'
    : status?.pending_clips ? 'Saving clip…'
    : saved ? 'Clip saved'
    : recording?.dropped ? recording.dropped + (recording.dropped === 1 ? ' frame lost' : ' frames lost')
    : dashboard && status?.running ? 'Recording'
    : status?.running ? status.fps.toFixed(0) + ' fps · ' + status.clips + (status.clips === 1 ? ' clip' : ' clips')
    : 'replayed');

  function stopCamera() {
    generation++;
    clearTimeout(opening);
    const active = stream;
    stream = null;
    active?.getTracks().forEach((track) => track.stop());
    if (preview) preview.srcObject = null;
    live = false;
    asking = false;
  }

  function loseCamera() {
    if (!camera || closing || (!stream && !asking)) return;
    stopCamera();
    closing = true;
    problem = 'Camera stopped.';
    void source.cameraOverlayLost().catch(() => {
      problem = 'Camera stopped. Hide the overlay in replayed.';
    });
  }

  // Device IDs exist only in this consent window. Some webviews only reveal
  // the available choices after a user grants camera access for the first time.
  async function cameraList() {
    try {
      const inputs = await navigator.mediaDevices.enumerateDevices();
      return inputs.filter((d) => d.kind === 'videoinput' && d.deviceId && d.deviceId !== 'default')
        .map((d, i) => ({ id: d.deviceId, name: d.label.trim() || 'Camera ' + (i + 1) }));
    } catch { return []; }
  }

  async function updateDevices() {
    if (!camera || destroyed || closing || asking || live || document.hidden) return;
    const seq = generation;
    const list = await cameraList();
    if (seq === generation && !document.hidden) cameras = list;
  }

  // This is the only camera request. Opening the window or starting a new game cannot call it.
  async function turnOn() {
    if (!camera || asking || live || closing || !status?.running || !preview || destroyed || document.hidden) return;
    const seq = ++generation;
    asking = true;
    problem = '';
    try {
      if (!navigator.mediaDevices?.getUserMedia) throw new Error('Camera access is unavailable in this window.');
      const next = await navigator.mediaDevices.getUserMedia({
        video: {
          ...(device && { deviceId: { exact: device } }),
          width: { ideal: 640 }, height: { ideal: 360 }, frameRate: { ideal: 30, max: 30 },
        },
        audio: false,
      });
      if (seq !== generation || destroyed || !status?.running || document.hidden) {
        next.getTracks().forEach((track) => track.stop());
        return;
      }
      stream = next;
      const track = next.getVideoTracks()[0];
      if (!track || track.readyState === 'ended' || next.getTracks().length !== 1 ||
          (device && track.getSettings().deviceId !== device)) {
        throw new Error('The selected camera is unavailable. Choose another camera.');
      }
      track.addEventListener('ended', () => { if (seq === generation) loseCamera(); }, { once: true });
      // A stalled device or native handoff must not keep an invisible camera running.
      opening = setTimeout(loseCamera, 5000);
      if (!device && cameras.length < 2) {
        const revealed = await cameraList();
        if (seq !== generation) return;
        if (revealed.length > 1) {
          stopCamera();
          cameras = revealed;
          problem = 'Camera access granted. Choose which webcam to show.';
          return;
        }
      }
      preview.srcObject = next;
      await preview.play();
      if (seq !== generation) return;
      await source.cameraOverlayReady();
      if (seq === generation) {
        clearTimeout(opening);
        cameras = [];
        device = '';
        live = true;
      }
    } catch (e) {
      if (seq !== generation) return;
      stopCamera();
      problem = e instanceof DOMException && e.name === 'NotAllowedError'
        ? 'Camera permission denied. Check Windows camera privacy settings.'
        : e instanceof DOMException && ['NotFoundError', 'OverconstrainedError'].includes(e.name)
          ? 'Camera unavailable. Pick another webcam or reconnect it.' : errorMessage(e);
    } finally { if (seq === generation) asking = false; }
  }

  let details = $state<DashboardInfo | null>(null);
  let action = $state<DashboardAction | null>(null);
  let feedback = $state('');
  let clearFeedback: ReturnType<typeof setTimeout>;
  const sourceLabel = $derived(!details ? 'Checking…' : details.failed_sources
    ? `${details.failed_sources} failed` : details.sources ? `${details.sources} on` : 'Off');

  async function send(actionType: DashboardAction) {
    if (!details?.controls || !recording || action || details.run_id === null) return;
    const run = details.run_id;
    action = actionType;
    clearTimeout(clearFeedback);
    feedback = '';
    try {
      await source.dashboardAction(run, actionType);
      if (details?.run_id === run) feedback = actionType === 'clip' ? 'Clip saved' : 'Bookmarked';
    } catch {
      if (details?.run_id === run) feedback = 'Save failed';
    } finally {
      action = null;
      if (!destroyed) clearFeedback = setTimeout(() => { feedback = ''; }, 3000);
    }
  }

  onMount(() => {
    void updateDevices();
    let nextDetails = 0;
    let reading = false;
    async function readDetails() {
      if (reading) return;
      reading = true;
      try {
        const next = await source.dashboardInfo();
        if (destroyed) return;
        if (details?.run_id !== next.run_id) feedback = '';
        details = next;
      } catch {
        details = null;
      } finally {
        reading = false;
        nextDetails = Date.now() + 5000;
      }
    }
    let timer: ReturnType<typeof setTimeout>;
    let expiry: ReturnType<typeof setTimeout>;
    async function read() {
      try {
        const next = await source.recordingStatus();
        if (destroyed) return;
        if (!status?.running || !next.running) savedUntil = 0;
        else if (next.clips > status.clips) savedUntil = Date.now() + 3000;
        saved = Date.now() < savedUntil;
        if (dashboard && (status?.running !== next.running || status?.matched_game !== next.matched_game
            || Date.now() >= nextDetails)) void readDetails();
        status = next;
        disconnected = false;
        if (!status.running) loseCamera();
        clearTimeout(expiry);
        expiry = setTimeout(() => {
          loseCamera();
          status = null;
          disconnected = true;
        }, 3000);
      } catch {
        loseCamera();
        status = null;
        disconnected = true;
      } finally {
        if (!destroyed) timer = setTimeout(read, 500);
      }
    }
    void read();
    return () => {
      destroyed = true;
      clearTimeout(timer);
      clearTimeout(expiry);
      clearTimeout(clearFeedback);
      stopCamera();
    };
  });
</script>

<svelte:window onpagehide={stopCamera} />
<svelte:document onvisibilitychange={() => { if (document.hidden) loseCamera(); else void updateDevices(); }} />
<main aria-label="Recording overlay">
  {#if camera}
    <div class="camera">
      <video bind:this={preview} muted playsinline aria-label="Webcam preview" class:live></video>
      {#if !live}
        <div class="consent">
          <p role="status">{problem || 'Webcam video may appear in recordings. No microphone.'}</p>
          {#if !closing}
            {#if cameras.length}
              <select aria-label="Webcam" bind:value={device} disabled={asking}>
                <option value="">Default webcam</option>
                {#each cameras as item}
                  <option value={item.id}>{item.name}</option>
                {/each}
              </select>
            {/if}
            <button type="button" class="primary" disabled={!status?.running || asking} onclick={turnOn}>
              {asking ? 'Waiting for camera…' : 'Turn on camera'}
            </button>
            <span class="muted">Close from Overlay in replayed</span>
          {/if}
        </div>
      {/if}
    </div>
  {/if}
  {#if mode !== 'camera'}
    <div class="strip" role="status">
      <span class="dot" class:running={status?.running} aria-hidden="true"></span>
      <div>
        <strong>{disconnected ? 'Recorder unavailable' : !status ? 'Connecting…' : title}</strong>
        <span class="muted num">{status?.running ? dashboard ? capture : formatDuration(status.span_ms) + (buffer ? ' buffered' : ' recorded')
          : status?.error || disconnected ? 'Check Health in replayed' : status ? 'Ready when you are' : ''}</span>
      </div>
      <div class="end">
        <strong class:warn={status?.stalled_for_ms || status?.game_audio_silent || status?.app_audio_silent || recording?.dropped}>{dashboard && status?.running && feedback ? feedback : summary}</strong>
        {#if status?.running}<span class="muted">{status.mic_enabled ? 'Mic on' : 'Mic off'}</span>{/if}
      </div>
    </div>
  {/if}
  {#if dashboard}
    <section aria-label="Game dashboard" class:portrait={mode === 'dashboard_portrait'}>
      <dl class="num">
        <div>
          <dt>{recording && buffer ? 'Buffer length' : 'Session length'}</dt>
          <dd>{recording ? formatDuration(recording.span_ms) : '—'}</dd>
        </div>
        <div>
          <dt>Frame rate</dt>
          <dd>{recording?.fps ? recording.fps.toFixed(0) + ' fps' : '—'}</dd>
        </div>
        <div>
          <dt>Clips saved</dt>
          <dd>{recording?.clips ?? '—'}</dd>
        </div>
        <div>
          <dt>{recording ? buffer ? 'Buffer memory' : 'Session on disk' : 'Storage used'}</dt>
          <dd>{recording ? formatBytes(recording.bytes) : '—'}</dd>
        </div>
      </dl>
      <div class="recent">
        <h2>Recent markers</h2>
        {#if recent.length}
          <ol>
            {#each recent as event}
              <li>
                <span class="dot" style:background={markerColor(event.kind)} aria-hidden="true"></span>
                <span class="event">{markerLabel(event.kind)}</span>
                <span class="muted num">{formatDuration(event.offset_ms)}</span>
              </li>
            {/each}
          </ol>
        {:else}
          <p class="muted">{disconnected ? 'Recorder unavailable.' : !status ? 'Connecting…'
            : recording ? 'No markers yet.' : 'Markers appear while recording.'}</p>
        {/if}
      </div>
    </section>
    <div class="info num">
      <span title="Indexed clips and screenshots">Clips
        {details && details.clip_bytes !== null
          ? formatBytes(details.clip_bytes) + ' / ' + formatBytes(details.clip_limit_bytes) : '—'}</span>
      <span class:warn={details?.failed_sources}>Feeds {sourceLabel}</span>
    </div>
    {#if details?.controls}
      <div class="shortcuts">
        <button type="button" class="primary" disabled={!recording || !!action || details.run_id === null}
          onclick={() => send('clip')}>{action === 'clip' ? 'Saving…' : 'Save clip'}</button>
        <button type="button" disabled={!recording || !!action || details.run_id === null}
          onclick={() => send('bookmark')}>{action === 'bookmark' ? 'Adding…' : 'Bookmark'}</button>
      </div>
    {/if}
  {/if}
</main>

<style>
  main { display: flex; flex-direction: column; height: 100%; background: var(--surface-1); font: var(--t-small); user-select: none; }
  .strip { display: grid; align-items: center; grid-template-columns: 9px minmax(0, 1fr) auto; gap: var(--s-2);
    flex: none; height: 56px; padding-inline: var(--s-3); }
  .strip div { min-width: 0; display: grid; }
  .strip span, .strip strong { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .end { text-align: right; }
  .dot { width: 9px; height: 9px; background: var(--text-muted); border-radius: 50%; }
  .running { background: var(--rec); }
  .warn { color: var(--warn); }
  .camera { position: relative; flex: 1; min-height: 0; background: var(--bg); }
  video { display: block; width: 100%; height: 100%; object-fit: cover; visibility: hidden; }
  video.live { visibility: visible; }
  .consent { position: absolute; inset: 0; padding: var(--s-2); display: grid; grid-template-columns: minmax(0, 1fr);
    gap: var(--s-1); justify-items: center; align-content: safe center; text-align: center; overflow: auto; }
  .consent p { overflow-wrap: anywhere; }
  .consent span { font: var(--t-micro); }
  .consent select { width: 100%; padding: 3px var(--s-2); text-overflow: ellipsis; }
  section { display: grid; flex: 1; grid-template-columns: repeat(2, minmax(0, 1fr));
    background: var(--bg); border-block-start: 1px solid var(--border); }
  section.portrait { grid-template-columns: minmax(0, 1fr); grid-template-rows: 1fr 1.1fr; }
  dl, .recent { min-width: 0; padding: var(--s-3) var(--s-4); }
  dl { display: grid; margin: 0; }
  dl div { display: flex; align-items: center; justify-content: space-between; gap: var(--s-2); }
  dt { color: var(--text-muted); }
  dd { margin: 0; font: var(--t-heading); }
  .recent { border-inline-start: 1px solid var(--border); }
  .portrait .recent { border-inline-start: 0; border-block-start: 1px solid var(--border); }
  .recent h2 { color: var(--text); margin-bottom: var(--s-2); }
  ol { padding: 0; margin: 0; list-style: none; }
  li { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; gap: var(--s-2); align-items: center; height: 23px; }
  li .dot { width: 7px; height: 7px; }
  .event { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .event::first-letter { text-transform: uppercase; }
  .info { height: 36px; display: flex; padding-inline: var(--s-3); align-items: center;
    justify-content: space-between; gap: var(--s-2); border-top: 1px solid var(--border);
    font: var(--t-micro); color: var(--text-muted); }
  .info span { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .shortcuts { height: 48px; display: flex; gap: var(--s-2); padding: 0 var(--s-3) var(--s-3); }
  .shortcuts button { flex: 1; }
</style>
