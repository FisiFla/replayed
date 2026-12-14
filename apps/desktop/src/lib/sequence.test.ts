// @vitest-environment jsdom
import { afterEach, describe, expect, it } from 'vitest';
import { assemblyCuts, hasProjects, readProjects, writeProjects } from './sequence';

const cut = { id: 1, createdAtMs: 456, start_ms: 10, end_ms: 120 };
const first = { name: 'Finals', cuts: [cut] };

describe('local sequence projects', () => {
  afterEach(() => localStorage.clear());

  it('stores only names, source identities and ranges, even with extra view fields', () => {
    expect(hasProjects()).toBe(false);
    const expanded = { ...first, cuts: [{ ...cut, path: '/private.mp4', assetUrl: 'asset://preview' }] };
    writeProjects(null, expanded);
    expect(readProjects()).toEqual([first]);
    expect(hasProjects()).toBe(true);
    writeProjects(first, null);
    expect(hasProjects()).toBe(false);
  });

  it('preserves other projects and refuses duplicate names or stale saves and deletes', () => {
    const other = { ...first, name: 'Qualifiers' };
    const revised = { ...first, cuts: [{ ...cut, end_ms: 50 }] };
    writeProjects(null, first);
    writeProjects(null, other);
    expect(() => writeProjects(null, { ...first, name: 'finals' })).toThrow(/name is taken/);
    writeProjects(first, revised);
    expect(() => writeProjects(first, first)).toThrow(/changed/);
    expect(() => writeProjects(first, null)).toThrow(/changed/);
    expect(readProjects()).toEqual([revised, other]);
  });

  it('updates legacy projects with two independent volumes and notices stale volume-only changes', () => {
    writeProjects(null, first);
    const changed = { ...first, cuts: [{ ...cut, volume: 0 }], masterVolume: 80 };
    writeProjects(first, changed);
    expect(readProjects()).toEqual([changed]);
    expect(() => writeProjects(first, null)).toThrow(/changed/);
    writeProjects(changed, { ...changed, masterVolume: 0 });
    expect(() => writeProjects(changed, null)).toThrow(/changed/);
    expect(readProjects()[0]?.masterVolume).toBe(0);
  });

  it('refuses to overwrite unreadable storage, malformed cuts or impossible editing budgets', () => {
    writeProjects(null, first);
    const key = localStorage.key(0)!;
    for (const raw of [
      '{', 'null', '[null]', JSON.stringify([first, first]),
      JSON.stringify([{ ...first, aspect: 'wide' }]),
      JSON.stringify([{ ...first, cuts: [{ ...cut, fill: 'yes' }] }]),
      ...[null, '0', 0.1, -1, 101].flatMap((volume) => [
        JSON.stringify([{ ...first, masterVolume: volume }]),
        JSON.stringify([{ ...first, cuts: [{ ...cut, volume }] }]),
      ]),
      ...[[], [null], [{ ...cut, id: -1 }], [{ ...cut, createdAtMs: null }],
        [{ ...cut, start_ms: 1.5 }], [{ ...cut, end_ms: 10 }], Array(65).fill(cut),
        [{ ...cut, end_ms: 1_800_011 }]].map((cuts) => JSON.stringify([{ name: 'Test', cuts }])),
    ]) {
      localStorage.setItem(key, raw);
      expect(() => writeProjects(null, first)).toThrow();
      expect(localStorage.getItem(key)).toBe(raw);
      expect(hasProjects()).toBe(true);
    }
  });

  it('rejoins only consecutive, touching ranges on the same source, preserving the project', () => {
    const cuts = [
      { id: 1, created_at_ms: 123, gain_bps: 10_000, start_ms: 0, end_ms: 15 },
      { id: 1, created_at_ms: 123, gain_bps: 10_000, start_ms: 15, end_ms: 30 },
      { id: 1, created_at_ms: 123, gain_bps: 10_000, start_ms: 30, end_ms: 45 },
      { id: 1, created_at_ms: 456, gain_bps: 10_000, start_ms: 45, end_ms: 55 },
      { id: 2, created_at_ms: 456, gain_bps: 10_000, start_ms: 55, end_ms: 65 },
      { id: 2, created_at_ms: 456, gain_bps: 10_000, start_ms: 55, end_ms: 65 },
      { id: 2, created_at_ms: 456, gain_bps: 10_000, start_ms: 70, end_ms: 80 },
    ];
    expect(assemblyCuts(cuts)).toEqual([{ id: 1, created_at_ms: 123, gain_bps: 10_000, start_ms: 0, end_ms: 45 }, ...cuts.slice(3)]);
    expect(cuts[0]?.end_ms).toBe(15);
    cuts[1]!.gain_bps = 0;
    expect(assemblyCuts(cuts)).toEqual(cuts);
  });
});
