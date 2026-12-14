import type { SessionView } from './sessions';
import type { SessionEvent } from './types';

export interface VisualRegion { x: number; y: number; width: number; height: number }
export interface VisualTemplate { region: VisualRegion; width: number; height: number; pixels: number[] }
export interface VisualHit { template_index: number; offset_ms: number; confidence: number }
export interface Annotation { kind: string; offset_ms: number; confidence: number | null }
export const visualKinds = [
  'kill', 'death', 'assist', 'headshot', 'clutch', 'round_won', 'round_lost', 'objective',
  'round_mvp', 'kill_streak', 'level_up', 'goal', 'goal_assist', 'save', 'demolition',
  'bookmark', 'game_start', 'game_end',
] as const;
export interface Cue { kind: string; template: VisualTemplate }
export interface Profile {
  cues: Cue[];
  threshold: number;
  cooldownMs: number;
  /** Only new watched sessions, never a backfill of earlier recordings. */
  autoFrom: number | null;
  saveReel: boolean;
}

export const emptyProfile = (): Profile => ({
  cues: [], threshold: 88, cooldownMs: 2000, autoFrom: null, saveReel: false,
});

function between(n: number, min: number, max: number): boolean {
  return Number.isSafeInteger(n) && n >= min && n <= max;
}

export function validRegion(r: VisualRegion): boolean {
  return between(r.x, 0, 9900) && between(r.y, 0, 9900)
    && between(r.width, 100, 10000 - r.x) && between(r.height, 100, 10000 - r.y);
}

function validCue(cue: Cue): boolean {
  if (!visualKinds.some((k) => k === cue.kind)) return false;
  const { region, width, height, pixels } = cue.template;
  return validRegion(region) && between(width, 4, 64) && between(height, 4, 64)
    && Array.isArray(pixels) && pixels.length === width * height && pixels.every((v) => between(v, 0, 255));
}

function key(game: string | null): string {
  return 'replayed.visual.v1.' + JSON.stringify(game);
}

/** Corrupt or unknown settings never start a background scan. */
export function readProfile(game: string | null): Profile {
  try {
    const saved = localStorage.getItem(key(game));
    if (!saved || saved.length > 150000) return emptyProfile();
    const p: Profile = JSON.parse(saved);
    if (!Array.isArray(p.cues) || p.cues.length > 8 || !p.cues.every(validCue)
      || !between(p.threshold, 65, 99) || !between(p.cooldownMs, 500, 60_000)
      || !(p.autoFrom === null || between(p.autoFrom, 1, Number.MAX_SAFE_INTEGER))
      || typeof p.saveReel !== 'boolean') return emptyProfile();
    return p;
  } catch {
    return emptyProfile();
  }
}

// The browser's storage event skips the window that made the change.
// Notify the automatic worker here so opt-out stops an active scan too.
export const profileChanges = new EventTarget();

export function saveProfile(game: string | null, profile: Profile) {
  if (!profile.cues.length) localStorage.removeItem(key(game));
  else localStorage.setItem(key(game), JSON.stringify(profile));
  profileChanges.dispatchEvent(new Event('change'));
}

export function toAnnotations(cues: Cue[], hits: VisualHit[], durationMs: number): Annotation[] {
  return hits.flatMap((hit) => {
    const cue = cues[hit.template_index];
    return cue && between(hit.offset_ms, 0, durationMs - 1) && between(hit.confidence, 0, 100)
      ? [{ kind: cue.kind, offset_ms: hit.offset_ms, confidence: hit.confidence }] : [];
  });
}

/** Only tags created in the review pane have an undo control. Rust verifies ownership again. */
export function annotationLabel(event: SessionEvent): string | null {
  if (event.clip_id !== null || !event.payload) return null;
  try {
    const data = JSON.parse(event.payload);
    if (data.source === 'replayed_review') return 'Manual';
    if (data.source === 'replayed_visual' && between(data.confidence, 0, 100)) {
      return 'Visual · ' + data.confidence + '%';
    }
  } catch { /* Older markers can carry raw game text. */ }
  return null;
}

let nextId = 0;
export function nextJobId(): number {
  return ++nextId;
}

/** The stored date is the opt-in boundary and, after success, the high-water mark. */
export function nextAutoSession(sessions: SessionView[], attempted: Set<string>) {
  const profiles = new Map<string, Profile>();
  for (const session of [...sessions].sort((a, b) => a.startedAtMs - b.startedAtMs)) {
    if (!session.game || session.running || session.mode !== 'session' || !session.hasFile ||
        !session.hasLength || attempted.has(sessionKey(session))) continue;
    const profile = profiles.get(session.game) ?? readProfile(session.game);
    profiles.set(session.game, profile);
    if (profile.autoFrom !== null && session.startedAtMs >= profile.autoFrom && profile.cues.length) {
      return { session, profile };
    }
  }
  return null;
}

export function sessionKey(session: Pick<SessionView, 'id' | 'startedAtMs'>) {
  return session.id + '-' + session.startedAtMs;
}
