<script lang="ts">
  import { onDestroy } from 'svelte';
  import { errorCode, errorMessage, type ClipSource } from '../ipc';
  import type { SessionView } from '../sessions';
  import type { RecordingStatus } from '../types';
  import { nextAutoSession, nextJobId, profileChanges, readProfile, saveProfile, sessionKey, toAnnotations,
    type Profile } from '../visual';

  interface Props {
    source: ClipSource;
    sessions: SessionView[];
    ready: boolean;
    recording: boolean;
    status: RecordingStatus | null;
    onChanged: (id: number, reel: boolean) => void;
    onNotice: (text: string) => void;
  }
  let { source, sessions, ready, recording, status, onChanged, onNotice }: Props = $props();
  const attempted = new Set<string>();
  let job = $state<number | null>(null);
  let progress = $state(0);
  let game = $state('');
  let finishing = $state(false);
  let stopping = $state(false);
  let destroyed = false;

  let resumeWhenIdle = false;
  // The recorder can interrupt a worker before the next status poll, even
  // while the window is hidden. Wait for a fresh idle poll before retrying.
  let deferredAt = $state.raw<RecordingStatus | null>();

  async function stop(retry = false) {
    if (job === null || finishing || stopping) return;
    stopping = true;
    resumeWhenIdle = retry;
    try { await source.cancelVisual(job); }
    catch (e) { onNotice(errorMessage(e)); }
  }
  onDestroy(() => { destroyed = true; void stop(); });

  $effect(() => {
    if (recording) {
      void stop(true);
      return;
    }
    if (!ready || job !== null || destroyed || (deferredAt !== undefined && deferredAt === status)) return;
    deferredAt = undefined;
    const next = nextAutoSession(sessions, attempted);
    if (next) void run(next.session, next.profile);
  });

  // One session per pass. A settings change or a new recording invalidates the scan.
  async function run(session: SessionView, profile: Profile) {
    const id = nextJobId();
    const key = sessionKey(session);
    attempted.add(key);
    job = id;
    progress = 0;
    finishing = false;
    stopping = false;
    resumeWhenIdle = false;
    game = session.game ?? '';
    const sameProfile = () => JSON.stringify(readProfile(session.game)) === JSON.stringify(profile);
    const sameSession = () => sessions.some((s) => sessionKey(s) === key);
    const changed = () => { if (!finishing && !sameProfile()) void stop(true); };
    profileChanges.addEventListener('change', changed);
    try {
      const hits = await source.scanVisual(session.id, session.startedAtMs, id, profile.cues.map((cue) => cue.template),
        profile.threshold, profile.cooldownMs, (value) => { if (job === id) progress = value; });
      if (destroyed || stopping || !sameSession() || !sameProfile()) return;
      if (!ready || recording) {
        resumeWhenIdle = true;
        return;
      }
      const marks = toAnnotations(profile.cues, hits, session.durationMs);
      finishing = true;
      const n = marks.length ? await source.editMarkers(session.id, session.startedAtMs, marks, []) : 0;
      let reel = false;
      try {
        if (destroyed || !sameSession() || !sameProfile()) return;
        saveProfile(session.game, { ...profile, autoFrom: session.startedAtMs + 1 });
        if (!n) {
          onNotice(game + ' scan finished. No new visual markers.');
          return;
        }
        if (profile.saveReel && !recording && ready) {
          const kinds = [...new Set(marks.map((mark) => mark.kind))];
          await source.extractHighlights(session.id, session.startedAtMs, null, kinds, 10, 5);
          reel = true;
        }
      } finally {
        if (n && !destroyed) onChanged(session.id, reel);
      }
      onNotice(game + ' · ' + n + (n === 1 ? ' visual marker' : ' visual markers') + (reel ? ' and a reel saved.' : ' saved.'));
    } catch (e) {
      if (stopping || destroyed) return;
      const code = errorCode(e);
      if (!finishing && (code === 'recording_active' || code === 'scan_busy')) {
        deferredAt = status;
        resumeWhenIdle = true;
      } else onNotice(game + ' · ' + errorMessage(e));
    } finally {
      profileChanges.removeEventListener('change', changed);
      // New recordings take priority. Re-queue the interrupted session before
      // any newer session can advance the per-game scan watermark past it.
      if (resumeWhenIdle) attempted.delete(key);
      else if (stopping && !destroyed) onNotice(game + ' scan cancelled. Scan manually in Sessions.');
      job = null;
    }
  }
</script>

{#if job !== null}
  <section aria-label="Automatic visual highlights">
    <span role="status">{game} · {finishing ? 'Saving highlights…' : 'Scanning saved footage'}</span>
    <progress max="100" value={progress} aria-label="Automatic scan progress"></progress>
    <span class="num muted">{progress}%</span>
    {#if !finishing}
      <button type="button" class="ghost" disabled={stopping} onclick={() => void stop()}>{stopping ? 'Cancelling…' : 'Cancel scan'}</button>
    {/if}
  </section>
{/if}

<style>
  section { display: flex; flex-wrap: wrap; align-items: center; gap: var(--s-2); padding: var(--s-1) var(--s-4);
    background: var(--surface-1); border-bottom: 1px solid var(--border); font: var(--t-small); }
  progress { accent-color: var(--accent); }
</style>
