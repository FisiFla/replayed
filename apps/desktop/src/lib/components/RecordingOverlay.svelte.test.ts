// @vitest-environment jsdom
import { mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { OverlayMode } from '../ipc';
import type { RecordingStatus } from '../types';
import RecordingOverlay from './RecordingOverlay.svelte';

let app: ReturnType<typeof mount> | undefined;
afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.replaceChildren();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const devices = [
  { kind: 'audioinput', deviceId: 'private-mic', label: 'Private microphone' },
  { kind: 'videoinput', deviceId: 'front', label: 'Front webcam' },
  { kind: 'videoinput', deviceId: 'desk', label: 'Desk webcam' },
];

async function render(mode: OverlayMode, running = true, available: typeof devices = [], controls = false) {
  vi.useFakeTimers();
  const status: RecordingStatus = {
    running, saving_session: false, pending_clips: 0, frames: 480, segments: 12, bytes: 42, span_ms: 12000,
    dropped: 0, dropped_audio: 0, dropped_app_audio: 0, app_audio: false, game_audio_silent: false,
    app_audio_silent: false, missed_highlights: 0, skipped: 0, fps: 29.83, configured_fps: 30,
    effective_fps: 30, drift_ms: 0, clips: 0, error: null, watching_games: false, matched_game: 'Test game',
    recorder_mode: 'buffer', mic_enabled: false, ended: null, stalled_for_ms: null,
  };
  const track = Object.assign(new EventTarget(), { stop: vi.fn(), getSettings: () => ({ deviceId: 'desk' }) });
  const stream = { getTracks: () => [track], getVideoTracks: () => [track] };
  const getUserMedia = vi.fn(async (_constraints: MediaStreamConstraints) => stream);
  const enumerateDevices = vi.fn(async () => available);
  vi.stubGlobal('navigator', { mediaDevices: { getUserMedia, enumerateDevices } });
  vi.spyOn(HTMLMediaElement.prototype, 'play').mockResolvedValue();
  const source = {
    dashboardInfo: vi.fn(async () => ({ controls, run_id: 7, clip_bytes: 4096,
      clip_limit_bytes: 1_000_000_000, sources: 2, failed_sources: 0 })),
    dashboardAction: vi.fn(async (_id: number, _action: string) => {}),
    cameraOverlayReady: vi.fn(async () => {}),
    cameraOverlayLost: vi.fn(async () => {}),
    recordingStatus: vi.fn(async () => ({ ...status })),
  };
  app = mount(RecordingOverlay, { target: document.body, props: { mode, source } });
  const advance = async (ms = 0) => {
    await vi.advanceTimersByTimeAsync(ms);
    await tick();
  };
  await advance();
  return { status, source, track, stream, getUserMedia, enumerateDevices, advance, turnOn: () => document.querySelector('button')!.click() };
}

describe('recording overlay', () => {
  it('updates status and clip notifications without requesting video or audio', async () => {
    const {status, getUserMedia, enumerateDevices, advance} = await render('status');
    expect(document.body.textContent).toContain('Test game');
    expect(document.body.textContent).toContain('30 fps');
    expect(document.querySelector('video')).toBeNull();
    status.clips++;
    await advance(500);
    expect(document.body.textContent).toContain('Clip saved');
    status.game_audio_silent = true;
    await advance(500);
    expect(document.body.textContent).toContain('Silent audio');
    status.game_audio_silent = false;
    await advance(3000);
    expect(document.body.textContent).toContain('1 clip');
    status.dropped = 6;
    await advance(500);
    expect(document.body.textContent).toContain('6 frames lost');
    expect(getUserMedia).not.toHaveBeenCalled();
    expect(enumerateDevices).not.toHaveBeenCalled();
  });

  it('only offers actions on an interactive dashboard and submits each to the displayed run', async () => {
    const { status, source, advance } = await render('dashboard_portrait', true, [], true);
    expect(document.body.textContent).toContain('Feeds 2 on');
    const [save, marker] = document.querySelectorAll('button');
    save!.click();
    marker!.click();
    await advance();
    expect(source.dashboardAction).toHaveBeenCalledExactlyOnceWith(7, 'clip');
    expect(document.body.textContent).toContain('Clip saved');
    marker!.click();
    await advance();
    expect(source.dashboardAction).toHaveBeenLastCalledWith(7, 'bookmark');
    expect(document.body.textContent).toContain('Bookmarked');
    source.dashboardAction.mockRejectedValueOnce(new Error('private error'));
    save!.click();
    await advance();
    expect(document.body.textContent).toContain('Save failed');
    expect(document.body.textContent).not.toContain('private error');
    status.running = false;
    await advance(500);
    expect(save!.disabled && marker!.disabled).toBe(true);
    expect(document.body.textContent).not.toContain('Save failed');
  });

  for (const mode of ['dashboard_portrait', 'dashboard_landscape'] as const) {
    it(mode + ' shows only this run’s newest markers without opening devices or input controls', async () => {
      const { status, source, getUserMedia, enumerateDevices, advance } = await render(mode);
      expect(document.querySelector('[aria-label="Game dashboard"]')).not.toBeNull();
      expect(document.body.textContent).toContain('No markers yet');
      expect(document.body.textContent).toContain('Buffer length');
      expect(document.body.textContent).toContain('30 fps');
      expect(document.body.textContent).toContain('0:12.0');
      status.recent_events = ['round_mvp', 'kill', 'headshot', 'assist', 'bookmark'].map((kind, i) =>
        ({ kind, offset_ms: 5000 - i * 1000 }));
      status.clips = 2;
      status.recorder_mode = 'session';
      await advance(500);
      expect(document.body.textContent).toContain('Session on disk');
      expect(document.body.textContent).toContain('Clip saved');
      const markers = document.querySelectorAll('li');
      expect(markers).toHaveLength(4);
      expect(markers[0]!.textContent).toContain('round MVP');
      expect(markers[0]!.textContent).toContain('0:05.0');
      expect(markers[3]!.textContent).toContain('assist');
      status.running = false;
      await advance(500);
      expect(document.querySelector('li')).toBeNull();
      expect(document.body.textContent).toContain('Markers appear while recording');
      expect(document.body.textContent).not.toContain('Test game');
      expect(document.body.textContent).not.toContain('Clip saved');
      expect(document.querySelector('video, button, select, input, a')).toBeNull();
      expect(enumerateDevices).not.toHaveBeenCalled();
      expect(getUserMedia).not.toHaveBeenCalled();
      expect(source.cameraOverlayReady).not.toHaveBeenCalled();
      expect(source.cameraOverlayLost).not.toHaveBeenCalled();
    });
  }

  it('only requests the selected webcam after consent, without exposing microphone information', async () => {
    const { source, getUserMedia, turnOn, advance } = await render('camera', true, devices);
    const select = document.querySelector('select')!;
    expect([...select.options].map((o) => o.textContent)).toEqual(['Default webcam', 'Front webcam', 'Desk webcam']);
    select.value = 'desk';
    select.dispatchEvent(new Event('change'));
    await advance();
    expect(getUserMedia).not.toHaveBeenCalled();
    turnOn();
    await advance();
    expect(getUserMedia).toHaveBeenCalledExactlyOnceWith({
      video: expect.objectContaining({ deviceId: { exact: 'desk' } }), audio: false,
    });
    expect(source.cameraOverlayReady).toHaveBeenCalledExactlyOnceWith();
    expect(document.querySelector('select')).toBeNull();
    expect(document.querySelector('video')?.classList.contains('live')).toBe(true);
  });

  it('does not display another camera if the selected device is unavailable', async () => {
    const { source, getUserMedia, track, turnOn, advance } = await render('camera', true, devices);
    const select = document.querySelector('select')!;
    select.value = 'front';
    select.dispatchEvent(new Event('change'));
    turnOn();
    await advance();
    expect(getUserMedia).toHaveBeenCalledOnce();
    expect(source.cameraOverlayReady).not.toHaveBeenCalled();
    expect(track.stop).toHaveBeenCalledOnce();
    expect(document.querySelector('video')?.srcObject).toBeNull();
    expect(document.body.textContent).toContain('selected camera is unavailable');
  });

  it('stops before offering choices that become visible only after a permission grant', async () => {
    const { source, turnOn, advance, track, enumerateDevices, getUserMedia } = await render('camera');
    enumerateDevices.mockResolvedValue(devices);
    turnOn();
    await advance();
    expect(track.stop).toHaveBeenCalledOnce();
    expect(document.querySelector('select')?.options).toHaveLength(3);
    expect(getUserMedia).toHaveBeenCalledOnce();
    expect(source.cameraOverlayReady).not.toHaveBeenCalled();
    turnOn();
    await advance();
    expect(source.cameraOverlayReady).toHaveBeenCalledOnce();
  });

  it('stops and closes on an unresponsive camera handoff', async () => {
    const { source, turnOn, advance, track } = await render('camera');
    source.cameraOverlayReady.mockImplementation(() => new Promise(() => {}));
    turnOn();
    await advance(5200);
    expect(track.stop).toHaveBeenCalledOnce();
    expect(source.cameraOverlayLost).toHaveBeenCalledOnce();
    expect(document.querySelector('button')).toBeNull();
  });

  it('requests video alone on a deliberate click, stops on recording end and never restarts by itself', async () => {
    const {status, source, stream, track, getUserMedia, turnOn, advance} = await render('camera_status', false);
    turnOn();
    status.running = true;
    await advance(500);
    expect(getUserMedia).not.toHaveBeenCalled();
    turnOn();
    await advance();
    expect(getUserMedia).toHaveBeenCalledWith({ video: expect.any(Object), audio: false });
    expect(document.querySelector('video')?.srcObject).toBe(stream);
    expect(source.cameraOverlayReady).toHaveBeenCalledOnce();
    status.running = false;
    await advance(500);
    expect(track.stop).toHaveBeenCalledOnce();
    expect(document.querySelector('video')?.srcObject).toBeNull();
    status.running = true;
    await advance(1500);
    expect(getUserMedia).toHaveBeenCalledOnce();
  });

  it('releases late permission grants after the overlay closes', async () => {
    const {getUserMedia, turnOn, source, stream, track, advance} = await render('camera');
    let grant!: (media: typeof stream) => void;
    getUserMedia.mockImplementationOnce(() => new Promise((resolve) => { grant = resolve; }));
    turnOn();
    await unmount(app!);
    app = undefined;
    grant(stream);
    await advance();
    expect(track.stop).toHaveBeenCalledOnce();
    expect(source.cameraOverlayReady).not.toHaveBeenCalled();
  });

  it('discards a permission grant if the overlay became hidden during the request', async () => {
    const { getUserMedia, turnOn, source, stream, track, advance } = await render('camera');
    let grant!: (media: typeof stream) => void;
    getUserMedia.mockImplementationOnce(() => new Promise((resolve) => { grant = resolve; }));
    turnOn();
    const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
    document.dispatchEvent(new Event('visibilitychange'));
    grant(stream);
    await advance();
    hidden.mockReturnValue(false);
    document.dispatchEvent(new Event('visibilitychange'));
    await advance(1000);
    expect(track.stop).toHaveBeenCalledOnce();
    expect(getUserMedia).toHaveBeenCalledOnce();
    expect(source.cameraOverlayLost).toHaveBeenCalledOnce();
    expect(source.cameraOverlayReady).not.toHaveBeenCalled();
    expect(document.querySelector('button')).toBeNull();
  });

  it('stops every track if a device returns extra media', async () => {
    const { getUserMedia, turnOn, source, track, advance } = await render('camera');
    const extra = Object.assign(new EventTarget(), { stop: vi.fn(), getSettings: () => ({ deviceId: 'other' }) });
    getUserMedia.mockResolvedValueOnce({ getTracks: () => [track, extra], getVideoTracks: () => [track] });
    turnOn();
    await advance();
    expect(track.stop).toHaveBeenCalledOnce();
    expect(extra.stop).toHaveBeenCalledOnce();
    expect(source.cameraOverlayReady).not.toHaveBeenCalled();
    expect(document.querySelector('video')?.srcObject).toBeNull();
  });

  for (const reason of ['camera removed', 'connection lost', 'hidden', 'unresponsive']) {
    it('releases every stream when ' + reason, async () => {
      const { getUserMedia, turnOn, source, track, advance } = await render('camera_status');
      turnOn();
      await advance();
      if (reason === 'camera removed') track.dispatchEvent(new Event('ended'));
      if (reason === 'connection lost') source.recordingStatus.mockRejectedValue(new Error('offline'));
      if (reason === 'hidden') window.dispatchEvent(new Event('pagehide'));
      if (reason === 'unresponsive') source.recordingStatus.mockImplementation(() => new Promise(() => {}));
      await advance(3200);
      expect(getUserMedia).toHaveBeenCalledOnce();
      expect(track.stop).toHaveBeenCalledOnce();
      expect(document.querySelector('video')?.srcObject).toBeNull();
      if (reason !== 'hidden') expect(source.cameraOverlayLost).toHaveBeenCalledOnce();
      if (reason === 'connection lost' || reason === 'unresponsive') {
        expect(document.body.textContent).toContain('Recorder unavailable');
        expect(document.body.textContent).not.toContain('Ready when you are');
      }
    });
  }

  it('surfaces permission rejection and stops before showing a stale recording', async () => {
    const {getUserMedia, turnOn, source, track, advance} = await render('camera');
    getUserMedia.mockRejectedValueOnce(new DOMException('refused', 'NotAllowedError'));
    turnOn();
    await advance();
    expect(document.body.textContent).toContain('Camera permission denied');
    expect(source.cameraOverlayReady).not.toHaveBeenCalled();
    source.cameraOverlayReady.mockRejectedValueOnce(new Error('Recording changed'));
    turnOn();
    await advance();
    expect(track.stop).toHaveBeenCalledOnce();
    expect(document.body.textContent).toContain('Recording changed');
  });
});
