import { mount } from 'svelte';
import App from './App.svelte';
import './app.css';
import { installDiagnostics } from './lib/diagnostics';
import type { ClipSource } from './lib/ipc';

// Before anything else, so a failure while mounting reaches the log rather than only devtools.
installDiagnostics();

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

export default testSource
  ? mount(App, { target, props: { source: testSource } })
  : mount(App, { target });
