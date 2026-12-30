<script lang="ts">
  /**
   * The session review window (spec §9): a left rail of destinations (library, sessions,
   * storage, health, settings), the recorder bar that stays above all of them, and the active
   * view.
   *
   * Everything stateful lives here and every mutation goes through `ClipSource`, which is
   * a prop with the real Tauri IPC as its default. That is what lets the tests drive this
   * component's window against a fake source if they ever need to, without a Tauri runtime
   * or a display.
   */
  import { onMount } from 'svelte';
  import ClipDetail from './lib/components/ClipDetail.svelte';
  import ClipFilterBar from './lib/components/ClipFilterBar.svelte';
  import ClipList from './lib/components/ClipList.svelte';
  import LibrarySelection from './lib/components/LibrarySelection.svelte';
  import SequenceEditor from './lib/components/SequenceEditor.svelte';
  import { hasProjects } from './lib/sequence';
  import HealthPanel from './lib/components/HealthPanel.svelte';
  import Icon from './lib/components/Icon.svelte';
  import NavRail from './lib/components/NavRail.svelte';
  import RecorderBar from './lib/components/RecorderBar.svelte';
  import SessionDetail from './lib/components/SessionDetail.svelte';
  import SessionList from './lib/components/SessionList.svelte';
  import SettingsPanel from './lib/components/SettingsPanel.svelte';
  import StoragePanel from './lib/components/StoragePanel.svelte';
  import Toasts from './lib/components/Toasts.svelte';
  import {
    basename,
    describeCombine,
    describeDelete,
    describeExport,
    describePrune,
    describeTrim,
    filterClips,
    gameOptions,
    isFiltering,
    NO_FILTER,
    pruneThumbnails,
    tagOptions,
    thumbnailAtMs,
    toClipViews,
  } from './lib/clips';
  import type { ClipFilter, ClipView } from './lib/clips';
  import { errorCode, errorMessage, tauriIpc } from './lib/ipc';
  import type { ClipSource, MissingRecording, TransferOperation } from './lib/ipc';
  import { formatBytes } from './lib/time';
  import { nextJobId } from './lib/visual';
  import { describeGsiInstall } from './lib/health';
  import {
    back,
    healthBadge,
    INITIAL_VIEW,
    canGoBack,
    navigate,
    openClip,
    openSession,
    railOf,
    reconcile,
  } from './lib/nav';
  import type { RailView, View } from './lib/nav';
  import { startPolling } from './lib/poll';
  import AutomaticReview from './lib/components/AutomaticReview.svelte';
  import { describeRecordedClip } from './lib/recording';
  import { describeSettingsUpdate } from './lib/settings';
  import {
    describeExtraction,
    describeSessionDelete,
    toSessionViews,
  } from './lib/sessions';
  import type { SessionView } from './lib/sessions';
  import type {
    AppStatus,
    ExportAudioMix,
    ExportVideoEdits,
    SequenceCut,
    SequenceFraming,
    GsiGame,
    AudioDevices,
    GsiTarget,
    Health,
    RecordingStatus,
    MatchDto,
    SessionEvent,
    SettingsDto,
    SettingsUpdate,
    StorageStats,
    TrimRange,
  } from './lib/types';

  /**
   * How often the recorder's counters are read.
   *
   * They come from atomics on the recording thread (`RecorderHost::status`), so a poll
   * cannot disturb a capture that is trying to hold 60fps; half a second is under the
   * ~200ms tick the engine itself publishes on, which is the fastest this readout can
   * meaningfully change.
   */
  const RECORDING_POLL_MS = 500;

  /**
   * The health page reads the log's tail and the disk, so it is polled far less often.
   *
   * Neither poll stacks: `startPolling` does not start a read while the last one is still in
   * flight, so a command that stalls costs one pending call and not one per tick.
   */
  const HEALTH_POLL_MS = 5000;

  interface Props {
    /** Injected so the window can be driven without the Tauri runtime. */
    source?: ClipSource;
  }

  let { source = tauriIpc }: Props = $props();

  let clips = $state<ClipView[]>([]);
  /** The sessions the index knows, newest first, as the sidebar lists them. */
  let sessions = $state<SessionView[]>([]);
  /** The markers of the selected session, read when it is selected. */
  let sessionEvents = $state<SessionEvent[]>([]);
  /** The selected session split into matches. */
  let sessionMatches = $state<MatchDto[]>([]);
  let stats = $state<StorageStats | null>(null);
  /** The engine's live counters; `null` until the first poll answers. */
  let recording = $state<RecordingStatus | null>(null);
  /** The effective settings; `null` until the first read answers. */
  let settings = $state<SettingsDto | null>(null);
  /** The clip hotkey and where the config came from; `null` until the first read answers. */
  let app = $state<AppStatus | null>(null);
  /** The health page's data; `null` until the first read answers. */
  let health = $state<Health | null>(null);
  /** CS2 / Dota 2 as Steam has them, for the integration installer. */
  let gsiTargets = $state<GsiTarget[]>([]);
  let audioDevices = $state<AudioDevices>({ inputs: [], outputs: [] });
  /** Clip id → `asset:` URL of its disk-cached thumbnail. */
  let thumbnails = $state<Record<number, string>>({});
  /** Where the window is: a rail destination, or a clip / session opened from one. */
  let view = $state<View>(INITIAL_VIEW);
  /** Count of in-flight mutating commands; overlapping actions keep controls held until all settle. */
  let busyCount = $state(0);
  const busy = $derived(busyCount > 0);
  let transfer = $state<{
    id: number; operation: TransferOperation | 'reconnect' | 'import' | 'render'; written: number; total: number; cancelling: boolean;
  } | null>(null);
  const importing = $derived(transfer?.operation === 'import');
  /** A recording command is in flight (a start handshake, a stop, or a clip trigger). */
  let recordingBusy = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let loaded = $state(false);
  /**
   * Counts the refreshes, so that an older one can be recognised when it lands.
   *
   * A refresh reads the whole library, and two of them overlap whenever a poll and a
   * command run at once. The list is a last-writer-wins assignment, so without this the
   * slower of the two would win — and a clip saved from the hotkey would vanish from the
   * library until the next event.
   */
  let refreshSeq = 0;
  /**
   * Counts the reads of a session's markers, for the same reason as `refreshSeq`: click one
   * session and then another, and the first one's answer can land after the second's.
   */
  let sessionSeq = 0;

  /** The order selected is also the initial edit order. */
  let combineIds = $state<number[]>([]);

  /** Search text, game and tag filters over the library list. */
  let filter = $state<ClipFilter>(NO_FILTER);
  let libraryScope = $state('all');
  let editing = $state(false);
  let editor = $state<ReturnType<typeof SequenceEditor>>();
  const items = $derived(clips.filter((clip) => clip.trashedAtMs === null));
  const byId = $derived(new Map(items.map((item) => [item.id, item])));
  const picked = $derived(combineIds.flatMap((id) => byId.get(id) ?? []));
  const deletedClips = $derived(clips.filter((clip) => clip.trashedAtMs !== null)
    .sort((a, b) => b.trashedAtMs! - a.trashedAtMs!));
  const collections = $derived([...new Set(items.flatMap((item) => item.collections))].sort());
  const scopedClips = $derived.by(() => {
    switch (libraryScope) {
      case 'all': return items;
      case 'deleted': return deletedClips;
      case 'favourites': return items.filter((item) => item.favourite);
      case 'screenshots': return items.filter((item) => item.isScreenshot);
      case 'clips': return items.filter((item) => !item.isScreenshot);
      default: return items.filter((item) => item.collections.includes(libraryScope.slice('collection:'.length)));
    }
  });
  const visibleClips = $derived(filterClips(scopedClips, filter));

  const selectedId = $derived(view.kind === 'clip' ? view.id : null);
  const selectedSessionId = $derived(view.kind === 'session' ? view.id : null);
  const selected = $derived(clips.find((clip) => clip.id === selectedId) ?? null);
  const selectedSession = $derived(
    sessions.find((session) => session.id === selectedSessionId) ?? null,
  );

  async function refresh() {
    // Only the newest refresh may write: an older one that lands late is stale.
    const token = ++refreshSeq;
    try {
      const [rows, storage, sessionRows] = await Promise.all([
        source.listClips(),
        source.storageStats(),
        source.listSessions(),
      ]);
      if (token !== refreshSeq) return;
      const old = new Map(clips.map((clip) => [clip.id, clip.createdAtMs]));
      clips = toClipViews(rows, source.assetUrl);
      // SQLite can reuse IDs after retention. Never transfer an old selection,
      // preview or edit to a replacement with a different creation time.
      const unchanged = new Set(clips.filter((clip) => old.get(clip.id) === clip.createdAtMs).map((clip) => clip.id));
      combineIds = combineIds.filter((id) => unchanged.has(id) && byId.has(id));
      if (selectedId !== null && old.has(selectedId) && !unchanged.has(selectedId)) {
        view = { kind: 'library' };
      }
      if (libraryScope.startsWith('collection:') && !collections.includes(libraryScope.slice('collection:'.length))) {
        chooseScope('all');
      }
      // A clip removed by the storage policy leaves its cached thumbnail behind; the map is
      // pruned against the clips that are still listed, so it cannot grow without bound.
      thumbnails = pruneThumbnails(thumbnails, [...unchanged]);
      for (const id of thumbnailFailures) {
        if (!unchanged.has(id)) thumbnailFailures.delete(id);
      }
      stats = storage;
      const previousSession = selectedSession;
      sessions = toSessionViews(sessionRows);
      // SQLite can assign a removed session's ID to a new recording. Leave the
      // old timeline instead of carrying its matches or trim range to that row.
      if (previousSession && selectedSession?.startedAtMs !== previousSession.startedAtMs) {
        view = { kind: 'sessions' };
      }
      // An open clip or session that is no longer listed was deleted — here or by a retention
      // pass — so the window returns to its list instead of showing something that is gone.
      view = reconcile(
        view,
        clips.map((clip) => clip.id),
        sessions.map((session) => session.id),
      );
      if (view.kind !== 'session') {
        sessionEvents = [];
        sessionMatches = [];
      }
      error = null;
    } catch (err) {
      if (token !== refreshSeq) return;
      error = errorMessage(err);
    } finally {
      if (token === refreshSeq) loaded = true;
    }
  }

  /**
   * The clips whose thumbnail could not be made, so that a corrupt or moved file is tried once
   * and not again on every refresh. Without it, one bad clip costs an ffmpeg run and a notice
   * each time a hotkey clip is saved.
   */
  const thumbnailFailures = new Set<number>();
  /** The thumbnail run in progress, if one is. */
  let thumbnailRun: Promise<void> | null = null;
  /** A second request arrived during a run: the clips it was asked about may be new ones. */
  let thumbnailsAgain = false;

  /**
   * Thumbnails, one clip at a time.
   *
   * Each cache miss is one ffmpeg process on the Rust side, so they are requested in
   * sequence rather than all at once — a library of 200 clips would otherwise start 200
   * decoders. Rust caches each result on disk, so this cost is paid once and a later start
   * answers from the cache.
   *
   * There is only ever one run. A second request while one is going (the mount and a hotkey
   * clip a second later) does not start a second sequence — two of them would both miss the
   * cache for the same clip and both start its ffmpeg — it asks the running one to look at
   * the library again when it has finished, and shares its promise.
   */
  function loadThumbnails(): Promise<void> {
    if (thumbnailRun !== null) {
      thumbnailsAgain = true;
      return thumbnailRun;
    }
    thumbnailRun = (async () => {
      try {
        let gaveUp = false;
        do {
          thumbnailsAgain = false;
          gaveUp = await loadMissingThumbnails();
        } while (thumbnailsAgain && !gaveUp);
      } finally {
        thumbnailRun = null;
      }
    })();
    return thumbnailRun;
  }

  /**
   * One pass over the library, asking for each thumbnail that is not there yet. Answers
   * whether it gave up because ffmpeg is not installed, in which case another pass is no use.
   */
  async function loadMissingThumbnails(): Promise<boolean> {
    let failed = 0;
    for (const clip of clips) {
      if (thumbnails[clip.id] !== undefined || thumbnailFailures.has(clip.id)) continue;
      // A screenshot is its own picture: the card shows the file, and asking for an ffmpeg frame
      // of a PNG would be one process per screenshot for a thumbnail of itself.
      if (clip.isScreenshot) continue;
      try {
        const thumb = await source.thumbnail(clip.id, thumbnailAtMs(clip.durationMs));
        if (clips.some((row) => row.id === clip.id && row.createdAtMs === clip.createdAtMs)) {
          thumbnails = { ...thumbnails, [clip.id]: source.assetUrl(thumb.path) };
        }
      } catch (err) {
        // ...unless ffmpeg is not there at all, in which case every remaining clip would
        // fail the same way and there is nothing to learn from trying them. That one is
        // something the user can act on, so it is the banner.
        if (errorCode(err) === 'ffmpeg_unavailable') {
          error = errorMessage(err);
          return true;
        }
        // A clip with no thumbnail is a missing picture, not a broken library: it keeps the
        // placeholder, and the pass says so once at the end instead of raising a banner per
        // clip, each replacing the last (and any recorder failure that was on screen). The
        // command's own failure is already in the log.
        if (!clips.some((row) => row.id === clip.id && row.createdAtMs === clip.createdAtMs)) continue;
        thumbnailFailures.add(clip.id);
        failed += 1;
      }
    }
    if (failed > 0) {
      notice =
        failed === 1
          ? 'One clip has no thumbnail: its file may be missing or damaged.'
          : `${failed} clips have no thumbnail: their files may be missing or damaged.`;
    }
    return false;
  }

  /**
   * Read the recorder's status. Never blocks the recording loop, and never throws into the
   * user's face: a failed poll is reported once through the banner and the readout keeps
   * the last values it had.
   *
   * One thing here is not just a readout: `clips` is the engine's own count of clips written
   * this session, and a *hotkey* press moves it without this window being involved at all.
   * When it grows, the clip that was just taken is in the index, so the list is refreshed —
   * otherwise a clip saved from the keyboard (or from the tray) would not appear until the
   * user happened to toggle something else.
   *
   * The other thing that moves without this window is whether a recording exists at all. A
   * start inserts a session row and a stop (the tray's, or a watched game exiting) finalises
   * it with its length and file, so when `running` flips, or the matched game changes, the
   * library is read again: otherwise the Sessions list keeps showing a finished session as
   * still recording (where extraction says "Stop it first" and delete is refused) and the
   * storage totals stay as they were, until some unrelated action refreshes them.
   */
  async function refreshRecording() {
    try {
      const next = await source.recordingStatus();
      const grew = recording !== null && next.clips > recording.clips;
      const changed =
        recording !== null &&
        (next.running !== recording.running || next.matched_game !== recording.matched_game ||
          next.active_session?.[0] !== recording.active_session?.[0] ||
          next.active_session?.[1] !== recording.active_session?.[1]);
      recording = next;
      if (grew || changed) {
        await refresh();
        void loadThumbnails();
        // A session that is open was opened as it was: a stop gives it its length and its
        // matches, and the markers recorded since it was selected.
        if (changed && view.kind === 'session') void loadSessionMarkers(view.id);
      }
    } catch (err) {
      error = errorMessage(err);
    }
  }

  async function refreshApp() {
    try {
      app = await source.appStatus();
    } catch (err) {
      error = errorMessage(err);
    }
  }

  async function refreshHealth() {
    try {
      health = await source.health();
    } catch {
      // The IPC layer already logs a failed poll once. Keep the last reading.
    }
  }

  async function refreshGsiTargets() {
    try {
      gsiTargets = await source.gsiTargets();
    } catch (err) {
      error = errorMessage(err);
    }
  }

  /** A failed listing leaves the pickers on "Windows default", which always works. */
  async function refreshAudioDevices() {
    try {
      audioDevices = await source.listAudioDevices();
    } catch {
      // IPC logs the failure. A second log command would also reject when IPC is down.
    }
  }

  async function installGsi(game: GsiGame) {
    busyCount += 1;
    try {
      const outcome = await source.installGsiCfg(game);
      const label = gsiTargets.find((t) => t.game === game)?.label ?? game;
      notice = describeGsiInstall(outcome, label);
      await refreshGsiTargets();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  async function refreshSettings() {
    try {
      settings = await source.getSettings();
    } catch (err) {
      error = errorMessage(err);
    }
  }

  async function startRecording() {
    recordingBusy = true;
    try {
      recording = await source.startRecording();
      notice = recording.running
        ? 'Recording started. Press Save clip to keep a highlight.'
        : 'Watching for a game or match to start.';
      // The start inserted the session row; the list should show it as it is now.
      await refresh();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      recordingBusy = false;
    }
  }

  async function startScreenRecording(desktopAudio: boolean) {
    if (!settings || !recording || recording.running || recording.watching_games || recordingBusy || transfer) return;
    recordingBusy = true;
    try {
      recording = await source.startScreenRecording(desktopAudio);
      notice = desktopAudio
        ? 'Recording the full session with all desktop sound. Microphone off.'
        : 'Recording the full session without sound.';
      await refresh();
    } catch (err) {
      error = errorMessage(err);
      await refreshRecording();
    } finally {
      recordingBusy = false;
    }
  }

  async function stopRecording() {
    recordingBusy = true;
    try {
      const watching = recording?.watching_games && !recording.running;
      recording = await source.stopRecording();
      notice = watching ? 'Stopped watching for games.' : 'Recording stopped.';
      // The stop finalised the session (its end, its length, its file) and the library's totals.
      await refresh();
      if (view.kind === 'session') await loadSessionMarkers(view.id);
    } catch (err) {
      error = errorMessage(err);
      // The stop may have failed *after* the recorder went away, so the readout is
      // refreshed either way rather than left claiming a recording that is not running.
      await refreshRecording();
    } finally {
      recordingBusy = false;
    }
  }

  /**
   * Take a clip now.
   *
   * This is the one command that takes real time: the engine waits for the post-roll to be
   * on disk (seconds) before it splices, so the button stays held while it runs. The clip
   * is written into the clips directory this window lists, which is why the list is
   * refreshed straight afterwards.
   */
  async function saveClip() {
    recordingBusy = true;
    try {
      const clip = await source.clipNow();
      notice = describeRecordedClip(clip);
      await refresh();
      void loadThumbnails();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      recordingBusy = false;
    }
  }

  async function toggleFavourite(id: number, createdAtMs: number, favourite: boolean) {
    busyCount += 1;
    try {
      await source.setFavourite(id, createdAtMs, favourite);
      notice = favourite
        ? 'Favourite: protected from both storage rules.'
        : 'No longer a favourite: the storage policy may delete this clip.';
      await refresh();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  async function runClipAction(action: () => Promise<unknown>, done: string) {
    busyCount += 1;
    try {
      await action();
      notice = done;
      await refresh();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  const renameClip = (clip: ClipView, title: string) =>
    runClipAction(
      () => source.setClipTitle(clip.id, clip.createdAtMs, title),
      title.trim() === '' ? 'Title cleared: showing the file name.' : 'Clip renamed.',
    );

  const setClipTags = (clip: ClipView, tags: string[]) =>
    runClipAction(() => source.setClipTags(clip.id, clip.createdAtMs, tags), 'Tags updated.');

  // The OS actions change nothing in the library, so they neither hold the controls nor
  // refresh; a failure is shown like any other command's.
  async function osAction(action: () => Promise<unknown>, done: string | null) {
    try {
      await action();
      if (done !== null) notice = done;
    } catch (err) {
      error = errorMessage(err);
    }
  }

  async function deleteClip(id: number, createdAtMs: number, name: string) {
    busyCount += 1;
    try {
      const outcome = await source.deleteClip(id, createdAtMs);
      notice = describeDelete(outcome, name);
      if (outcome.row_deleted) {
        // The cached thumbnail went with the clip; drop it so a later row cannot show a
        // picture of something that is no longer there.
        const { [id]: _dropped, ...rest } = thumbnails;
        thumbnails = rest;
      }
      await refresh();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  /**
   * Remove the index rows whose files are gone, after the Storage panel's confirmation.
   *
   * The one command that rewrites the index from the filesystem's evidence, which is why it is
   * user-confirmed and never automatic: a network directory that is merely offline looks the same
   * as a library whose files were deleted, and the backend refuses in that case instead of
   * emptying the index.
   */
  async function pruneMissing() {
    busyCount += 1;
    try {
      const outcome = await source.pruneMissing();
      notice = describePrune(outcome);
      await refresh();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  async function transferLibrary(operation: TransferOperation | MissingRecording) {
    if (busy || transfer || !recording || recording.running || recording.watching_games || recordingBusy) return;
    busyCount += 1;
    const id = nextJobId();
    transfer = { id, operation: typeof operation === 'string' ? operation : 'reconnect', written: 0, total: 0, cancelling: false };
    const progress = ([written, total]: [number, number]) => {
      if (transfer?.id !== id) return;
      transfer.written = written;
      transfer.total = total;
    };
    try {
      if (typeof operation !== 'string') {
        if (await source.reconnectRecording(operation, id, progress)) {
          await refresh();
          void loadThumbnails();
          notice = 'Reconnected ' + operation.name + '. The selected original is unchanged.';
          return true;
        }
        return false;
      }
      const result = await source.transferLibrary(operation, id, progress);
      if (!result) return;
      if (operation === 'restore') {
        chooseScope('all');
        await refresh();
        void loadThumbnails();
      }
      const { summary, folder } = result;
      const label = folder ? 'Backup saved in ' + folder : 'Library restored';
      notice = label + ' · ' + formatBytes(summary.bytes) + ' · ' + summary.clips + ' clips · '
        + summary.screenshots + ' screenshots · ' + summary.session_files + ' session videos.';
    } catch (e) {
      error = errorMessage(e);
    } finally { transfer = null; busyCount = Math.max(0, busyCount - 1); }
  }

  async function cancelTransfer() {
    const current = transfer;
    if (!current || current.cancelling) return;
    current.cancelling = true;
    try { await source.cancelTransfer(current.id); }
    catch (e) {
      current.cancelling = false;
      error = errorMessage(e);
    }
  }

  async function importClip() {
    if (busy || transfer) return;
    const id = nextJobId();
    transfer = { id, operation: 'import', written: 0, total: 0, cancelling: false };
    try {
      const row = await source.importClip(id);
      if (!row) return;
      await refresh();
      void loadThumbnails();
      notice = 'Imported ' + (row.title || basename(row.path)) + '. The original file is unchanged.';
    } catch (e) {
      error = errorMessage(e);
    } finally { transfer = null; }
  }

  function chooseScope(scope: string) {
    libraryScope = scope;
    filter = NO_FILTER;
    combineIds = [];
  }

  const setTrashed = (id: number, createdAtMs: number, trashed: boolean) => runClipAction(
    () => source.setClipTrashed(id, createdAtMs, trashed),
    trashed ? 'Moved to Recently deleted. Restore it from the Library view menu.' : 'Restored to the library.',
  );

  function updateCollection(name: string, add: boolean) {
    const sources = picked.map((clip): [number, number] => [clip.id, clip.createdAtMs]);
    return runClipAction(async () => {
      await source.updateCollection(sources, name, add);
      combineIds = [];
    }, (add ? 'Added to ' : 'Removed from ') + name + '.');
  }

  async function protectProjectClips(references: ClipView[]) {
    busyCount += 1;
    try {
      await source.protectProjectSources(references.map((clip) => [clip.id, clip.createdAtMs]));
      await refresh();
    } finally { busyCount = Math.max(0, busyCount - 1); }
  }

  function goTo(rail: RailView) {
    function leave() {
      editing = false;
      view = navigate(view, rail);
    }
    if (editor) editor.requestLeave(leave);
    else leave();
  }

  async function assembleSequence(cuts: SequenceCut[], framing?: SequenceFraming) {
    if (busy) return;
    if (framing && transfer) {
      error = 'Finish the current library operation before rendering.';
      return;
    }
    busyCount += 1;
    const job = framing ? nextJobId() : null;
    if (job !== null) transfer = { id: job, operation: 'render', written: 0, total: 0, cancelling: false };
    try {
      const written = framing && job !== null
        ? await source.renderSequence(cuts, framing, job)
        : await source.assembleSequence(cuts);
      if (!written) {
        notice = 'Render cancelled. Your edits are still open.';
        return;
      }
      editing = false;
      combineIds = [];
      await refresh();
      view = openClip(written.id);
      notice = 'Saved a new sequence. The originals are unchanged.';
      void loadThumbnails();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      if (job !== null && transfer?.id === job) transfer = null;
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  /** Tick or untick an item for organizing or editing. */
  function toggleCombine(id: number) {
    combineIds = combineIds.includes(id)
      ? combineIds.filter((other) => other !== id)
      : [...combineIds, id];
  }

  /**
   * Take a screenshot of the configured capture target.
   *
   * One frame, saved as a PNG in the library. It does not need a recording to be running — that is
   * most of the time it is useful — and the backend holds the controls while it waits for the
   * display to present.
   */
  async function screenshotNow() {
    busyCount += 1;
    try {
      const clip = await source.screenshotNow();
      notice = `Screenshot saved as ${basename(clip.path)}.`;
      await refresh();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  /**
   * Combine the ticked clips into one, losslessly.
   *
   * The backend refuses fewer than two, a file that is gone, and clips that do not share a stream
   * layout; those refusals arrive as the banner rather than as a file nobody can play. On success
   * the new clip is opened, which is the only thing the user has to see.
   */
  async function combineClips() {
    if (combineIds.length < 2 || picked.some((item) => item.isScreenshot)) return;
    busyCount += 1;
    try {
      const written = await source.combineClips(picked.map((clip) => [clip.id, clip.createdAtMs]));
      notice = describeCombine(combineIds.length, written);
      combineIds = [];
      await refresh();
      view = openClip(written.id);
      void loadThumbnails();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  async function exportClip(
    id: number, createdAtMs: number, preset: string, audio?: ExportAudioMix, video?: ExportVideoEdits,
  ) {
    busyCount += 1;
    try {
      const outcome = await source.exportClip(id, createdAtMs, preset, audio, video);
      notice = describeExport(outcome);
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  async function trimClip(clip: ClipView, range: TrimRange) {
    busyCount += 1;
    try {
      const written = await source.trimClip(clip.id, clip.createdAtMs, range.startMs, range.endMs);
      notice = describeTrim(range, written);
      await refresh();
      // Show the clip that was just made, and fetch its thumbnail.
      view = openClip(written.id);
      void loadThumbnails();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  function clipName(id: number): string {
    return clips.find((clip) => clip.id === id)?.displayName ?? `clip #${id}`;
  }

  /**
   * Save edited settings.
   *
   * The outcome carries the settings read back after the write, so the panel
   * refreshes from it; the library is refreshed too, because a clips-directory move
   * changes what the storage panel reports.
   */
  async function updateSettings(update: SettingsUpdate) {
    busyCount += 1;
    try {
      const outcome = await source.updateSettings(update);
      notice = describeSettingsUpdate(outcome);
      await refresh();
      await refreshSettings();
      return true;
    } catch (err) {
      error = errorMessage(err);
      return false;
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  /**
   * Open a session in the sessions view's detail pane.
   *
   * The markers are read here rather than with the list, because they are per session and
   * nothing draws them until one is selected. An empty list is a real answer; a failure is
   * reported and the timeline simply has no markers, which is the same thing the user would
   * see for an untagged session.
   */
  async function selectSession(id: number) {
    view = openSession(id);
    sessionEvents = [];
    sessionMatches = [];
    await loadSessionMarkers(id);
  }

  /**
   * Read a session's markers and its matches, and show them if that session is still the one
   * on screen when they arrive.
   *
   * Both are fetched together and assigned together, under a token like `refresh`'s: the
   * answers for a session the user has already clicked away from are dropped, and so is their
   * failure, rather than drawing the previous session's markers on the new one's timeline.
   */
  async function loadSessionMarkers(id: number) {
    const token = ++sessionSeq;
    try {
      const [events, matches] = await Promise.all([
        source.sessionEvents(id),
        source.sessionMatches(id),
      ]);
      if (token !== sessionSeq || selectedSessionId !== id) return;
      sessionEvents = events;
      sessionMatches = matches;
    } catch (err) {
      if (token !== sessionSeq || selectedSessionId !== id) return;
      error = errorMessage(err);
    }
  }

  async function extractClip(range: TrimRange) {
    const session = selectedSession;
    if (session === null) return;
    busyCount += 1;
    try {
      const written = await source.extractClip(session.id, session.startedAtMs, range.startMs, range.endMs);
      notice = describeExtraction(session.title, written);
      await refresh();
      void loadThumbnails();
      // Deliberately stays on the session: extracting several clips from one game is the
      // ordinary thing to do, and the notice names the clip that was just cut.
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  async function extractHighlights(index: number | null, kinds: string[], before: number, after: number) {
    const session = selectedSession;
    if (session === null || busy) return;
    busyCount += 1;
    try {
      const written = await source.extractHighlights(session.id, session.startedAtMs, index, kinds, before, after);
      notice = `Saved highlight reel #${written.id} in the library.`;
      await refresh();
      void loadThumbnails();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  async function extractMatch(index: number) {
    const session = selectedSession;
    if (session === null) return;
    busyCount += 1;
    try {
      const written = await source.extractMatch(session.id, session.startedAtMs, index);
      notice = describeExtraction(session.title, written);
      await refresh();
      void loadThumbnails();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  async function toggleSessionFavourite(id: number, startedAtMs: number, favourite: boolean) {
    busyCount += 1;
    try {
      await source.setSessionFavourite(id, startedAtMs, favourite);
      notice = favourite
        ? 'Favourite: this session is protected from both retention rules.'
        : 'No longer a favourite: the retention rules may delete this session.';
      await refresh();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  async function deleteSession(id: number, startedAtMs: number) {
    const title = sessions.find((s) => s.id === id && s.startedAtMs === startedAtMs)?.title ?? `session #${id}`;
    busyCount += 1;
    try {
      const outcome = await source.deleteSession(id, startedAtMs);
      notice = describeSessionDelete(outcome, title);
      await refresh();
    } catch (err) {
      // A session that is still recording is refused by the Rust side; the message says so,
      // and the row stays where it was.
      error = errorMessage(err);
    } finally {
      busyCount = Math.max(0, busyCount - 1);
    }
  }

  /** Esc / Alt+Left leave a clip page, unless the key belongs to a field or a menu. */
  function onKeydown(event: KeyboardEvent) {
    if (event.defaultPrevented || (!editing && !canGoBack(view))) return;
    const escape = event.key === 'Escape';
    const altLeft = event.key === 'ArrowLeft' && event.altKey;
    if (!escape && !altLeft) return;
    const target = event.target;
    if (target instanceof HTMLElement && target.closest('input, textarea, select, [contenteditable]')) return;
    event.preventDefault();
    if (editing) { editor?.requestLeave(() => (editing = false)); return; }
    view = back(view);
  }

  // A whole match can start and finish while the tray has suspended all polls.
  // Refresh once when shown even when the visible recorder counters are unchanged.
  let suspended = false;
  function resumeReview() {
    if (!suspended) return;
    suspended = false;
    void refresh().then(() => {
      void loadThumbnails();
      if (view.kind === 'session') void loadSessionMarkers(view.id);
    });
  }

  onMount(() => {
    suspended = document.hidden;
    // Thumbnails are requested per clip, so they must wait for the list to arrive — which
    // is why this is one sequential step rather than three independent ones.
    void (async () => {
      await refresh();
      void loadThumbnails();
    })();
    // Read once: a chord cannot change while the process runs (it is registered at startup),
    // and neither can the path the config came from.
    void refreshApp();
    // The settings panel's values; re-read after every apply, which returns them anyway.
    void refreshSettings();
    void refreshGsiTargets();
    void refreshAudioDevices();
    // The recorder's counters and the health page are independent of the library, and are read
    // from here on: once now, then on their intervals, never two of the same at once and not at
    // all while the window is hidden to the tray.
    return startPolling([
      { run: refreshRecording, everyMs: RECORDING_POLL_MS },
      { run: refreshHealth, everyMs: HEALTH_POLL_MS },
    ]);
  });
</script>

<svelte:window onkeydown={onKeydown} onfocus={resumeReview} />
<svelte:document onvisibilitychange={() => {
  if (document.hidden) suspended = true;
  else resumeReview();
}} />

<div class="shell">
  <NavRail
    active={railOf(view)}
    healthAttention={healthBadge(health)}
    onNavigate={goTo}
  />

  <div class="content">
    <RecorderBar
      {source}
      status={recording}
      autoRecordEnabled={settings?.auto_record ?? false}
      {app}
      busy={recordingBusy || transfer?.operation === 'backup' || transfer?.operation === 'restore' || transfer?.operation === 'reconnect'}
      {settings}
      onStartScreen={startScreenRecording}
      onStart={startRecording}
      onStop={stopRecording}
      onClip={saveClip}
      onScreenshot={screenshotNow}
      onOpenHealth={() => goTo('health')}
    />

    {#if transfer}
      <section class="transfer" aria-label="Library transfer">
        {#if transfer.operation === 'render'}
          <strong>Rendering sequence</strong>
          <progress aria-label="Rendering MP4"></progress>
        {:else if importing}
          <strong>Importing MP4</strong>
          <progress aria-label="Checking video"></progress>
        {:else}
          <strong>{transfer.operation === 'backup' ? 'Backing up' : transfer.operation === 'reconnect' ? 'Reconnecting file' : 'Restoring library'}</strong>
          <progress max={Math.max(1, transfer.total)} value={transfer.total ? transfer.written : undefined}
            aria-label="Bytes copied"></progress>
          <span class="num muted">{transfer.total ? formatBytes(transfer.written) + ' / ' + formatBytes(transfer.total) : 'Preparing…'}</span>
        {/if}
        <button type="button" class="ghost" disabled={transfer.cancelling} onclick={cancelTransfer}>
          {transfer.cancelling ? 'Cancelling…' : transfer.operation === 'render' ? 'Cancel render' : importing ? 'Cancel import' : 'Cancel transfer'}
        </button>
      </section>
    {/if}

    <AutomaticReview
      {source} {sessions}
      ready={loaded && recording !== null && !recordingBusy && !busy && !transfer}
      status={recording}
      recording={recording?.running ?? false}
      onChanged={(id, reel) => {
        if (selectedSessionId === id) void loadSessionMarkers(id);
        if (reel) void refresh().then(loadThumbnails);
      }}
      onNotice={(text) => (notice = text)}
    />

    <main class="view">
      {#if view.kind === 'library'}
        <section class="library" data-region="library">
          {#if editing}
            <SequenceEditor bind:this={editor} clips={picked} library={items} {busy}
              onProtect={protectProjectClips} onSave={assembleSequence} onCancel={() => (editing = false)} />
          {:else}
            <div class="view-head">
              <h2>Library</h2>
              <span class="muted count">{visibleClips.length} {visibleClips.length === 1 ? 'item' : 'items'}</span>
              <button type="button" class="ghost" disabled={busy || importing}
                title="Copy a local H.264 MP4 with up to one AAC track. Up to 4 GiB and two hours."
                onclick={importClip}>{importing ? 'Checking MP4…' : 'Import MP4'}</button>
              {#if hasProjects()}
                <button type="button" class="ghost" disabled={busy}
                  onclick={() => { combineIds = []; editing = true; }}>Projects</button>
              {/if}
            </div>
            <ClipFilterBar
              {filter}
              games={gameOptions(scopedClips)}
              tags={tagOptions(scopedClips)}
              {collections}
              scope={libraryScope}
              deleted={deletedClips.length}
              onScope={chooseScope}
              onChange={(next) => (filter = next)}
            />
            {#if libraryScope === 'deleted'}
              <p class="library-note muted">
                Files stay on disk until you delete them permanently or storage cleanup removes them.
                Favourites remain protected from cleanup.
              </p>
            {:else if picked.length}
              <LibrarySelection selected={picked} {collections} {busy} onCombine={combineClips}
                onEdit={() => (editing = true)} onClear={() => (combineIds = [])}
                onCollection={updateCollection} />
            {/if}
            <div class="grid" data-region="clip-grid">
              {#key libraryScope}
                <ClipList
                  clips={visibleClips}
                  filtering={isFiltering(filter) || libraryScope !== 'all' || deletedClips.length > 0}
                  {thumbnails}
                  {selectedId}
                  {busy}
                  onSelect={(id) => (view = openClip(id))}
                  onFavourite={toggleFavourite}
                  onDelete={(id, stamp) => libraryScope === 'deleted' ? deleteClip(id, stamp, clipName(id)) : setTrashed(id, stamp, true)}
                  onRestore={(id, stamp) => setTrashed(id, stamp, false)}
                  onCopy={(id, stamp) =>
                    osAction(() => source.copyClipToClipboard(id, stamp), 'Clip file copied to the clipboard.')}
                  onReveal={(id, stamp) => osAction(() => source.revealClip(id, stamp), null)}
                  onDragOut={(id, stamp) => osAction(() => source.dragClipOut(id, stamp), null)}
                  {combineIds}
                  onToggleCombine={toggleCombine}
                  hotkey={app?.hotkey.chord ?? null}
                />
              {/key}
            </div>
          {/if}
        </section>
      {:else if view.kind === 'clip'}
        <section class="page" data-region="clip-page">
          <div class="crumbs">
            <button type="button" class="ghost back" onclick={() => (view = back(view))}>
              <Icon name="chevron-left" size={16} /> Library
            </button>
          </div>
          {#if selected !== null}
            {@const clip = selected}
            {#key clip.id + ':' + clip.createdAtMs}
              <ClipDetail
                clip={clip}
                {clips}
                {busy}
                onTrim={(range) => trimClip(clip, range)}
                onFavourite={(favourite) => toggleFavourite(clip.id, clip.createdAtMs, favourite)}
                onRename={(title) => renameClip(clip, title)}
                onTags={(tags) => setClipTags(clip, tags)}
                onCopy={() =>
                  osAction(() => source.copyClipToClipboard(clip.id, clip.createdAtMs), 'Clip file copied to the clipboard.')}
                onReveal={() => osAction(() => source.revealClip(clip.id, clip.createdAtMs), null)}
                onAudioLayout={(id) => source.clipAudioLayout(id, clip.createdAtMs)}
                onExport={(preset, audio, video) => exportClip(clip.id, clip.createdAtMs, preset, audio, video)}
              />
            {/key}
          {/if}
        </section>
      {:else if view.kind === 'sessions' || view.kind === 'session'}
        <section class="sessions" data-region="sessions">
          <div class="master" data-region="session-list">
            <div class="view-head">
              <h2>Sessions</h2>
              <span class="muted">{sessions.length} indexed</span>
            </div>
            <SessionList
              {sessions}
              selectedId={selectedSessionId}
              {busy}
              activeSession={recording?.running ? recording.active_session ?? null : null}
              onSelect={selectSession}
              onFavourite={toggleSessionFavourite}
              onDelete={deleteSession}
            />
          </div>
          <div class="detail" data-region="session-page">
            {#if selectedSession !== null}
              {@const session = selectedSession}
              {#key session.id + '-' + session.startedAtMs}
                <SessionDetail
                  {session}
                  {source}
                  onMarkersChanged={() => { if (selectedSessionId === session.id) void loadSessionMarkers(session.id); }}
                  events={sessionEvents}
                  matches={sessionMatches}
                  onExtractMatch={extractMatch}
                  onExtractHighlights={extractHighlights}
                  {busy}
                  onExtract={extractClip}
                  onFavourite={(favourite) => toggleSessionFavourite(session.id, session.startedAtMs, favourite)}
                  onDelete={() => deleteSession(session.id, session.startedAtMs)}
                />
              {/key}
            {:else if loaded}
              <div class="empty-state">
                <Icon name="list-video" size={32} />
                <p>Select a session to see its markers and cut a clip out of it.</p>
              </div>
            {/if}
          </div>
        </section>
      {:else if view.kind === 'storage'}
        <section class="page" data-region="storage">
          {#if stats !== null}
            <StoragePanel
              {stats}
              canTransfer={!!recording && !recording.running && !recording.watching_games && !recordingBusy && !importing}
              empty={!clips.length && !sessions.length && !stats.missing_count && !stats.missing_sessions}
              onTransfer={transferLibrary}
              onListMissing={() => source.listMissing()}
              onReconnect={transferLibrary}
              {busy}
              onPruneMissing={pruneMissing}
              onOpenDataDir={() => osAction(() => source.openDataDir(), null)}
            />
          {/if}
        </section>
      {:else if view.kind === 'health'}
        <section class="page" data-region="health">
          {#if health !== null}
            <HealthPanel {health} {source} />
          {/if}
        </section>
      {:else if view.kind === 'settings'}
        <section class="page" data-region="settings">
          {#if settings !== null}
            <SettingsPanel
              {source}
              {gsiTargets}
              {audioDevices}
              onRefreshAudioDevices={refreshAudioDevices}
              onInstallGsi={installGsi}
              {settings}
              {recording}
              busy={busy || importing}
              onApply={updateSettings}
              onEncoderSaved={refreshSettings}
              onChooseClipsDir={() => source.chooseClipsDir()}
              hotkeyInForce={app === null ? null : app.hotkey.installed ? app.hotkey.chord : null}
            />
          {/if}
        </section>
      {/if}
    </main>
    <Toasts
      {error}
      {notice}
      onDismissError={() => (error = null)}
      onDismissNotice={() => (notice = null)}
    />
  </div>
</div>

<style>
  .transfer {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-2);
    padding: var(--s-1) var(--s-4);
    border-bottom: 1px solid var(--border);
    font: var(--t-small);
  }
  .transfer progress { accent-color: var(--accent); }
  .library .view-head { flex-wrap: wrap; align-items: center; }
  .library .count { margin-right: auto; }
  .library-note {
    padding: 0 var(--s-5) var(--s-3);
    font: var(--t-small);
  }
  .back {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 0 8px 0 2px;
    font-size: 12px;
    color: var(--text-muted);
  }

</style>
