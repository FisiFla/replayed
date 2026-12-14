import { kda, localScore } from './matches';
import type { MatchDto, SessionEvent } from './types';

export const MINUTE = 60_000;

/** Sparse buckets keep a damaged duration from allocating years of empty minutes.
 * The final instant belongs to the last bucket even on an exact minute boundary. */
export function markerActivity(events: SessionEvent[], durationMs: number) {
  if (!Number.isSafeInteger(durationMs) || durationMs <= 0) return null;
  const minutes = Math.ceil(durationMs / MINUTE);
  const buckets = new Map<number, SessionEvent[]>();
  let total = 0;
  for (const event of events) {
    const at = event.offset_ms;
    if (!Number.isSafeInteger(at) || at < 0 || at > durationMs) continue;
    const index = Math.min(minutes - 1, Math.floor(at / MINUTE));
    const bucket = buckets.get(index);
    if (bucket) bucket.push(event);
    else buckets.set(index, [event]);
    total++;
  }
  if (!total) return null;
  const busiest = [...buckets.keys()]
    .sort((a, b) => buckets.get(b)!.length - buckets.get(a)!.length || a - b)
    .slice(0, 3);
  return {
    minutes, buckets, busiest,
    peak: buckets.get(busiest[0]!)!.length,
    rate: total * MINUTE / durationMs,
  };
}

const record = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);
const count = (value: unknown): number | null =>
  typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null;

/** Prefer a reported final score. Otherwise only count attributable game-feed
 * events. A GSI update may represent several kills, a visual marker is a guess,
 * and League's multikill announcements repeat already counted kills. */
export function sessionScore(events: SessionEvent[], matches: MatchDto[]) {
  const rows = matches.filter((m) => m.complete).map((m) => localScore(m.scoreboard)).filter((row) => row !== null);
  const score = { kills: 0, deaths: 0, assists: 0 };
  if (rows.length) {
    for (const row of rows) {
      score.kills += row.kills;
      score.deaths += row.deaths;
      score.assists += row.assists;
    }
    return { value: kda(score), source: `${rows.length} final scoreboard${rows.length === 1 ? '' : 's'}` };
  }
  for (const { kind, payload } of events) {
    if (!payload || payload.length > 16_384 || (kind !== 'kill' && kind !== 'death' && kind !== 'assist')) continue;
    let data: unknown;
    try { data = JSON.parse(payload); } catch { continue; }
    if (!record(data)) continue;
    const key = `${kind}s` as const;
    if (data.source === 'lol' && data.event === 'ChampionKill') score[key]++;
    if (data.source === 'gsi' && data.stat === key) score[key] += count(data.delta) ?? 0;
  }
  return score.kills || score.deaths || score.assists
    ? { value: kda(score), source: 'recorded game events' }
    : null;
}

// OpenDota MatchResponse, players[]. See github.com/odota/core/blob/master/svc/api/responses/MatchResponse.ts.
// Only retain fields used by the local view. Match time and media time have
// different origins, so these points must never drive a video seek.
interface ReplayPoint {
  seconds: number;
  gold: number | null;
  xp: number | null;
  lastHits: number | null;
}

function replayPoints(row: Record<string, unknown>): ReplayPoint[] {
  const times = row.times;
  if (!Array.isArray(times) || times.length > 1_441) return [];
  const value = (series: unknown, i: number) =>
    Array.isArray(series) && series.length === times.length ? count(series[i]) : null;
  const points: ReplayPoint[] = [];
  let previous = -1;
  for (let i = 0; i < times.length; i++) {
    const seconds = count(times[i]);
    if (seconds === null) continue;
    if (seconds <= previous || seconds > 86_400) return [];
    previous = seconds;
    const gold = value(row.gold_t, i);
    const xp = value(row.xp_t, i);
    const lastHits = value(row.lh_t, i);
    if (gold !== null || xp !== null || lastHits !== null) points.push({ seconds, gold, xp, lastHits });
  }
  return points;
}

export const REPLAY_LIMIT = 4 * 1024 * 1024;

export async function readReplay(file: File) {
  if (file.size > REPLAY_LIMIT) throw new Error('Choose a match JSON file of 4 MiB or less.');
  let data: unknown;
  try {
    data = JSON.parse(await file.text());
  } catch {
    throw new Error('Could not read the file. Choose an OpenDota match in JSON format.');
  }
  if (!record(data) || !Array.isArray(data.players) || !data.players.length || data.players.length > 24) {
    throw new Error('Choose one OpenDota match with a players list.');
  }
  const players = data.players.flatMap((row: unknown, i) => {
    if (!record(row)) return [];
    const apm = count(row.actions_per_min);
    if (apm === null) return [];
    const name = typeof row.personaname === 'string'
      ? row.personaname.replace(/[\p{Control}\p{Bidi_Control}]/gu, '').trim().slice(0, 64) : '';
    const slot = count(row.player_slot);
    const team = slot === null || slot > 255 ? '' : slot < 128 ? 'Radiant' : 'Dire';
    const hero = count(row.hero_id);
    const kills = count(row.kills), deaths = count(row.deaths), assists = count(row.assists);
    return [{
      label: [`${i + 1}. ${name || 'Player'}`, team, hero ? `Hero #${hero}` : ''].filter(Boolean).join(' · '),
      apm,
      kda: kills === null || deaths === null || assists === null ? null : kda({ kills, deaths, assists }),
      gpm: count(row.gold_per_min),
      xpm: count(row.xp_per_min),
      points: replayPoints(row),
    }];
  });
  if (!players.length) throw new Error('No player APM found. Choose a parsed match with actions_per_min.');
  return { id: count(data.match_id), players };
}
