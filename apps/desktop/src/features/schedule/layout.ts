import type { ScheduleBlock } from '../../shared/types';

/**
 * Pure layout helpers for the day/week timelines (F9/F10).
 *
 * DayTimeline and WeekTimeline already render with these helpers. The open
 * decisions D9 (how many schedules a task may have and what an edit targets)
 * and D12 (overlap, out-of-window and cross-midnight presentation) only affect
 * the interaction details around them, not the local wall-clock geometry
 * encoded here: blocks may cross midnight and overlaps are allowed. Keeping
 * them pure means the visual rules can be tested without starting a window.
 */

export const DAY_START_MINUTES = 7 * 60;
export const DAY_END_MINUTES = 23 * 60;

/** Resolved instants only: never guess a repeated/legacy local wall time. */
export function beijingScheduleBlock(block: ScheduleBlock): ScheduleBlock {
  if (block.start_utc_ms == null || block.end_utc_ms == null || block.time_issue) {
    return { ...block, time_issue: block.time_issue ?? 'start_unavailable' };
  }
  const wall = (ms: number) => new Date(ms + 8 * 3600_000).toISOString().slice(0, 16);
  return { ...block, start_at: wall(block.start_utc_ms), end_at: wall(block.end_utc_ms),
    start_occurrence: null, end_occurrence: null, occurrence_zone: 'UTC+08:00' };
}

/** New plans from the Beijing-day board still use the existing local-time API. */
export function beijingWallToLocal(value: string): string {
  const date = new Date(`${value}:00+08:00`);
  const pad = (part: number) => String(part).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

/** `YYYY-MM-DDTHH:MM` → minutes since local midnight, or null when malformed. */
export function parseLocalMinutes(value: string): number | null {
  if (value.length !== 16 || value[10] !== 'T' || value[13] !== ':') return null;
  const date = value.slice(0, 10);
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) return null;
  const hour = Number(value.slice(11, 13));
  const minute = Number(value.slice(14, 16));
  if (!Number.isInteger(hour) || !Number.isInteger(minute) || hour > 23 || minute > 59) return null;
  return hour * 60 + minute;
}

/** `YYYY-MM-DD` shifted by whole days; pure date math, no local time zone. */
export function addDays(date: string, days: number): string {
  const [year, month, day] = date.split('-').map(Number);
  const shifted = new Date(Date.UTC(year, month - 1, day + days));
  return `${shifted.getUTCFullYear()}-${String(shifted.getUTCMonth() + 1).padStart(2, '0')}-${String(shifted.getUTCDate()).padStart(2, '0')}`;
}

/** Days since 1970-01-01 for a `YYYY-MM-DD` date, or null when malformed. */
function dateIndex(date: string): number | null {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) return null;
  const [year, month, day] = date.split('-').map(Number);
  return Math.round(Date.UTC(year, month - 1, day) / 86_400_000);
}

/**
 * Minutes between two local wall-clock values. Blocks may cross midnight, so the
 * end date participates; a non-positive span is rejected.
 */
export function spanMinutes(startAt: string, endAt: string): number | null {
  const start = parseLocalMinutes(startAt);
  const end = parseLocalMinutes(endAt);
  if (start === null || end === null) return null;
  const startDate = dateIndex(startAt.slice(0, 10));
  const endDate = dateIndex(endAt.slice(0, 10));
  if (startDate === null || endDate === null) return null;
  const span = (endDate - startDate) * 1440 + end - start;
  return span > 0 ? span : null;
}

/** A single wall-clock axis cannot faithfully draw repeated or skipped time. */
export function needsTimeReview(block: ScheduleBlock): boolean {
  return Boolean(block.time_issue || block.start_occurrence || block.end_occurrence
    || (block.elapsed_minutes != null && spanMinutes(block.start_at, block.end_at) !== block.elapsed_minutes));
}

export function scheduleTimeLabel(block: ScheduleBlock, date: string, start: number, end: number): string {
  const occurrence = (value: string | null | undefined) => value === 'first' ? '（第一次）' : value === 'second' ? '（第二次）' : '';
  const format = (minute: number) => minute === 1440 ? '24:00' : clockLabel(minute);
  const first = date === block.start_at.slice(0, 10)
    ? `${block.start_at.slice(11, 16)}${block.time_issue ? '' : occurrence(block.start_occurrence)}` : format(start);
  const last = date === block.end_at.slice(0, 10)
    ? `${block.end_at.slice(11, 16)}${block.time_issue ? '' : occurrence(block.end_occurrence)}` : format(end);
  const duration = needsTimeReview(block) && block.elapsed_minutes != null ? ` · 实际 ${block.elapsed_minutes} 分钟` : '';
  return `${first}–${last}${duration}${block.time_issue ? ' · 时间待确认' : ''}`;
}

/** `HH:MM` → minutes since midnight, or null when malformed. */
export function clockMinutes(value: string): number | null {
  if (!/^\d{2}:\d{2}$/.test(value)) return null;
  const hour = Number(value.slice(0, 2));
  const minute = Number(value.slice(3, 5));
  if (hour > 23 || minute > 59) return null;
  return hour * 60 + minute;
}

/** Minutes since midnight → `HH:MM`, wrapping at midnight (1440 → 00:00). */
export function clockLabel(minute: number): string {
  const wrapped = ((minute % 1440) + 1440) % 1440;
  const hour = Math.floor(wrapped / 60);
  return `${String(hour).padStart(2, '0')}:${String(wrapped % 60).padStart(2, '0')}`;
}

/** The block's slice on one local date, or null when it does not touch that date. */
export function sliceOnDate(block: ScheduleBlock, date: string): { start: number; end: number } | null {
  const startDate = block.start_at.slice(0, 10);
  const endDate = block.end_at.slice(0, 10);
  if (date < startDate || date > endDate) return null;
  const start = date === startDate ? parseLocalMinutes(block.start_at) : 0;
  const end = date === endDate ? parseLocalMinutes(block.end_at) : 24 * 60;
  if (start === null || end === null) return null;
  if (date === endDate && startDate < endDate && end === 0) return null;
  return { start, end: Math.max(end, start) };
}

export type PlacedBlock = { block: ScheduleBlock; start: number; end: number; track: number };

/**
 * Slices blocks for one date and assigns each an overlap track: greedy by start
 * time, so overlapping blocks sit side by side instead of hiding each other.
 */
export function placeBlocks(blocks: ScheduleBlock[], date: string): PlacedBlock[] {
  const slices = blocks
    .map((block) => ({ block, slice: sliceOnDate(block, date) }))
    .filter((entry): entry is { block: ScheduleBlock; slice: { start: number; end: number } } => entry.slice !== null)
    .sort((left, right) => left.slice.start - right.slice.start || left.slice.end - right.slice.end);

  const trackEnds: number[] = [];
  return slices.map(({ block, slice }) => {
    let track = trackEnds.findIndex((end) => end <= slice.start);
    if (track === -1) {
      track = trackEnds.length;
      trackEnds.push(slice.end);
    } else {
      trackEnds[track] = slice.end;
    }
    return { block, start: slice.start, end: slice.end, track };
  });
}

/** Free ranges inside `[from, to]` after removing every placed block. */
export function freeGaps(placed: PlacedBlock[], from = DAY_START_MINUTES, to = DAY_END_MINUTES): Array<[number, number]> {
  const busy = placed
    .map((entry) => [Math.max(entry.start, from), Math.min(entry.end, to)] as [number, number])
    .filter(([start, end]) => end > start)
    .sort((left, right) => left[0] - right[0]);

  const gaps: Array<[number, number]> = [];
  let cursor = from;
  for (const [start, end] of busy) {
    if (start > cursor) gaps.push([cursor, start]);
    cursor = Math.max(cursor, end);
  }
  if (cursor < to) gaps.push([cursor, to]);
  return gaps;
}

/** Percentage of the visible day window, for CSS positioning. */
export function percentInWindow(minute: number, from = DAY_START_MINUTES, to = DAY_END_MINUTES): number {
  const span = to - from;
  if (span <= 0) return 0;
  return ((minute - from) / span) * 100;
}

/** The part of a slice that falls inside the visible window; null when it does not. */
export type VisibleSlice = { start: number; end: number; clippedStart: boolean; clippedEnd: boolean };

/**
 * Blocks may legally start before 07:00 or end after 23:00. Drawing them with their
 * raw minutes would place them outside the axis (or at 07:00 with the wrong length),
 * so the view clips them to the window and marks the clipped ends.
 */
export function clipToWindow(
  start: number, end: number, from = DAY_START_MINUTES, to = DAY_END_MINUTES,
): VisibleSlice | null {
  if (end <= from || start >= to) return null;
  return {
    start: Math.max(start, from),
    end: Math.min(end, to),
    clippedStart: start < from,
    clippedEnd: end > to,
  };
}
