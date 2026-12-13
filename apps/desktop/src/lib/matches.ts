/**
 * What the match timeline shows: per-match placement on the session axis, labels, and the
 * League end-of-game scoreboard grouped by team.
 *
 * Kept out of the component for the same reason `markers.ts` is: the part that can be wrong
 * without a screenshot showing it — a match drawn past the end of the bar, a result the game
 * never reported, a scoreboard row grouped under the wrong team.
 */

import { clamp, formatDuration } from './time';
import type { MatchDto, ScoreRow, SessionEvent, TrimRange } from './types';

/** A match's span on the session axis, as percentages of the bar. Never outside 0–100. */
export interface MatchSpan {
  leftPct: number;
  widthPct: number;
}

/**
 * Where a match sits on a session of `durationMs`. A session whose length is unknown (`0`)
 * has no axis, so there is no span — `null`, not a fabricated full-width bar.
 */
export function matchSpan(match: Pick<MatchDto, 'start_ms' | 'end_ms'>, durationMs: number): MatchSpan | null {
  if (durationMs <= 0) return null;
  const start = clamp(match.start_ms, 0, durationMs);
  const end = clamp(match.end_ms, start, durationMs);
  return { leftPct: (start / durationMs) * 100, widthPct: ((end - start) / durationMs) * 100 };
}

/** `"Match 2 · Classic · Win"`: only what the game actually reported. */
export function matchTitle(match: MatchDto): string {
  const parts = [`Match ${match.index + 1}`];
  if (match.game_mode !== null && match.game_mode.length > 0) {
    parts.push(match.game_mode.charAt(0) + match.game_mode.slice(1).toLowerCase());
  }
  if (match.result !== null) parts.push(match.result === 'Win' ? 'Win' : match.result === 'Lose' ? 'Loss' : match.result);
  return parts.join(' · ');
}

/** One line of caveats: which boundaries were inferred rather than recorded. */
export function matchCaveat(match: Pick<MatchDto, 'complete' | 'start_inferred'>): string | null {
  const notes: string[] = [];
  if (match.start_inferred) notes.push('start estimated (recording began mid-game)');
  if (!match.complete) notes.push('end estimated (the game did not report its end)');
  return notes.length > 0 ? notes.join('; ') : null;
}

export function matchLength(match: Pick<MatchDto, 'start_ms' | 'end_ms'>): string {
  return formatDuration(Math.max(0, match.end_ms - match.start_ms));
}

export function kda(row: Pick<ScoreRow, 'kills' | 'deaths' | 'assists'>): string {
  return [row.kills, row.deaths, row.assists].map((n) => isCount(n) ? n : '—').join('/');
}

const isCount = (n: number) => Number.isSafeInteger(n) && n >= 0;

/** Match payloads can lack a final score or identify more than one local player. */
export function localScore(rows: ScoreRow[]): ScoreRow | null {
  const local = rows.filter((row) => row?.is_local === true);
  const row = local[0];
  return row && local.length === 1 && [row.kills, row.deaths, row.assists].every(isCount) ? row : null;
}

/** Count captured events directly. A shared match boundary can occur in two match lists. */
export function markerCounts(events: SessionEvent[]): { kind: string; count: number }[] {
  const counts = new Map<string, number>();
  for (const { kind } of events) counts.set(kind, (counts.get(kind) ?? 0) + 1);
  return Array.from(counts, ([kind, count]) => ({ kind, count }));
}

export function selectableKind(kind: string): boolean {
  return kind.trim() !== '' && !/\p{Control}/u.test(kind) && new TextEncoder().encode(kind).length <= 64;
}

type HighlightPlan =
  | { ok: false; reason: string }
  | { ok: true; markers: number; durationMs: number; windows: TrimRange[] };

/** Preview the requested ranges. The backend checks the limits again against the actual file. */
export function highlightPlan(
  events: SessionEvent[],
  bounds: TrimRange,
  kinds: string[],
  beforeSecs: number | undefined,
  afterSecs: number | undefined,
): HighlightPlan {
  if (!kinds.length) return { ok: false, reason: 'Choose at least one marker type.' };
  if (kinds.length > 64 || !kinds.every(selectableKind)) {
    return { ok: false, reason: 'Choose up to 64 valid marker types.' };
  }
  if (beforeSecs === undefined || afterSecs === undefined ||
      ![beforeSecs, afterSecs].every((n) => Number.isInteger(n) && n >= 0 && n <= 60)) {
    return { ok: false, reason: 'Enter whole seconds from 0 to 60 on each side.' };
  }
  if (beforeSecs + afterSecs === 0) return { ok: false, reason: 'Include time before or after each marker.' };

  const selected = new Set(kinds);
  const windows: TrimRange[] = [];
  let markers = 0;
  for (const event of [...events].sort((a, b) => a.offset_ms - b.offset_ms)) {
    const at = event.offset_ms;
    if (!selected.has(event.kind) || at < bounds.startMs || at > bounds.endMs) continue;
    const startMs = Math.max(bounds.startMs, at - beforeSecs * 1000);
    const endMs = Math.min(bounds.endMs, at + afterSecs * 1000);
    if (endMs <= startMs) continue;
    markers++;
    const last = windows.at(-1);
    if (last && last.endMs >= startMs) last.endMs = Math.max(last.endMs, endMs);
    else windows.push({ startMs, endMs });
  }
  if (!windows.length) return { ok: false, reason: 'No footage fits this selection. Change the timing or marker types.' };
  if (windows.length > 64) return { ok: false, reason: 'More than 64 cuts. Choose fewer marker types or one match.' };
  const durationMs = windows.reduce((total, w) => total + w.endMs - w.startMs, 0);
  if (durationMs > 30 * 60_000) return { ok: false, reason: 'Over 30 minutes. Shorten the cuts or choose fewer marker types.' };
  return { ok: true, markers, windows, durationMs };
}

/** Scoreboard rows grouped by team, in first-seen order; a row with no team goes under `''`. */
export function scoreboardByTeam(rows: ScoreRow[]): { team: string; rows: ScoreRow[] }[] {
  const groups: { team: string; rows: ScoreRow[] }[] = [];
  for (const row of rows) {
    // The Rust DTO passes through the game's JSON, including partial legacy rows.
    if (!row || typeof row !== 'object') continue;
    const team = row.team ?? '';
    let group = groups.find((g) => g.team === team);
    if (group === undefined) {
      group = { team, rows: [] };
      groups.push(group);
    }
    group.rows.push(row);
  }
  return groups;
}

/** Whether a match can be cut out right now (same refusals as extracting a range). */
export function canExtractMatch(match: Pick<MatchDto, 'end_ms' | 'start_ms'>): boolean {
  return match.end_ms > match.start_ms;
}
