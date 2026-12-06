/**
 * F11b: deadline dates are plain local `YYYY-MM-DD` values (no time, no zone), so
 * string comparison is the calendar comparison. A task is late only after the
 * deadline day has ended; the deadline day itself still counts as on time.
 */
export function isDeadlineOverdue(deadlineDate: string, today: string): boolean {
  return deadlineDate < today;
}

/** `2026-11-02` → `11/2`, the short form used on the card badge. */
export function deadlineDayLabel(deadlineDate: string): string {
  const parts = deadlineDate.split('-');
  if (parts.length !== 3) return deadlineDate;
  return `${Number(parts[1])}/${Number(parts[2])}`;
}
