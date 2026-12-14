import { mount } from 'svelte';
import App from './App.svelte';
import './app.css';
import { installDiagnostics } from './lib/diagnostics';
import { tauriIpc, type ClipSource } from './lib/ipc';
import { isTauri } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import RecordingOverlay from './lib/components/RecordingOverlay.svelte';

// The native label, never a URL parameter, selects a restricted overlay.
const label = isTauri() ? getCurrentWindow().label : 'main';
const mode = label === 'status-overlay' ? 'status'
  : label === 'dashboard-portrait-overlay' ? 'dashboard_portrait'
  : label === 'dashboard-landscape-overlay' ? 'dashboard_landscape'
  : label === 'camera-overlay' ? 'camera'
  : label === 'camera-status-overlay' ? 'camera_status' : null;
if (!mode && label !== 'main') throw new Error('Unrecognised window.');
if (!mode) installDiagnostics();

const target = document.getElementById('app');
if (!target) {
  // Svelte 5 does not need this check, but failing here with a sentence beats a stack
  // trace from inside the runtime if `index.html` ever loses the mount point.
  throw new Error('replayed: #app is missing from index.html');
}

// Only the isolated build made by scripts/shots.mjs accepts a fake IPC source.
// Vite removes the query and global reads entirely from the shipped bundle.
const testSource =
  import.meta.env.MODE === 'shots' && new URLSearchParams(location.search).has('test-clip-source')
    ? (globalThis as { __replayedClipSource?: ClipSource }).__replayedClipSource
    : undefined;

export default mode
  ? mount(RecordingOverlay, { target, props: { mode, source: tauriIpc } })
  : mount(App, { target, props: { source: testSource ?? tauriIpc } });
