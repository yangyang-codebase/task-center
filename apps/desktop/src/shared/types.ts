import { content } from '../content';

export type PoolId = 'todo' | 'today' | 'must';
export type Task = {
  id: string;
  title: string;
  description: string;
  progress: number;
  pool: string;
  revision: number;
  /** `null` while the task is active; an ISO UTC timestamp once archived. */
  archived_at: string | null;
  /** `null` for an active task; an ISO UTC timestamp once it became a read-only conversion record. */
  converted_at: string | null;
};

/** 一条灵感便签：没有进度、不属于任何任务池，只有用户写下的文字。 */
export type Note = {
  id: string;
  title: string;
  body: string;
  created_at: string;
  updated_at: string;
};

/**
 * EP41/F9: one planned time block. Times are local wall-clock strings
 * (`YYYY-MM-DDTHH:MM`, no zone); a block may cross midnight.
 */
export type ScheduleBlock = {
  id: string;
  task_id: string;
  start_at: string;
  end_at: string;
  revision: number;
  created_at: string;
  updated_at: string;
  elapsed_minutes: number | null;
  start_occurrence: TimeOccurrence | null;
  end_occurrence: TimeOccurrence | null;
  occurrence_zone: string | null;
  time_issue: 'zone_unavailable' | 'legacy_unresolved' | 'start_repeated' | 'start_unavailable' | null;
  start_utc_ms?: number | null;
  end_utc_ms?: number | null;
};

export type TimeOccurrence = 'first' | 'second';
export type LocalTimeInspection = {
  zone: string;
  kind: 'unique' | 'repeated' | 'unavailable';
  choices: { occurrence: TimeOccurrence | null; offset_seconds: number; timestamp: number }[];
};
export type ScheduleProjection = { end_at: string; end_occurrence: TimeOccurrence | null; elapsed_minutes: number };
export type ScheduleTimeSelection = {
  startOccurrence?: TimeOccurrence | null;
  endOccurrence?: TimeOccurrence | null;
  expectedZone?: string | null;
  preserveDuration?: boolean;
};

/** One task with one or more planned blocks on the current local date. */
export type PlannedPrompt = {
  task_id: string;
  title: string;
  revision: number;
  block_count: number;
};

export type PlannedPromptRead = { items: PlannedPrompt[]; settled: boolean };

/**
 * F11b: one deadline date per task. `deadline_date` is a local `YYYY-MM-DD`, and
 * it means "due before that day ends"; the reminder choice below is a separate row.
 */
export type Deadline = {
  task_id: string;
  deadline_date: string;
  revision: number;
  created_at: string;
  updated_at: string;
};

/**
 * F11: how a task asks to be reminded inside the app. `A` shows an entry on each
 * of the three natural dates before the deadline (D-3, D-2, D-1), `B` once when
 * the task first enters that window, and `C` never adds an active reminder (the
 * existing today/overdue banner still speaks for it).
 */
export type ReminderMode = 'A' | 'B' | 'C';

/** The three modes in the order the form offers them: the default C first. */
export const REMINDER_MODES: readonly ReminderMode[] = ['C', 'B', 'A'];

/** The backend's stored choice for one task; a task without a row is `C`. */
export type ReminderState = {
  task_id: string;
  mode: ReminderMode;
  revision: number;
  updated_at: string;
};

/**
 * F11: one reminder that actually fired. Both dates are local `YYYY-MM-DD`;
 * `attempts` stays 1 in this batch (the retry state machine is a later batch).
 */
export type ReminderEvent = {
  id: number;
  task_id: string;
  mode: ReminderMode;
  due_date: string;
  fired_on: string;
  outcome: string;
  attempts: number;
  created_at: string;
};

/** F11: a reminder that is due today and has not been shown yet. */
export type DueReminder = {
  task_id: string;
  title: string;
  mode: ReminderMode;
  /** Calendar-day distance to the deadline; 1..=3 by backend construction. */
  days_left: number;
  due_date: string;
};

/**
 * The five outcome values the backend accepts, plus EP58's `shown-startup`
 * (surfaced by the background startup check; the in-app banner is the carrier).
 * `delivered` is the in-app banner's own "already presented" state.
 */
export type ReminderOutcome = 'pending' | 'delivered' | 'failed' | 'unknown' | 'missed' | 'shown-startup';

/**
 * EP58: the real state of the current user's Windows Startup-folder entry. The
 * switch is never stored separately: `enabled` is read back from the file system
 * and `path` is the exact file that turning the switch on creates or deletes.
 */
export type StartupState = {
  enabled: boolean;
  path: string;
  error: string | null;
};

/** Outcome of one midnight settlement run; mirrors the backend `Settlement`. */
export type Settlement = {
  date: string;
  previous_date: string | null;
  /** `baseline` on the first run, `settled` on a newer date, `skipped` for a repeat. */
  outcome: string;
  moved: number;
  kept: number;
  missed_days: number;
};

/** F7: mirrors the backend `BackupSummary` returned by `create_backup`. */
export type BackupSummary = {
  path: string;
  bytes: number;
  sha256: string;
  schema_version: number;
};

/** F7: read-only metadata returned by `inspect_backup`. */
export type BackupInspection = {
  path: string;
  bytes: number;
  application_id: number;
  schema_version: number;
  tasks: number;
  archived: number;
  notes: number;
  history: number;
  quick_check: string;
};

/** F7: result of a completed restore, including the automatic safety copy. */
export type RestoreReport = {
  path: string;
  schema_version: number;
  tasks: number;
  archived: number;
  notes: number;
  safety_copy_path: string;
  restart_required: boolean;
};

/** The backup command currently running; `''` when the section is idle. */
export type BackupBusy = '' | 'backup' | 'inspect' | 'restoreCheck' | 'restore';

export type TaskError = { code: string; message: string };
export type CodexStatus = {
  running: boolean;
  grants: string[];
  error: string | null;
  bridge_path: string;
  data_directory: string;
  bridge_available: boolean;
};
export type CodexProgressEvent = {
  task_id: string;
  changed_at: string;
  previous_progress: number;
  new_progress: number;
};
export type Pending = { kind: 'create'; key: string } | { kind: 'edit'; task: Task };
export type BoardMessage = { text: string; hint?: string; tone: 'success' | 'error' };
/** Values frozen when the user copies a card; only kept in this window's memory. */
export type CopySnapshot = {
  token: string;
  sourceId: string;
  title: string;
  description: string;
  progress: number;
};
export type TaskMenu = {
  task: Task;
  x: number;
  y: number;
  plannedDate?: string;
  onRemovePlannedDate?: () => void;
  onQuickSchedule?: (task: Task, target: 'tomorrow' | 'dayAfter' | 'pick') => void;
};
export type PoolContent = (typeof content.pools)[number];

/** Formal pools in board order; the ids also decide which drop targets are valid. */
export const POOL_IDS: readonly PoolId[] = ['todo', 'today', 'must'];

export function poolTitle(pool: string): string {
  return content.pools.find((item) => item.id === pool)?.title ?? pool;
}
