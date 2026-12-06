import type { DueReminder, Task } from '../../shared/types';
import { isDeadlineOverdue } from '../tasks/deadline';

/**
 * F11c: one active task that needs attention today. `overdue` is derived from the
 * same local-date rule as the card badge; `date` stays available for sorting and
 * for the banner's re-arm signature.
 */
export type DueTask = {
  id: string;
  title: string;
  date: string;
  overdue: boolean;
};

/**
 * Incomplete active tasks whose deadline is today or already past. Archived and
 * converted records are filtered here too, so the banner stops for them.
 */
export function activeDueTasks(
  tasks: readonly Task[],
  deadlineOf: (taskId: string) => string,
  today: string,
): DueTask[] {
  const due: DueTask[] = [];
  for (const task of tasks) {
    if (task.progress >= 100 || task.archived_at !== null || task.converted_at !== null) continue;
    const date = deadlineOf(task.id);
    if (date === '' || date > today) continue;
    due.push({ id: task.id, title: task.title, date, overdue: isDeadlineOverdue(date, today) });
  }
  return due.sort((left, right) => left.date.localeCompare(right.date) || left.title.localeCompare(right.title));
}

/**
 * Identifies the current due set plus the local day. The banner re-arms whenever
 * this value changes, so a dismissed notice stays hidden for exactly the data the
 * user dismissed and returns after a task, deadline or day change. Nothing is
 * persisted: the value only lives in this window's React state.
 */
export function dueSignature(due: readonly DueTask[], today: string): string {
  return `${today}|${due.map((item) => `${item.id}:${item.date}`).join(',')}`;
}

/**
 * F11: the identity of one active reminder. The mode and the deadline date are
 * part of the key because A is deduped per firing date while B is deduped per
 * deadline date; the banner only uses it to avoid re-reporting the same entry in
 * one mount, the backend stays the authority on what may fire.
 */
export function reminderKey(reminder: DueReminder): string {
  return `${reminder.task_id}|${reminder.mode}|${reminder.due_date}`;
}

/**
 * F11: the current reminder set plus the local day. Like `dueSignature`, a
 * dismissed banner re-arms when the set or the day changes, but it stays hidden
 * for exactly the data the user dismissed.
 */
export function reminderSignature(reminders: readonly DueReminder[]): string {
  return reminders.map(reminderKey).join(',');
}
