export const DEFAULT_MINUTES = 90;
export const MAX_MINUTES = 480;
export const DAILY_GOAL_MS = 8 * 60 * 60 * 1000;
const BEIJING_OFFSET_MS = 8 * 60 * 60 * 1000;

function beijingIso(ms: number) {
  return new Date(ms + BEIJING_OFFSET_MS).toISOString();
}

export function beijingDate(ms: number) {
  return beijingIso(ms).slice(0, 10);
}

export function beijingTime(ms: number, date: string) {
  const iso = beijingIso(ms);
  return iso.startsWith(date) ? iso.slice(11, 19) : iso.slice(5, 19).replace('T', ' ');
}

/** A datetime-local value in Beijing time, independent of the computer's zone. */
export function beijingDateTimeInput(ms: number) {
  return beijingIso(ms).slice(0, 19);
}

export function beijingMoment(ms: number) {
  return beijingIso(ms).slice(0, 19).replace('T', ' ');
}

/** Parse a user-entered Beijing wall time without applying the system timezone. */
export function parseBeijingDateTime(value: string): number | null {
  if (!/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2})?$/.test(value)) return null;
  const normalized = value.length === 16 ? `${value}:00` : value;
  const ms = Date.parse(`${normalized}+08:00`);
  if (!Number.isFinite(ms)) return null;
  return beijingDateTimeInput(ms) === normalized ? ms : null;
}

export function formatDuration(seconds: number) {
  const whole = Math.max(0, Math.floor(seconds));
  return [Math.floor(whole / 3600), Math.floor(whole / 60) % 60, whole % 60]
    .map((value) => String(value).padStart(2, '0')).join(':');
}
