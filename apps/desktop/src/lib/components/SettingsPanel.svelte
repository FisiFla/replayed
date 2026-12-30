<script lang="ts">
  /**
   * The settings panel: what the recorder runs with, shown and edited in the window.
   *
   * Everything here persists to `config.toml` the moment it is applied — the file the
   * CLI reads too, so one edit means one thing to both front-ends. What applies *now*
   * versus on the next recording is the honest split the backend reports: the clips
   * directory moves future writes immediately (existing rows stay where their files
   * are), while fps, output size, mic and auto-record are baked in per recorder start.
   * The panel says which is which instead of pretending everything is live.
   */
  import type {
    AudioDevices,
    GsiGame,
    GsiTarget,
    RecordingStatus,
    SettingsDto,
    SettingsUpdate,
    WatchGame,
  } from '../types';
  import {
    HOTKEY_FIELDS,
    QUALITY_OPTIONS,
    automaticUpdate,
    automaticWarning,
    captureUpdate,
    defaultWatchName,
    eventGames,
    deviceOptions,
    hotkeyProblem,
    hotkeyUpdate,
    monitorIndex,
    sameWatchList,
    watchListProblem,
    type HotkeyDraft,
  } from '../settings';
  import { tauriIpc, errorMessage, type ClipSource } from '../ipc';
  import GameProfile from './GameProfile.svelte';
  import EncoderPanel from './EncoderPanel.svelte';
  import UpdaterPanel from './UpdaterPanel.svelte';
  import RecordingSetup from './RecordingSetup.svelte';

  interface Props {
    source?: ClipSource;
    /** `null` until the first read answers; the panel is hidden meanwhile. */
    settings: SettingsDto | null;
    /** The engine's live counters; `null` until the first poll answers. */
    recording: RecordingStatus | null;
    /** A command is in flight; the apply buttons are held while it is. */
    busy?: boolean;
    onApply: (update: SettingsUpdate) => void | Promise<boolean>;
    /**
     * Open the OS folder picker for the clips directory, through the backend.
     *
     * The backend runs the picker so that the directory it returns is one it has
     * approved for the asset-protocol read scope.
     */
    onChooseClipsDir: () => Promise<string>;
    /** The active microphones and outputs; empty lists leave only "Windows default". */
    audioDevices?: AudioDevices;
    /** Re-read the device list, so a device plugged in after launch shows up. */
    onRefreshAudioDevices?: () => void;
    /** The chord the running process really holds, or `null` when nothing is installed. */
    hotkeyInForce?: string | null;
    /** CS2 / Dota 2 as Steam has them; empty until the first detection answers. */
    gsiTargets?: GsiTarget[];
    /** Write that game's Game State Integration cfg into its detected folder. */
    onInstallGsi?: (game: GsiGame) => void;
    /** The encoder section wrote settings, some of which this panel shows: read them again. */
    onEncoderSaved?: () => void;
  }

  let {
    source = tauriIpc,
    settings,
    recording = null,
    busy = false,
    onApply,
    onChooseClipsDir,
    audioDevices = { inputs: [], outputs: [] },
    onRefreshAudioDevices = () => {},
    hotkeyInForce = null,
    gsiTargets = [],
    onInstallGsi = () => {},
    onEncoderSaved = () => {},
  }: Props = $props();

  const RESOLUTIONS = [
    { label: 'Native (capture size)', value: '' },
    { label: '1920 × 1080', value: '1920x1080' },
    { label: '1280 × 720', value: '1280x720' },
    { label: '960 × 540', value: '960x540' },
  ];

  /** Each Apply button saves only its own drafts. */
  let clipsDir = $state('');
  let fpsText = $state('60');
  let outputSize = $state('');
  let micEnabled = $state(false);
  let micForceMono = $state(false);
  let saveSession = $state(false);
  let autoRecord = $state(false);
  let watchOnLaunch = $state(false);
  let choosingGame = $state(false);
  let gamePickerError = $state('');
  let startWithSystem = $state(false);
  let clipNotifications = $state(true);
  let eventNotifications = $state(false);
  const hotkeys = $state<HotkeyDraft>({
    clip_hotkey: '', toggle_recording_hotkey: '', bookmark_hotkey: '', screenshot_hotkey: '',
  });
  let quality = $state('balanced');
  let monitorText = $state('0');
  let windowTitle = $state('');
  let micDevice = $state('');
  let outputDevice = $state('');
  let audioMode = $state<'app' | 'system' | 'off'>('app');
  let applicationAudio = $state('');
  /** The watch list draft: the entries the panel would write. */
  let watchGames = $state<WatchGame[]>([]);
  /** The add-an-entry fields; cleared after each add. */
  let newExe = $state('');
  let newName = $state('');
  let newSignal = $state('process');

  // Every save reloads all settings, including saves from the encoder panel.
  // Only resync a draft when its saved value changed. Compare watch contents
  // because each IPC read supplies fresh objects, even for an unchanged list.
  let previousSettings: SettingsDto | null = null;
  $effect(() => {
    const previous = previousSettings;
    previousSettings = settings;
    if (settings === null) return;
    if (previous?.clips_dir !== settings.clips_dir) clipsDir = settings.clips_dir;
    if (previous?.fps !== settings.fps) fpsText = String(settings.fps);
    if (previous?.output_size !== settings.output_size) outputSize = settings.output_size;
    if (previous?.mic_enabled !== settings.mic_enabled) micEnabled = settings.mic_enabled;
    if (previous?.mic_force_mono !== settings.mic_force_mono) micForceMono = settings.mic_force_mono;
    if (previous?.save_session !== settings.save_session) saveSession = settings.save_session;
    if (previous?.auto_record !== settings.auto_record) autoRecord = settings.auto_record;
    if (previous?.watch_on_launch !== settings.watch_on_launch) watchOnLaunch = settings.watch_on_launch;
    if (previous?.clip_notifications !== settings.clip_notifications) clipNotifications = settings.clip_notifications;
    if (previous?.event_notifications !== settings.event_notifications) eventNotifications = settings.event_notifications;
    if (previous?.start_with_system !== settings.start_with_system) startWithSystem = settings.start_with_system;
    for (const { key } of HOTKEY_FIELDS) {
      if (previous?.[key] !== settings[key]) hotkeys[key] = settings[key];
    }
    if (previous?.quality !== settings.quality) quality = settings.quality;
    if (previous?.capture_monitor !== settings.capture_monitor) monitorText = String(settings.capture_monitor);
    if (previous?.capture_window !== settings.capture_window) windowTitle = settings.capture_window;
    if (previous?.mic_device !== settings.mic_device) micDevice = settings.mic_device;
    if (previous?.game_audio !== settings.game_audio || previous?.audio_enabled !== settings.audio_enabled) {
      audioMode = settings.audio_enabled ? settings.game_audio : 'off';
    }
    if (previous?.output_device !== settings.output_device) outputDevice = settings.output_device;
    if (previous?.application_audio !== settings.application_audio) applicationAudio = settings.application_audio;
    if (!previous || !sameWatchList(previous.watch_games, settings.watch_games)) {
      watchGames = settings.watch_games.map((game) => ({ ...game }));
    }
  });

  const micOptions = $derived(deviceOptions(audioDevices.inputs, micDevice));
  const outputOptions = $derived(deviceOptions(audioDevices.outputs, outputDevice));

  const fps = $derived(/^\d+$/.test(fpsText.trim()) ? Number(fpsText.trim()) : null);
  const fpsValid = $derived(fps !== null && fps >= 1 && fps <= 240);
  const monitor = $derived(monitorIndex(monitorText));
  const appExe = $derived(applicationAudio.trim());
  const audioConflict = $derived(
    audioMode !== 'app' && appExe !== '' ? 'Clear the separate application or choose Game only.'
    : audioMode === 'off' && micEnabled ? 'Turn off the microphone to record video only.'
    : null,
  );
  const invalidApp = $derived(appExe !== '' &&
    (appExe.length > 255 || !/^[^\\/:*?"<>|]+\.exe$/i.test(appExe)));
  const recorderActive = $derived(recording !== null && (recording.running || recording.watching_games));
  /** The watch list's own validity, stated as the sentence to fix (or `null`). */
  const watchProblem = $derived(watchListProblem(watchGames));
  /** Automatic recording on, nothing kept: the parity-tier half the user would otherwise miss. */
  const availableGames = $derived(eventGames.filter((entry) => !watchGames.some((game) =>
    game.exe.split(/[\\/]/).at(-1)?.toLowerCase() === entry.exe.toLowerCase())));
  const automaticNote = $derived(watchGames.some((g) => !g.capture)
    ? automaticWarning({ autoRecord, saveSession }) : null);
  const shortcutProblem = $derived(hotkeyProblem(hotkeys));
  const isDefault = $derived(
    (key: string) => settings?.defaulted.includes(key) ?? false,
  );

  function applyLibrary() {
    onApply({ clips_dir: clipsDir });
  }

  /**
   * The native folder picker, run by the backend.
   *
   * The backend runs it rather than the window so that the folder it returns is one it
   * has *approved*: only a directory the user picked in the OS dialog is added to the
   * asset-protocol read scope, so a path typed into the panel cannot widen what the
   * webview may read. Cancelling — or running somewhere with no Tauri runtime, like the
   * screenshot harness — resolves to no directory, and the draft is left alone rather
   * than cleared.
   */
  let browsing = $state(false);

  async function browseClipsDir() {
    if (browsing) return;
    browsing = true;
    try {
      // `Promise.resolve().then(...)` rather than a bare call: a picker that is missing or
      // throws synchronously is still a "no directory" to this panel, and a bare call would
      // let that throw escape as an uncaught page error instead.
      const selected = await Promise.resolve()
        .then(() => onChooseClipsDir())
        .catch(() => null);
      if (typeof selected === 'string') clipsDir = selected;
    } finally {
      browsing = false;
    }
  }

  function applyCapture() {
    if (!fpsValid || fps === null) return;
    if (monitor === null || settings === null || invalidApp || audioConflict) return;
    onApply(
      captureUpdate(settings, {
        fps,
        outputSize,
        micEnabled,
        micForceMono,
        quality,
        monitor,
        window: windowTitle,
        micDevice,
        outputDevice,
        audioMode,
        applicationAudio,
      }),
    );
  }

  /**
   * Apply the automatic-recording section: the two toggles and the watch list, as one feature.
   *
   * Only the differences go to the backend (`automaticUpdate`), so re-applying an untouched
   * section writes nothing and reports nothing as saved.
   */
  /**
   * Apply the start-with-Windows switch.
   *
   * The file is the switch (the shell re-syncs the registry from it on every launch); applying
   * also asks Windows now, and the notice reports what it said — including on a platform that
   * has no such mechanism, where the checkbox still persists what the file should say.
   */
  function applyStartup() {
    onApply({ start_with_system: startWithSystem });
  }

  function applyHotkeys() {
    if (!settings || shortcutProblem) return;
    onApply(hotkeyUpdate(settings, hotkeys));
  }

  function applyAutomatic() {
    if (settings === null || watchProblem !== null) return;
    const changes = automaticUpdate(settings, { autoRecord, saveSession, watch: watchGames });
    const arm = autoRecord && watchOnLaunch;
    if (settings.watch_on_launch !== arm) changes.watch_on_launch = arm;
    onApply(changes);
  }

  async function chooseGame() {
    if (busy || choosingGame) return;
    choosingGame = true;
    gamePickerError = '';
    try {
      const file = await source.chooseGameExe();
      if (file) newExe = file;
    } catch (e) {
      gamePickerError = errorMessage(e);
    } finally {
      choosingGame = false;
    }
  }

  /**
   * Add the typed game to the draft list.
   *
   * The executable is the identity, so it is reduced to its file name (a pasted full path is
   * accepted) and the name falls back to the executable's stem when the field is empty. The
   * signal defaults to the process list; only a Riot title that publishes the Live Client Data
   * API is detectable the other way.
   */
  function addWatchGame() {
    const exeText = newExe.trim();
    if (exeText === '') return;
    const file = exeText.split(/[\\/]/).pop() ?? exeText;
    watchGames = [
      ...watchGames,
      {
        name: newName.trim() === '' ? defaultWatchName(file) : newName.trim(),
        exe: file,
        signal: newSignal,
      },
    ];
    newExe = '';
    newName = '';
    newSignal = 'process';
  }

  function removeWatchGame(index: number) {
    watchGames = watchGames.filter((_, i) => i !== index);
  }

  /** The sections the sub-nav jumps between; the ids are local to this panel. */
  const SECTIONS = [
    { id: 'settings-library', label: 'Library' },
    { id: 'settings-startup', label: 'Startup' },
    { id: 'settings-hotkey', label: 'Hotkeys' },
    { id: 'settings-capture', label: 'Capture' },
    { id: 'settings-encoder', label: 'Encoder' },
    { id: 'settings-automatic', label: 'Automatic recording' },
    { id: 'settings-games', label: 'Game integrations' },
    { id: 'settings-notifications', label: 'Notifications' },
    { id: 'settings-setup', label: 'Settings backup' },
    { id: 'settings-updates', label: 'Updates' },
  ];
  let activeSection = $state('settings-library');

  let subnav = $state<HTMLElement>();
  let jumpPosition = -1;

  function jumpTo(id: string) {
    activeSection = id;
    document.getElementById(id)?.scrollIntoView({ block: 'start' });
    // The last sections share the same clamped scroll position. Keep the
    // requested button selected until the user actually scrolls away.
    jumpPosition = subnav?.closest('.page')?.scrollTop ?? -1;
  }

  $effect(() => {
    if (settings === null) return;
    const page = subnav?.closest('.page');
    if (!page) return;
    function followScroll() {
      if (!page || page.scrollTop === jumpPosition) return;
      jumpPosition = -1;
      const top = page.getBoundingClientRect().top + 16;
      const atEnd = page.scrollTop + page.clientHeight >= page.scrollHeight - 1;
      activeSection = (atEnd ? SECTIONS.at(-1) : SECTIONS.find((section) => {
        const element = document.getElementById(section.id);
        return element && element.getBoundingClientRect().bottom > top;
      }))?.id ?? 'settings-library';
    }
    page.addEventListener('scroll', followScroll);
    return () => page.removeEventListener('scroll', followScroll);
  });
</script>

<section class="panel settings">
  <header class="head">
    <h2>Settings</h2>
  </header>

  {#if settings !== null}
    <div class="layout">
    <nav bind:this={subnav} class="subnav" aria-label="Settings sections">
      {#each SECTIONS as section (section.id)}
        <button
          type="button"
          class="ghost"
          aria-current={activeSection === section.id ? 'true' : undefined}
          onclick={() => jumpTo(section.id)}
        >
          {section.label}
        </button>
      {/each}
    </nav>

    <div class="sections">
    {#if !settings.config_exists}
      <p class="muted footnote">
        No config.toml yet — showing the example values. Saving writes the file.
      </p>
    {/if}

    <div class="group" id="settings-library">
      <h3>Library</h3>
      <label class="field">
        <span>Clips directory {#if isDefault('storage.clips_dir')}<span class="muted">(default)</span>{/if}</span>
        <span class="dir-row">
          <input
            type="text"
            value={clipsDir}
            oninput={(event) => (clipsDir = event.currentTarget.value)}
            disabled={busy}
            spellcheck={false}
          />
          <button type="button" onclick={browseClipsDir} disabled={busy || browsing}>Browse</button>
        </span>
      </label>
      <p class="muted footnote">
        Leave blank to use the default. Confirm a new folder in the system picker.
        {#if recorderActive}Stop recording or watching and start again to use the new folder.{/if}
      </p>
      <button type="button" onclick={applyLibrary} disabled={busy}>Apply library</button>
    </div>

    <div class="group" id="settings-startup">
      <h3>Startup</h3>
      <label class="check">
        <input
          type="checkbox"
          checked={startWithSystem}
          onchange={(event) => (startWithSystem = event.currentTarget.checked)}
          disabled={busy}
        />
        <span>
          Start with Windows
          {#if isDefault('app.start_with_system')}<span class="muted">(default)</span>{/if}
        </span>
      </label>
      <p class="muted footnote">
        Writes a per-user entry under the Windows Run key — no elevation, and nothing else in
        that key is touched. The file is the only switch: the next launch re-syncs the entry from
        it either way. Off Windows the setting is saved and nothing is registered.
      </p>
      <button type="button" onclick={applyStartup} disabled={busy}>Apply startup</button>
    </div>

    <div class="group" id="settings-hotkey">
      <h3>Global hotkeys</h3>
      <p class="muted footnote" id="hotkey-help">
        Type a shortcut like Ctrl+F8. Save clip needs a hotkey. Leave any other field blank to disable it.
      </p>
      <div class="row hotkeys">
        {#each HOTKEY_FIELDS as { key, label } (key)}
          <label class="field">
            <span>{label} {#if key === 'clip_hotkey' && isDefault('hotkeys.clip')}<span class="muted">(default)</span>{/if}</span>
            <input
              type="text"
              bind:value={hotkeys[key]}
              placeholder={key === 'clip_hotkey' ? 'Ctrl+F8' : 'Off'}
              aria-describedby={shortcutProblem ? 'hotkey-help hotkey-error' : 'hotkey-help'}
              required={key === 'clip_hotkey'}
              disabled={busy}
            />
          </label>
        {/each}
      </div>
      <p class="muted footnote">
        {#if hotkeyInForce}
          The current clip hotkey is <kbd>{hotkeyInForce}</kbd>.
        {:else}
          No clip hotkey is active.
        {/if}
        Replayed checks availability on Windows before saving. Quit and reopen replayed to apply changes.
      </p>
      {#if shortcutProblem !== null}
        <p class="invalid" id="hotkey-error" role="status">{shortcutProblem}</p>
      {/if}
      <button type="button" onclick={applyHotkeys} disabled={busy || shortcutProblem !== null}>
        Apply hotkeys
      </button>
    </div>

    <div class="group" id="settings-capture">
      <h3>Capture</h3>
      <div class="row">
        <label class="field">
          <span>Framerate {#if isDefault('encode.fps')}<span class="muted">(default)</span>{/if}</span>
          <input
            type="number"
            min="1"
            max="240"
            value={fpsText}
            oninput={(event) => (fpsText = event.currentTarget.value)}
            disabled={busy}
          />
        </label>
        <label class="field">
          <span>Resolution {#if isDefault('encode.output_size')}<span class="muted">(default)</span>{/if}</span>
          <select
            value={outputSize}
            onchange={(event) => (outputSize = event.currentTarget.value)}
            disabled={busy}
          >
            {#each RESOLUTIONS as option (option.value)}
              <option value={option.value}>{option.label}</option>
            {/each}
          </select>
        </label>
      </div>
      {#if !fpsValid}
        <p class="invalid">Framerate must be 1–240.</p>
      {/if}
      <label class="field">
        <span>Quality {#if isDefault('encode.bitrate_kbps')}<span class="muted">(default)</span>{/if}</span>
        <select
          value={quality}
          onchange={(event) => (quality = event.currentTarget.value)}
          disabled={busy}
        >
          {#if settings.quality === 'custom'}
            <option value="custom">Custom ({settings.bitrate_kbps} kbit/s)</option>
          {/if}
          {#each QUALITY_OPTIONS as option (option.value)}
            <option value={option.value}>{option.label}</option>
          {/each}
        </select>
      </label>
      <div class="row">
        <label class="field">
          <span>Monitor {#if isDefault('capture.monitor')}<span class="muted">(default)</span>{/if}</span>
          <input
            type="number"
            min="0"
            value={monitorText}
            oninput={(event) => (monitorText = event.currentTarget.value)}
            disabled={busy}
          />
        </label>
        <label class="field">
          <span>Window title {#if isDefault('capture.window')}<span class="muted">(default)</span>{/if}</span>
          <input
            type="text"
            value={windowTitle}
            oninput={(event) => (windowTitle = event.currentTarget.value)}
            placeholder="Whole monitor"
            disabled={busy}
            spellcheck={false}
          />
        </label>
      </div>
      {#if monitor === null}
        <p class="invalid">Monitor must be a number from 0 (the primary monitor).</p>
      {/if}
      <p class="muted footnote">
        Monitor 0 is the primary. A window title records that window instead; no match refuses to
        start. Windows only.
      </p>
      <label class="field">
        <span>Recording audio</span>
        <select bind:value={audioMode} disabled={busy} aria-describedby="audio-mode-help">
          <option value="app">Game only</option>
          <option value="system">All desktop sound</option>
          <option value="off">Video only</option>
        </select>
      </label>
      <p class="muted footnote" id="audio-mode-help">
        {#if audioMode === 'app'}
          Captures a watched game and its child processes. If the game is missing, its track stays silent.
          Requires Windows build 20348 or later.
        {:else if audioMode === 'system'}
          Everything playing on the selected output will be recorded, including calls and notifications.
        {:else}
          No sound will be recorded.
        {/if}
      </p>
      <label class="check">
        <input
          type="checkbox"
          checked={micEnabled}
          onchange={(event) => (micEnabled = event.currentTarget.checked)}
          disabled={busy || (audioMode === 'off' && !micEnabled)}
        />
        <span>Record microphone {#if isDefault('mic.enabled')}<span class="muted">(default)</span>{/if}</span>
      </label>
      {#if micEnabled}
        <label class="check">
          <input type="checkbox" bind:checked={micForceMono} aria-describedby="mic-mono-help"
            disabled={busy || audioMode === 'off'} />
          <span>Force mono {#if isDefault('mic.force_mono')}<span class="muted">(default)</span>{/if}</span>
        </label>
        <p class="muted footnote" id="mic-mono-help">
          Mix both microphone channels equally so your voice plays in both ears.
        </p>
      {/if}
      <div class="row">
        <label class="field">
          <span>Microphone device {#if isDefault('mic.device')}<span class="muted">(default)</span>{/if}</span>
          <select
            value={micDevice}
            onchange={(event) => (micDevice = event.currentTarget.value)}
            onfocus={onRefreshAudioDevices}
            disabled={busy || !micEnabled}
          >
            {#each micOptions as option (option.value)}
              <option value={option.value}>{option.label}</option>
            {/each}
          </select>
        </label>
        <label class="field">
          <span>Desktop audio device {#if isDefault('capture.output_device')}<span class="muted">(default)</span>{/if}</span>
          <select
            value={outputDevice}
            onchange={(event) => (outputDevice = event.currentTarget.value)}
            onfocus={onRefreshAudioDevices}
            disabled={busy || audioMode !== 'system'}
          >
            {#each outputOptions as option (option.value)}
              <option value={option.value}>{option.label}</option>
            {/each}
          </select>
        </label>
      </div>
      <div class="row">
        <label class="field">
          <span>Separate application audio</span>
          <input type="text" placeholder="Discord.exe (optional)" bind:value={applicationAudio}
            aria-describedby="application-help" aria-invalid={invalidApp} disabled={busy || (audioMode !== 'app' && appExe === '')} />
        </label>
      </div>
      <p class="muted footnote" id="application-help">
        {#if audioConflict}
          <span class="invalid" role="alert">{audioConflict}</span>
        {:else if audioMode !== 'app'}
          Choose Game only to record a second application separately.
        {:else if appExe === ''}
          Enter an executable name to record that app and its child processes on a separate track.
          Leave blank to keep this off. The desktop device applies only to whole-desktop audio.
        {:else}
          Every recording will include this app. Clips include it in the playback mix.
          Windows process loopback isolates the game and app. Missing sources are silent.
          Clear the field to turn this off.
        {/if}
      </p>
      {#if invalidApp}
        <p class="invalid">Enter a single .exe file name without a path.</p>
      {/if}
      {#if recorderActive}
        <p class="muted footnote">Stop recording or watching and start again to apply changes.</p>
      {/if}
      <button type="button" onclick={applyCapture} disabled={busy || !fpsValid || monitor === null || invalidApp || !!audioConflict}>
        Apply capture
      </button>
    </div>

    <EncoderPanel
      {source}
      onSaved={onEncoderSaved}
      shared={{ fps: settings.fps, output_size: settings.output_size, bitrate_kbps: settings.bitrate_kbps }}
    />

    <div class="group" id="settings-automatic">
      <h3>Automatic recording</h3>
      <p class="muted">
        Pick a mode for each game, apply the changes and press Start recording to watch now.
      </p>
      <label class="check">
        <input
          type="checkbox"
          checked={autoRecord}
          onchange={(event) => {
            autoRecord = event.currentTarget.checked;
            if (!autoRecord) watchOnLaunch = false;
          }}
          disabled={busy}
        />
        <span>Record watched games automatically {#if isDefault('games.auto_record')}<span class="muted">(default)</span>{/if}</span>
      </label>
      <label class="check">
        <input type="checkbox" checked={autoRecord && watchOnLaunch} disabled={busy || !autoRecord}
          onchange={(event) => (watchOnLaunch = event.currentTarget.checked)}
          aria-describedby="launch-watcher-note" />
        <span>Watch for games when replayed opens</span>
      </label>
      <p class="muted footnote" id="launch-watcher-note">
        This can start recording a detected game with your saved audio settings, even from the tray.
        To launch at sign-in, also enable Start with Windows under Startup.
      </p>
      <label class="check">
        <input
          type="checkbox"
          checked={saveSession}
          onchange={(event) => (saveSession = event.currentTarget.checked)}
          disabled={busy}
        />
        <span>Also save the full session {#if isDefault('recorder.save_session')}<span class="muted">(default)</span>{/if}</span>
      </label>
      <p class="muted footnote">
        This default also applies to recordings started with automatic recording off.
        Saving a session uses disk space. Explicit game modes override this switch while watching.
      </p>
      {#if automaticNote !== null}
        <p class="warn-note">{automaticNote}</p>
      {/if}

      <h4>Watched games</h4>
      <p class="muted footnote">
        Default mode saves highlights for League, CS2 and Dota 2 when events are available.
        All titles support hotkey clips. Add a game and choose a mode to use its event feed.
      </p>
      {#if availableGames.length}
        <div class="presets" role="group" aria-label="Games with event support">
          {#each availableGames as preset (preset.exe)}
            <button type="button" class="ghost" disabled={busy}
              aria-label={'Add ' + preset.name}
              onclick={() => (watchGames = [...watchGames, { ...preset }])}>
              + {preset.name}
            </button>
          {/each}
        </div>
      {/if}
      <ul class="watch">
        {#each watchGames as game, index}
          <li>
            {#key game.exe}
              <GameProfile
                {game} {busy}
                onChange={(updated) => (watchGames[index] = updated)}
                onRemove={() => removeWatchGame(index)}
              />
            {/key}
          </li>
        {/each}
      </ul>
      <div class="row">
        <label class="field">
          <span>Executable</span>
          <input
            type="text"
            value={newExe}
            oninput={(event) => (newExe = event.currentTarget.value)}
            placeholder="RainbowSix.exe"
            disabled={busy || choosingGame}
          />
        </label>
        <button type="button" disabled={busy || choosingGame} onclick={chooseGame}
          title="Use only the executable name. The game will stay closed.">Browse for game…</button>
        <label class="field">
          <span>Name <span class="muted">(optional)</span></span>
          <input
            type="text"
            value={newName}
            oninput={(event) => (newName = event.currentTarget.value)}
            placeholder="Rainbow Six Siege"
            disabled={busy}
          />
        </label>
        <label class="field">
          <span>Detected by</span>
          <select
            value={newSignal}
            onchange={(event) => (newSignal = event.currentTarget.value)}
            disabled={busy}
          >
            <option value="process">Process name</option>
            <option value="live_client_api">Live Client Data API</option>
          </select>
        </label>
        <button type="button" onclick={addWatchGame} disabled={busy || choosingGame || newExe.trim() === ''}>
          Add game
        </button>
      </div>
      {#if gamePickerError}<p class="invalid" role="alert">{gamePickerError}</p>{/if}
      {#if watchProblem !== null}
        <p class="invalid">{watchProblem}</p>
      {/if}
      {#if recorderActive}
        <p class="muted footnote">Stop recording or watching and start again to apply changes.</p>
      {/if}
      <button type="button" onclick={applyAutomatic} disabled={busy || watchProblem !== null}>
        Apply automatic recording
      </button>
    </div>

    <div class="group" id="settings-games">
      <h3>Game integrations</h3>
      <p class="muted footnote">
        Counter-Strike 2 and Dota 2 send round and kill events to this app through a small
        file in the game's folder. The button writes that one file; nothing else in the game
        folder is touched. Restart the game afterwards.
      </p>
      {#each gsiTargets as target (target.game)}
        <div class="gsi-row">
          <span>{target.label}</span>
          {#if target.install_dir === null}
            <span class="muted">not found in Steam</span>
          {:else}
            <button type="button" onclick={() => onInstallGsi(target.game)} disabled={busy}>
              {target.installed ? 'Reinstall' : 'Install'}
            </button>
          {/if}
        </div>
      {/each}
      <h4>World of Warcraft Retail</h4>
      <p class="muted footnote">
        Enable combat logging in game and choose the Logs folder under _retail_.
        A watched Wow.exe profile can read new boss encounter results. Character names stay out of markers.
      </p>
      <div class="gsi-row">
        <span>{settings.warcraft_logs_enabled ? 'Logs folder selected' : 'No folder selected'}</span>
        <button type="button" disabled={busy || recorderActive}
          onclick={() => onApply({ warcraft_logs_enabled: !settings?.warcraft_logs_enabled })}>
          {settings.warcraft_logs_enabled ? 'Disconnect logs' : 'Choose Logs folder'}
        </button>
      </div>
      {#if recorderActive}<p class="muted footnote">Stop recording or watching to change the log folder.</p>{/if}
    </div>

    <div class="group" id="settings-notifications">
      <h3>Notifications</h3>
      <label class="check">
        <input type="checkbox" bind:checked={clipNotifications} disabled={busy} />
        <span>Show a notification when a clip is saved</span>
      </label>
      <label class="check">
        <input type="checkbox" bind:checked={eventNotifications} disabled={busy} />
        <span>Show captured game events</span>
      </label>
      <p class="muted footnote">
        Windows notifications can appear in monitor recordings. A clip alert shows the file name.
        Event alerts group nearby markers and omit player names.
      </p>
      <button type="button" disabled={busy} onclick={() => onApply({
        clip_notifications: clipNotifications, event_notifications: eventNotifications,
      })}>Apply notifications</button>
    </div>

    <div class="group" id="settings-setup">
      <h3>Settings backup</h3>
      <RecordingSetup {source} {settings} {busy} {onApply}
        idle={recording !== null && !recorderActive}
        dirty={settings.fps !== fps || settings.output_size !== outputSize || settings.quality !== quality
          || HOTKEY_FIELDS.some(({ key }) => settings?.[key] !== hotkeys[key])
          || !sameWatchList(settings.watch_games, watchGames) || autoRecord !== settings.auto_record
          || watchOnLaunch !== settings.watch_on_launch} />
    </div>

    <UpdaterPanel {recording} />
    </div>
    </div>
  {/if}
</section>

<style>
  .presets { display: flex; flex-wrap: wrap; gap: var(--s-2); }
  .gsi-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .settings {
    flex: none;
    gap: var(--s-4);
    padding: var(--s-5);
    border-top: 0;
  }

  .head h2 {
    font: var(--t-display);
    color: var(--text);
  }

  .layout {
    display: grid;
    grid-template-columns: 170px minmax(0, 1fr);
    gap: var(--s-5);
    align-items: start;
  }

  /* The sub-nav stays in view while the sections scroll past it. */
  .subnav {
    position: sticky;
    top: 0;
    display: flex;
    flex-direction: column;
    gap: var(--s-1);
  }

  .subnav button {
    text-align: left;
    border-color: transparent;
    color: var(--text-muted);
  }

  .subnav button[aria-current='true'] {
    background: var(--accent-soft);
    color: var(--text);
  }

  .sections {
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
    min-width: 0;
  }

  .group {
    display: flex;
    flex-direction: column;
    gap: var(--s-2);
    padding: var(--s-4);
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--r-lg);
    scroll-margin-top: var(--s-2);
  }

  h3 {
    margin: 0;
    font: var(--t-heading);
    color: var(--text);
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
    font: var(--t-small);
  }

  .field span {
    color: var(--text-muted);
  }

  .row {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 240px), 1fr));
    gap: 8px;
  }

  .dir-row {
    display: grid;
    grid-template-columns: 1fr auto;
    gap: 8px;
  }

  .hotkeys {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }

  .dir-row input {
    min-width: 0;
  }

  input[type='text'],
  input[type='number'],
  select {
    font: inherit;
    color: inherit;
    background: var(--surface-1);
    border: 1px solid var(--border-strong);
    border-radius: var(--r-sm);
    padding: 6px 10px;
    min-width: 0;
    max-width: 100%;
    text-overflow: ellipsis;
  }

  select {
    width: 100%;
  }

  input:disabled,
  select:disabled {
    opacity: 0.45;
  }

  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    font: var(--t-small);
    cursor: pointer;
  }

  .check input {
    width: 15px;
    height: 15px;
    margin: 0;
    accent-color: var(--accent);
    cursor: pointer;
  }

  kbd {
    font: 400 12px/1.4 var(--font-mono);
    padding: 1px 5px;
    border: 1px solid var(--border-strong);
    border-radius: var(--r-sm);
    background: var(--surface-1);
    color: var(--text);
  }

  .invalid {
    color: var(--warn);
    font: var(--t-small);
  }

  /* Automatic recording on, nothing kept: the half of the feature that is off, stated in the
     place the user turns the other half on. */
  .warn-note {
    margin: 0;
    padding: var(--s-2) var(--s-3);
    border: 1px solid var(--warn);
    border-radius: var(--r-sm);
    background: rgba(251, 191, 36, 0.07);
    color: var(--text);
    font: var(--t-small);
  }

  h4 {
    margin: 0;
    font: var(--t-small);
    font-weight: 600;
    color: var(--text);
  }

  /* The watch list: one row per watched game, the executable beside its name. */
  .watch {
    display: flex;
    flex-direction: column;
    gap: var(--s-1);
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .watch li {
    min-width: 0;
    padding: var(--s-2) 0;
    border-bottom: 1px solid var(--border);
  }

  .footnote {
    font: var(--t-small);
  }

  @media (max-width: 1000px) {
    .layout {
      grid-template-columns: minmax(0, 1fr);
    }

    .subnav {
      flex-direction: row;
      flex-wrap: wrap;
      position: static;
    }
  }

  .group button {
    align-self: flex-start;
  }
</style>
