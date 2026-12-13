import { describe, expect, it } from 'vitest';
import {
  canExtractMatch, highlightPlan, kda, localScore, markerCounts, matchCaveat, matchSpan,
  matchTitle, scoreboardByTeam,
} from './matches';
import type { MatchDto, ScoreRow, SessionEvent } from './types';

function match(over: Partial<MatchDto> = {}): MatchDto {
  return {
    index: 0,
    start_ms: 1_000,
    end_ms: 5_000,
    complete: true,
    start_inferred: false,
    game_mode: null,
    map: null,
    result: null,
    scoreboard: [],
    events: [],
    ...over,
  };
}

function row(over: Partial<ScoreRow> = {}): ScoreRow {
  return {
    name: 'a',
    champion: 'Ahri',
    team: 'ORDER',
    kills: 5,
    deaths: 1,
    assists: 3,
    cs: 100,
    ward_score: 1,
    is_local: false,
    ...over,
  };
}

describe('matchSpan', () => {
  it('places a match as percentages of the session', () => {
    expect(matchSpan(match(), 10_000)).toEqual({ leftPct: 10, widthPct: 40 });
  });
  it('has no span when the session length is unknown', () => {
    expect(matchSpan(match(), 0)).toBeNull();
  });
  it('never leaves the bar', () => {
    const s = matchSpan(match({ start_ms: -500, end_ms: 99_000 }), 10_000)!;
    expect(s.leftPct).toBe(0);
    expect(s.leftPct + s.widthPct).toBe(100);
  });
});

describe('matchTitle and matchCaveat', () => {
  it('states only what the game reported', () => {
    expect(matchTitle(match())).toBe('Match 1');
    expect(matchTitle(match({ index: 1, game_mode: 'CLASSIC', result: 'Lose' }))).toBe('Match 2 · Classic · Loss');
  });
  it('names inferred boundaries', () => {
    expect(matchCaveat(match())).toBeNull();
    expect(matchCaveat(match({ complete: false, start_inferred: true }))).toContain('start estimated');
    expect(matchCaveat(match({ complete: false }))).toContain('end estimated');
  });
});

describe('scoreboard helpers', () => {
  it('only credits a uniquely identified player with a complete K/D/A', () => {
    const mine = row({ is_local: true });
    expect(localScore([row(), mine])).toEqual(mine);
    expect(localScore([row()])).toBeNull();
    expect(localScore([mine, mine])).toBeNull();
    expect(localScore([row({ is_local: true, deaths: NaN })])).toBeNull();
  });
  it('groups by team in first-seen order', () => {
    const groups = scoreboardByTeam([row({ team: 'CHAOS' }), row({ team: 'ORDER' }), row({ team: 'CHAOS' }), row({ team: null })]);
    expect(groups.map((g) => [g.team, g.rows.length])).toEqual([['CHAOS', 2], ['ORDER', 1], ['', 1]]);
  });
  it('formats K/D/A', () => {
    expect(kda(row())).toBe('5/1/3');
  });
  it('refuses to extract an empty match', () => {
    expect(canExtractMatch(match())).toBe(true);
    expect(canExtractMatch(match({ start_ms: 5, end_ms: 5 }))).toBe(false);
  });
});

function marker(offset_ms: number, kind = 'kill'): SessionEvent {
  return { id: offset_ms, kind, offset_ms, payload: null, clip_id: null };
}

describe('recorded marker totals', () => {
  it('preserves first-seen order, exact spelling and events at the same time', () => {
    expect(markerCounts([marker(5), marker(8, 'dragon'), marker(5), marker(9, 'Kill')])).toEqual([
      { kind: 'kill', count: 2 }, { kind: 'dragon', count: 1 }, { kind: 'Kill', count: 1 },
    ]);
  });
});

describe('highlight reel preview', () => {
  const bounds = { startMs: 0, endMs: 7_200_000 };

  it('skips outside markers, includes both endpoints and merges touching cuts in media order', () => {
    const events = [
      marker(24_000), marker(20_001), marker(20_000), marker(3_000), marker(5_000),
      marker(1_999), marker(2_000), marker(10_000, 'Kill'),
    ];
    expect(highlightPlan(events, { startMs: 2_000, endMs: 20_000 }, ['kill'], 1, 1)).toEqual({
      ok: true, markers: 4, durationMs: 5_000,
      windows: [{ startMs: 2_000, endMs: 6_000 }, { startMs: 19_000, endMs: 20_000 }],
    });
  });

  it('accepts a single merged range but never submits empty cuts', () => {
    expect(highlightPlan([marker(0)], bounds, ['kill'], 5, 0).ok).toBe(false);
    expect(highlightPlan([marker(0)], bounds, ['kill'], 0, 5).ok).toBe(true);
    expect(highlightPlan([marker(300)], bounds, ['unknown'], 2, 1).ok).toBe(false);
  });

  it('validates exact UTF-8 kind names, kind count and whole seconds', () => {
    for (const kinds of [[], [' '], ['a\nb'], ['é'.repeat(33)], Array.from({ length: 65 }, (_, i) => String(i))]) {
      expect(highlightPlan([marker(0, kinds[0])], bounds, kinds, 0, 1).ok).toBe(false);
    }
    const kind = 'é'.repeat(32);
    expect(highlightPlan([marker(0, kind)], bounds, [kind], 0, 60).ok).toBe(true);
    for (const before of [undefined, -1, 0.1, 61, NaN, 0]) {
      expect(highlightPlan([marker(100)], bounds, ['kill'], before, 0).ok).toBe(false);
    }
  });

  it('enforces the 64-cut and 30-minute caps after merging', () => {
    const spaced = Array.from({ length: 65 }, (_, i) => marker(i * 5_000));
    expect(highlightPlan(spaced.slice(0, 64), bounds, ['kill'], 0, 1).ok).toBe(true);
    expect(highlightPlan(spaced, bounds, ['kill'], 0, 1).ok).toBe(false);
    expect(highlightPlan(spaced, bounds, ['kill'], 5, 5).ok).toBe(true);
    const long = Array.from({ length: 16 }, (_, i) => marker(60_000 + i * 120_000));
    expect(highlightPlan(long.slice(0, 15), bounds, ['kill'], 60, 60).ok).toBe(true);
    expect(highlightPlan(long, bounds, ['kill'], 60, 60).ok).toBe(false);
  });
});
