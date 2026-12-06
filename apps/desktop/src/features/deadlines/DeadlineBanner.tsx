import { useEffect, useRef, useState } from 'react';
import { content } from '../../content';
import { Icon } from '../../shared/Icons';
import type { DueReminder, Task } from '../../shared/types';
import { deadlineDayLabel } from '../tasks/deadline';
import {
  activeDueTasks, dueSignature, reminderKey, reminderSignature, type DueTask,
} from './summary';

export type DeadlineBannerProps = {
  tasks: readonly Task[];
  /** F11c: reads the already-loaded deadline list; no extra command or fetch. */
  deadlineOf: (taskId: string) => string;
  /** The local `YYYY-MM-DD`, kept current by the window's settlement check on focus. */
  today: string;
  /** F11: A/B reminders the backend says are due today and not yet shown. */
  reminders: readonly DueReminder[];
  /** F11: called once per reminder actually rendered, so it can be recorded. */
  onReminderShown: (reminder: DueReminder) => Promise<void>;
};

const VISIBLE_NAMES = 3;

function summaryText(due: readonly DueTask[]): string {
  const overdue = due.filter((item) => item.overdue).length;
  const todayCount = due.length - overdue;
  if (overdue === 0) {
    return `${content.deadlineBannerTodayPrefix}${todayCount}${content.deadlineBannerDueSuffix}`;
  }
  if (todayCount === 0) {
    return `${content.deadlineBannerOverdueOnlyPrefix}${overdue}${content.deadlineBannerOverdueOnlySuffix}`;
  }
  return `${content.deadlineBannerTodayPrefix}${due.length}${content.deadlineBannerDueSuffix}`
    + `${content.deadlineBannerOverdueJoin}${overdue}${content.deadlineBannerOverdueSuffix}`;
}

function namesText(due: readonly DueTask[]): string {
  const shown = due.slice(0, VISIBLE_NAMES).map((item) => item.title).join(content.deadlineBannerSeparator);
  const hidden = due.length - VISIBLE_NAMES;
  return hidden > 0
    ? `${shown}${content.deadlineBannerMorePrefix}${hidden}${content.deadlineBannerMoreSuffix}`
    : shown;
}

/**
 * F11c/F11: an in-app reminder for active tasks due today or already overdue, plus
 * the A/B reminders the backend reports as due today. The C part is computed from
 * the loaded task and deadline state on every render; the A/B part comes from
 * `due_reminders` and is recorded as shown once the entries are actually rendered.
 * Nothing renders when neither list has an entry, the close button only affects
 * this run (a change to either set, the day or the deadlines re-arms the banner),
 * and appearing never moves focus.
 */
export function DeadlineBanner({ tasks, deadlineOf, today, reminders, onReminderShown }: DeadlineBannerProps) {
  const due = activeDueTasks(tasks, deadlineOf, today);
  // The whole reminder set feeds the signature, so closing cannot re-arm the
  // banner by itself; the rendered list drops entries already closed today.
  const signature = `${dueSignature(due, today)}|${reminderSignature(reminders)}`;
  const [dismissed, setDismissed] = useState(false);
  const [hidden, setHidden] = useState<string[]>([]);
  const lastSignature = useRef(signature);
  const recorded = useRef(new Set<string>());
  const reminderList = useRef<HTMLUListElement>(null);
  const episodeKey = (reminder: DueReminder) => `${today}|${reminderKey(reminder)}`;
  const visible = reminders.filter((reminder) => !hidden.includes(episodeKey(reminder)));

  useEffect(() => {
    if (lastSignature.current === signature) return;
    lastSignature.current = signature;
    setDismissed(false);
  }, [signature]);

  // Rendering above a scrolled viewport does not present a reminder. Report an
  // entry only once it fits in the viewport (or fills it for a very long entry).
  // The native backend also rejects reports while the window is hidden/minimized.
  useEffect(() => {
    if (dismissed) return;
    const entries = reminderList.current?.querySelectorAll<HTMLElement>('[data-deadline-reminder]');
    if (!entries?.length) return;
    let active = true;
    let frame = 0;
    const check = () => {
      frame = 0;
      if (!active) return;
      const width = document.documentElement.clientWidth;
      const height = document.documentElement.clientHeight;
      entries.forEach((element, index) => {
        const reminder = visible[index];
        if (!reminder) return;
        const rect = element.getBoundingClientRect();
        const visibleHeight = Math.min(rect.bottom, height) - Math.max(rect.top, 0);
        if (rect.width <= 0 || rect.height <= 0 || rect.left >= width || rect.right <= 0
          || visibleHeight + 1 < Math.min(rect.height, height)) return;
        const key = episodeKey(reminder);
        if (recorded.current.has(key)) return;
        recorded.current.add(key);
        // Eligibility or native visibility may change before the write. Leave a
        // failed entry eligible for a later scroll, focus or show event.
        void onReminderShown(reminder).catch(() => { recorded.current.delete(key); });
      });
    };
    const scheduleCheck = () => {
      // Two frames give the browser an opportunity to paint before recording.
      if (active && !frame) frame = window.requestAnimationFrame(() => {
        frame = active ? window.requestAnimationFrame(check) : 0;
      });
    };
    const observer = new IntersectionObserver(scheduleCheck);
    entries.forEach((entry) => observer.observe(entry));
    window.addEventListener('scroll', scheduleCheck, { passive: true });
    window.addEventListener('resize', scheduleCheck);
    window.addEventListener('focus', scheduleCheck);
    window.addEventListener('task-center:window-shown', scheduleCheck);
    document.addEventListener('visibilitychange', scheduleCheck);
    scheduleCheck();
    return () => {
      active = false;
      observer.disconnect();
      if (frame) window.cancelAnimationFrame(frame);
      window.removeEventListener('scroll', scheduleCheck);
      window.removeEventListener('resize', scheduleCheck);
      window.removeEventListener('focus', scheduleCheck);
      window.removeEventListener('task-center:window-shown', scheduleCheck);
      document.removeEventListener('visibilitychange', scheduleCheck);
    };
  }, [visible, dismissed, onReminderShown]);

  const hasDue = due.length > 0;
  const hasReminders = visible.length > 0;
  if (dismissed || (!hasDue && !hasReminders)) return null;
  const hasOverdue = due.some((item) => item.overdue);
  const state = hasOverdue ? 'overdue' : hasDue ? 'today' : 'reminder';
  const border = hasOverdue ? 'border-error/40 bg-[#FFF8F9]' : hasDue ? 'border-warning/45 bg-[#FFFDF6]' : 'border-info/35 bg-[#F8FBFF]';
  const icon = hasOverdue ? 'bg-error text-white' : hasDue ? 'bg-warning text-white' : 'bg-info text-white';
  return (
    <div role="status" aria-live="polite" data-deadline-banner data-deadline-banner-state={state}
      className={`flex items-start gap-2.5 rounded-xl border px-3 py-2 shadow-[var(--shadow-s1)] ${border}`}>
      <span aria-hidden="true"
        className={`mt-0.5 flex size-5 shrink-0 items-center justify-center rounded-full text-[11px] font-bold ${icon}`}>!</span>
      <div className="min-w-0 flex-1">
        {hasDue && (
          <div className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
            <p className={`text-xs font-semibold ${hasOverdue ? 'text-error' : 'text-warning'}`}>{summaryText(due)}</p>
            <p data-deadline-banner-names className="break-words text-xs leading-5 text-secondary">{namesText(due)}</p>
          </div>
        )}
        {hasReminders && (
          <div data-deadline-reminders className={hasDue ? 'mt-1.5 border-t border-line pt-1.5' : ''}>
            <p data-deadline-reminder-heading className="text-xs font-semibold text-info">{content.reminderBannerHeading}</p>
            <ul ref={reminderList} aria-label={content.reminderBannerListLabel} className="mt-0.5 space-y-0.5">
              {visible.map((reminder) => (
                <li key={reminderKey(reminder)} data-deadline-reminder data-reminder-task-id={reminder.task_id}
                  data-reminder-mode={reminder.mode} className="break-words text-xs leading-5 text-secondary">
                  <span className="font-semibold text-ink">{reminder.title}</span>
                  <span>{' · '}{content.reminderDaysLeftPrefix}{reminder.days_left}{content.reminderDaysLeftSuffix}
                    {content.reminderDuePrefix}{deadlineDayLabel(reminder.due_date)}{content.reminderDueSuffix}</span>
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>
      <button type="button" data-deadline-banner-close
        onClick={() => {
          // Closing hides this run's notice; the reminder entries stay recorded and
          // do not reappear when an unrelated deadline change re-arms the banner.
          setHidden((previous) => [...previous, ...reminders.map(episodeKey)]);
          setDismissed(true);
        }}
        aria-label={content.deadlineBannerClose} title={content.deadlineBannerClose}
        className="shrink-0 rounded-lg p-1 text-muted transition hover:bg-sunken hover:text-ink focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus">
        <Icon name="close" size={15} />
      </button>
    </div>
  );
}
