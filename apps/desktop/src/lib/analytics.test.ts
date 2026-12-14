import { describe, expect, it, vi } from 'vitest';
import { markerActivity, MINUTE, readReplay, REPLAY_LIMIT, sessionScore } from './analytics';
import type { MatchDto, SessionEvent } from './types';

function event(offset_ms: number, kind = 'bookmark', payload: string | null = null): SessionEvent {
  return { id: offset_ms, offset_ms, kind, payload, clip_id: null };
}

describe('recorded activity', () => {
  it('counts shared boundaries once and ranks only populated media minutes', () => {
    const events = [-5, 0, MINUTE, MINUTE + 100, 2 * MINUTE, 4 * MINUTE, 4 * MINUTE + 1]
      .map((at) => event(at));
    const chart = markerActivity(events, 4 * MINUTE)!;
    expect(chart.rate).toBe(1.25);
    expect(chart.peak).toBe(2);
    expect(chart.busiest).toEqual([1, 0, 2]);
    expect(chart.buckets.get(3)).toEqual([event(4 * MINUTE)]);
    expect(markerActivity(events, 0)).toBeNull();
    expect(markerActivity([], MINUTE)).toBeNull();
    expect(markerActivity([event(0)], Number.MAX_SAFE_INTEGER)?.buckets.size).toBe(1);
  });

  it('distinguishes game-reported counts from marker guesses and duplicate milestones', () => {
    const events = [
      event(0, 'kill', '{"source":"gsi","delta":3,"stat":"kills"}'),
      event(1, 'assist', '{"source":"lol","event":"ChampionKill"}'),
      event(2, 'multikill', '{"source":"lol","event":"Multikill"}'),
      event(3, 'kill', '{"source":"visual"}'),
      event(4, 'death', '{"source":"gsi","delta":-1,"stat":"deaths"}'),
      event(5, 'kill', 'bad payload'),
    ];
    expect(sessionScore(events, [])).toEqual({ value: '3/0/1', source: 'recorded game events' });
    expect(sessionScore(events.slice(2), [])).toBeNull();
    const match: MatchDto = {
      index: 0, start_ms: 0, end_ms: 15_000, complete: true, start_inferred: false,
      game_mode: null, map: null, result: null, events,
      scoreboard: [{ name: 'Local', champion: null, team: null, is_local: true,
        kills: 12, deaths: 5, assists: 9, cs: 40, ward_score: 1 }],
    };
    expect(sessionScore(events, [match, { ...match, complete: false }]))
      .toEqual({ value: '12/5/9', source: '1 final scoreboard' });
  });
});

describe('local OpenDota match data', () => {
  const file = (data: unknown) => new File([JSON.stringify(data)], 'match.json');

  it('keeps real zero APM, aligns by game seconds and drops unmatched series and unrelated data', async () => {
    const replay = await readReplay(file({ match_id: 7_000_000_001, chat: ['private'], players: [
      { player_slot: 0, personaname: 'Test', actions_per_min: 0, times: [-60, 0, 90],
        gold_t: [1, 200, 1_000], xp_t: [0, 0, 450], lh_t: [4], account_id: 100 },
      { player_slot: 128, actions_per_min: 142, gold_per_min: 300, times: [90, 0], xp_t: [450, 0] },
      { player_slot: 129, actions_per_min: null },
    ] }));
    expect(replay.id).toBe(7_000_000_001);
    expect(replay.players).toHaveLength(2);
    expect(replay.players[0]).toMatchObject({
      apm: 0, label: '1. Test · Radiant',
      points: [{ seconds: 0, gold: 200, xp: 0, lastHits: null }, { seconds: 90, gold: 1_000, xp: 450, lastHits: null }],
    });
    expect(replay.players[1]).toMatchObject({ apm: 142, gpm: 300, points: [] });
    expect(JSON.stringify(replay)).not.toMatch(/private|account_id/);
  });

  it('checks size before reading and rejects malformed or unparsed replay data', async () => {
    const oversized = new File([new Uint8Array(REPLAY_LIMIT + 1)], 'big.json');
    const read = vi.spyOn(oversized, 'text');
    await expect(readReplay(oversized)).rejects.toThrow('4 MiB');
    expect(read).not.toHaveBeenCalled();
    await expect(readReplay(new File(['{'], 'bad.json'))).rejects.toThrow('JSON');
    await expect(readReplay(file({ players: Array(25).fill({}) }))).rejects.toThrow('players list');
    await expect(readReplay(file({ players: [{ actions_per_min: '123' }, { actions_per_min: -1 }] })))
      .rejects.toThrow('actions_per_min');
  });
});
