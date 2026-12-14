// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { SessionView } from './sessions';
import { annotationLabel, emptyProfile, nextAutoSession, readProfile, saveProfile,
  sessionKey, toAnnotations, validRegion, type Cue } from './visual';

const game = 'Game';
const area = { x: 9900, y: 0, width: 100, height: 10000 };
const cue: Cue = { kind: 'goal', template: {
  region: area, width: 4, height: 4, pixels: Array.from({ length: 16 }, (_, i) => i * 17),
} };
const profile = { ...emptyProfile(), cues: [cue], autoFrom: 50, saveReel: true };

function session(id: number, patch: Partial<SessionView> = {}): SessionView {
  return { id, startedAtMs: id * 10, durationMs: 2000, title: game, game, mode: 'session',
    hasLength: true, hasFile: true, sizeBytes: 123, running: false, favourite: false, scratchDir: '', ...patch };
}

afterEach(() => {
  localStorage.clear();
  vi.restoreAllMocks();
});

describe('local visual cues', () => {
  it('accepts a box touching the edge and rejects overflow, tiny or non-integral boxes', () => {
    expect(validRegion(area)).toBe(true);
    for (const patch of [{ width: 101 }, { x: -1 }, { y: 1 }, { width: 99 }, { height: 200.1 }])
      expect(validRegion({ ...area, ...patch })).toBe(false);
  });

  it('keeps samples local to the game and forgets the profile when its last cue goes', () => {
    saveProfile(game, profile);
    expect(readProfile(null)).toEqual(emptyProfile());
    expect(readProfile('Other')).toEqual(emptyProfile());
    expect(readProfile(game)).toEqual(profile);
    saveProfile(game, { ...profile, cues: [] });
    expect(localStorage.length).toBe(0);
    expect(readProfile(game)).toEqual(emptyProfile());
  });

  it('cannot schedule work from corrupt, out-of-bounds or unavailable storage', () => {
    saveProfile(game, profile);
    const key = localStorage.key(0)!;
    for (const broken of [
      '!', 'null', ' '.repeat(151000), ...[
        { cues: Array(9).fill(cue) }, { threshold: 1 }, { autoFrom: 0 },
        { saveReel: 'yes' }, { cooldownMs: 100 }, { cues: [{...cue, kind: 'unknown'}] },
        { cues: [{...cue, template: {...cue.template, pixels: [0,1]} }] },
        { cues: [{...cue, template: {...cue.template, pixels: Array(16).fill(256)} }] },
        { cues: [null] },
      ].map((patch) => JSON.stringify({ ...profile, ...patch })),
    ]) {
      localStorage.setItem(key, broken);
      expect(readProfile(game)).toEqual(emptyProfile());
      expect(nextAutoSession([session(5)], new Set())).toBeNull();
    }
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => { throw new Error('unavailable'); });
    expect(readProfile(game)).toEqual(emptyProfile());
  });

  it('considers complete named sessions after opt-in once, in recording order', () => {
    saveProfile(game, profile);
    const rows = [session(13), session(12), session(11), session(10, { running: true }),
      session(9, { hasLength: false }), session(8, { hasFile: false }), session(7, { mode: 'buffer' }),
      session(6, { game: null }), session(5), session(4)];
    const get = vi.spyOn(Storage.prototype, 'getItem');
    expect(nextAutoSession(rows, new Set())?.session.id).toBe(5);
    expect(get).toHaveBeenCalledTimes(1);
    expect(nextAutoSession(rows, new Set([sessionKey(session(5))]))?.session.id).toBe(11);
    saveProfile(game, { ...profile, autoFrom: 121 });
    expect(nextAutoSession(rows, new Set())?.session.id).toBe(13);
    saveProfile(game, { ...profile, autoFrom: null });
    expect(nextAutoSession(rows, new Set())).toBeNull();
  });

  it('preserves confidence and cannot remove a clip or game marker', () => {
    const hit = { template_index: 0, offset_ms: 505, confidence: 96 };
    expect(toAnnotations([cue], [hit, {...hit, offset_ms: -1}, {...hit, template_index: 1},
      {...hit, offset_ms: 506}, {...hit, confidence: 101}], 506))
      .toEqual([{kind: 'goal', offset_ms: 505, confidence: 96}]);
    const base = { id: 2, offset_ms: 505, clip_id: null, kind: 'goal',
      payload: JSON.stringify({ source: 'replayed_visual', confidence: 96 }) };
    expect(annotationLabel(base)).toBe('Visual · 96%');
    expect(annotationLabel({...base, payload: JSON.stringify({source:'replayed_review'})})).toBe('Manual');
    expect(annotationLabel({...base, clip_id: 1})).toBeNull();
    for (const payload of [null, '{}', 'raw goal', '{"source":"replayed_visual"}'])
      expect(annotationLabel({...base, payload})).toBeNull();
  });
});
