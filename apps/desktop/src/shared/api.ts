import { invoke, isTauri } from '@tauri-apps/api/core';
import { content } from '../content';
import type {
  BackupInspection, BackupSummary, CodexProgressEvent, CodexStatus, Deadline, DueReminder, Note, PlannedPromptRead, PoolId, ReminderEvent, ReminderMode,
  LocalTimeInspection, ReminderOutcome, ReminderState, RestoreReport, ScheduleBlock, ScheduleProjection, ScheduleTimeSelection, Settlement, StartupState, Task, TaskError, TimeOccurrence,
} from './types';

/** All `invoke` calls live here; components and state never talk to the backend directly. */
export function desktopAvailable(): boolean {
  return isTauri();
}

export type StudyMode = 'stopwatch' | 'countdown';

export type StudySessionInput = {
  id: string;
  mode: StudyMode;
  targetSeconds: number | null;
  startedAtMs: number;
  endedAtMs: number;
  completed: boolean;
  source?: 'timer' | 'manual' | 'edited';
  note?: string | null;
};

export type StudyDay = {
  totalMs: number;
  sessions: (StudySessionInput & { durationSeconds: number; dayMs: number })[];
};

export function saveStudySession(session: StudySessionInput): Promise<void> {
  return invoke<void>('save_study_session', { session });
}

export function studyDay(date: string): Promise<StudyDay> {
  return invoke<StudyDay>('study_day', { date });
}

export function deleteStudySession(id: string): Promise<void> {
  return invoke<void>('delete_study_session', { id });
}

export function notifyStudyComplete(targetSeconds: number): Promise<void> {
  return invoke<void>('notify_study_complete', { targetSeconds });
}

export type ActiveStudyStopwatch = { sessionId: string; startedAtMs: number; lastHeartbeatMs: number };
export type StudyTrendDay = { date: string; totalMs: number; sessions: number; goalMet: boolean };
export type StudyTrend = { days: StudyTrendDay[]; totalMs: number; averageMs: number; goalDays: number; currentStreak: number };
export function studyTrend(endDate: string, dayCount: 7 | 30): Promise<StudyTrend> {
  return invoke<StudyTrend>('study_trend', { endDate, dayCount });
}
export function startActiveStudyStopwatch(sessionId: string, startedAtMs: number, nowMs: number): Promise<ActiveStudyStopwatch> {
  return invoke<ActiveStudyStopwatch>('start_active_study_stopwatch', { sessionId, startedAtMs, nowMs });
}
export function heartbeatActiveStudyStopwatch(sessionId: string, nowMs: number): Promise<ActiveStudyStopwatch> {
  return invoke<ActiveStudyStopwatch>('heartbeat_active_study_stopwatch', { sessionId, nowMs });
}
export function activeStudyStopwatch(): Promise<ActiveStudyStopwatch | null> {
  return invoke<ActiveStudyStopwatch | null>('active_study_stopwatch');
}
export function clearActiveStudyStopwatch(sessionId: string): Promise<void> {
  return invoke<void>('clear_active_study_stopwatch', { sessionId });
}
export function settleActiveStudyStopwatch(sessionId: string): Promise<StudySessionInput | null> {
  return invoke<StudySessionInput | null>('settle_active_study_stopwatch', { sessionId });
}
export function stopActiveStudyStopwatch(sessionId: string, endedAtMs: number): Promise<StudySessionInput | null> {
  return invoke<StudySessionInput | null>('stop_active_study_stopwatch', { sessionId, endedAtMs });
}
export type ManualStudySessionInput = { id: string; startedAtMs: number; endedAtMs: number; note?: string | null };
export function manualStudySession(input: ManualStudySessionInput): Promise<StudySessionInput> {
  return invoke<StudySessionInput>('manual_study_session', { ...input, note: input.note ?? null });
}
export function editStudySession(input: ManualStudySessionInput): Promise<StudySessionInput> {
  return invoke<StudySessionInput>('edit_study_session', { ...input, note: input.note ?? null });
}

export type ProgramDiagnostics = {
  executablePath: string;
  databasePath: string;
  runMode: 'isolated-test' | 'portable' | 'standard';
  schemaVersion: number;
  appVersion: string;
  buildEpochSeconds: number;
};

export function programDiagnostics(): Promise<ProgramDiagnostics> {
  return invoke<ProgramDiagnostics>('program_diagnostics');
}

// Read-only Beijing-day/week reports and offline Markdown export.
export type ReviewReport = {
  period: 'day' | 'week';
  date: string;
  startDate: string;
  endDate: string;
  isToday: boolean;
  learning: {
    totalMs: number;
    averageMs: number;
    goalDays: number;
    sessionCount: number;
    longestMs: number;
    days: { date: string; totalMs: number; sessions: number; goalMet: boolean }[];
  };
  completedTasks: ReviewTask[];
  progressedTasks: ReviewTask[];
  returnWarnings: { taskId: string; title: string; progress: number }[];
  markdown: string;
};
type ReviewTask = { taskId: string; title: string; previousProgress: number; newProgress: number; changedAt: string };
export function getReview(date: string, period: ReviewReport['period']): Promise<ReviewReport> {
  return invoke<ReviewReport>('get_review', { date, period });
}
export function exportReview(date: string, period: ReviewReport['period']): Promise<string> {
  return invoke<string>('export_review', { date, period });
}
export function openReviewExportsFolder(): Promise<void> {
  return invoke<void>('open_review_exports_folder');
}

export type NotificationStatus = {
  state: 'confirmed' | 'explicit_failure' | 'unconfirmed' | null;
  kind: 'deadline' | 'study_break' | 'self_test' | null;
  attemptedAtMs: number | null;
  updatedAtMs: number | null;
  reason: string | null;
};
export function getNotificationStatus(): Promise<NotificationStatus> { return invoke<NotificationStatus>('get_notification_status'); }
export function testSystemNotification(): Promise<NotificationStatus> { return invoke<NotificationStatus>('test_system_notification'); }

export function listTasks(): Promise<Task[]> {
  return invoke<Task[]>('list_tasks');
}

export function codexStatus(): Promise<CodexStatus> {
  return invoke<CodexStatus>('codex_status');
}

export function setCodexGrant(taskId: string, granted: boolean): Promise<void> {
  return invoke<void>('set_codex_grant', { taskId, granted });
}

export function resetCodexConnection(): Promise<void> {
  return invoke<void>('reset_codex_connection');
}

export function codexProgressEvents(): Promise<CodexProgressEvent[]> {
  return invoke<CodexProgressEvent[]>('codex_progress_events');
}

export function listArchived(): Promise<Task[]> {
  return invoke<Task[]>('list_archived');
}

export function listTrash(): Promise<Task[]> {
  return invoke<Task[]>('list_trash');
}

export function trashTask(taskId: string, expectedRevision: number): Promise<Task> {
  return invoke<Task>('trash_task', { taskId, expectedRevision });
}

export function archiveTask(taskId: string, expectedRevision: number): Promise<Task> {
  return invoke<Task>('archive_task', { taskId, expectedRevision });
}

export function restoreTask(taskId: string, expectedRevision: number): Promise<Task> {
  return invoke<Task>('restore_task', { taskId, expectedRevision });
}

export function createTask(requestKey: string, title: string, description: string): Promise<Task> {
  return invoke<Task>('create_task', { requestKey, title, description });
}

export function editTask(
  id: string,
  expectedRevision: number,
  title: string,
  description: string,
): Promise<Task> {
  return invoke<Task>('edit_task', { id, expectedRevision, title, description });
}

export function moveTask(taskId: string, targetPool: PoolId, expectedRevision: number): Promise<Task> {
  return invoke<Task>('move_task', { taskId, targetPool, expectedRevision });
}

export function setTaskProgress(taskId: string, expectedRevision: number, progress: number): Promise<Task> {
  return invoke<Task>('set_progress', { taskId, expectedRevision, progress });
}

export function findTaskCreation(requestKey: string): Promise<Task | null> {
  return invoke<Task | null>('find_task_creation', { requestKey });
}

export type CopyTaskInput = {
  sourceId: string;
  targetPool: PoolId;
  copyKey: string;
  snapshot: { title: string; description: string; progress: number };
};

export function copyTask(input: CopyTaskInput): Promise<Task> {
  return invoke<Task>('copy_task', { ...input });
}

export function listNotes(): Promise<Note[]> {
  return invoke<Note[]>('list_notes');
}

export function createNote(title: string, body: string): Promise<Note> {
  return invoke<Note>('create_note', { title, body });
}

/** Permanently deletes one note; tasks and read-only conversion records stay untouched. */
export function deleteNote(noteId: string): Promise<void> {
  return invoke<void>('delete_note', { noteId });
}

/** D2: the note disappears and the returned task becomes a normal todo task. */
export function convertNoteToTask(noteId: string, conversionKey: string): Promise<Task> {
  return invoke<Task>('convert_note_to_task', { noteId, conversionKey });
}

/** D7: the returned note is the inspiration; the task becomes a read-only record. */
export function convertTaskToNote(taskId: string, conversionKey: string): Promise<Note> {
  return invoke<Note>('convert_task_to_note', { taskId, conversionKey });
}

export function listConverted(): Promise<Task[]> {
  return invoke<Task[]>('list_converted');
}

/**
 * EP25: settle the today pool for `today` (a local `YYYY-MM-DD` date). The same
 * date repeats as `skipped` without writing anything, so the caller only has to
 * pass a date it has not confirmed yet.
 */
export function settleNow(today: string): Promise<Settlement> {
  return invoke<Settlement>('settle_now', { today });
}

/**
 * F7: writes a consistent snapshot of the whole database. The backend refuses an
 * existing destination, so the interface never has to decide whether to overwrite.
 */
export function createBackup(destPath: string): Promise<BackupSummary> {
  return invoke<BackupSummary>('create_backup', { destPath });
}

/** F7: read-only validation of a candidate backup; it never writes to the file. */
export function inspectBackup(path: string): Promise<BackupInspection> {
  return invoke<BackupInspection>('inspect_backup', { path });
}

/**
 * F7: replaces the whole database with the backup. The current data is saved as
 * `safety_copy_path` first, and the backend reopens the store before returning.
 */
export function restoreBackup(path: string): Promise<RestoreReport> {
  return invoke<RestoreReport>('restore_backup', { path });
}

/** EP41: every planned block of one task, earliest first. */
export function listBlocks(taskId: string): Promise<ScheduleBlock[]> {
  return invoke<ScheduleBlock[]>('list_blocks', { taskId });
}

/** EP41: blocks whose start falls inside an inclusive `YYYY-MM-DD` window. */
export function listBlocksRange(startDate: string, endDate: string): Promise<ScheduleBlock[]> {
  return invoke<ScheduleBlock[]>('list_blocks_range', { startDate, endDate });
}

export function plannedPrompts(date: string): Promise<PlannedPromptRead> {
  return invoke<PlannedPromptRead>('planned_prompts', { date });
}

export function resolvePlannedPrompt(taskId: string, date: string, expectedRevision: number, outcome: 'move' | 'skip'): Promise<Task> {
  return invoke<Task>('resolve_planned_prompt', { taskId, date, expectedRevision, outcome });
}

/**
 * EP41: `creationKey` makes retries harmless; the backend returns the block it
 * already created when the same key arrives with the same values.
 */
export function createBlock(
  taskId: string, startAt: string, endAt: string, creationKey: string, selection: ScheduleTimeSelection = {},
): Promise<ScheduleBlock> {
  return invoke<ScheduleBlock>('create_block', { taskId, startAt, endAt, creationKey,
    startOccurrence: selection.startOccurrence ?? null, endOccurrence: selection.endOccurrence ?? null, expectedZone: selection.expectedZone ?? null });
}

export function updateBlock(
  id: string, startAt: string, endAt: string, expectedRevision: number, selection: ScheduleTimeSelection = {},
): Promise<ScheduleBlock> {
  return invoke<ScheduleBlock>('update_block', { id, startAt, endAt, expectedRevision,
    startOccurrence: selection.startOccurrence ?? null, endOccurrence: selection.endOccurrence ?? null,
    expectedZone: selection.expectedZone ?? null, preserveDuration: selection.preserveDuration ?? false });
}

export function inspectScheduleTime(value: string): Promise<LocalTimeInspection> {
  return invoke<LocalTimeInspection>('inspect_schedule_time', { value });
}

export function previewScheduleEnd(startAt: string, startOccurrence: TimeOccurrence | null, elapsedMinutes: number, expectedZone: string): Promise<ScheduleProjection> {
  return invoke<ScheduleProjection>('preview_schedule_end', { startAt, startOccurrence, elapsedMinutes, expectedZone });
}

export function scheduleTimeZone(): Promise<string> {
  return invoke<string>('schedule_time_zone');
}

export function deleteBlock(id: string, expectedRevision: number): Promise<void> {
  return invoke<void>('delete_block', { id, expectedRevision });
}

export function removeTaskBlocksFromBeijingDay(taskId: string, date: string, expectedZone: string): Promise<number> {
  return invoke<number>('remove_task_blocks_from_beijing_day', { taskId, date, expectedZone });
}

/** F11b: every task that carries a deadline date, earliest date first. */
export function listDeadlines(): Promise<Deadline[]> {
  return invoke<Deadline[]>('list_deadlines');
}

/** F11b: sets or replaces the task's deadline; `date` is a local `YYYY-MM-DD`. */
export function setDeadline(taskId: string, date: string): Promise<Deadline> {
  return invoke<Deadline>('set_deadline', { taskId, date });
}

/** F11b: removes the task's deadline. Clearing a task without one is `NOT_FOUND`. */
export function clearDeadline(taskId: string): Promise<void> {
  return invoke<void>('clear_deadline', { taskId });
}

/**
 * F11: stores the task's A/B/C reminder choice. Saving the same mode again still
 * bumps `revision`, so a repeat is a real write and not a silent no-op.
 */
export function setReminderMode(taskId: string, mode: ReminderMode): Promise<ReminderState> {
  return invoke<ReminderState>('set_reminder_mode', { taskId, mode });
}

/** F11: every stored reminder choice. A task without a row has the effective mode `C`. */
export function listReminderModes(): Promise<ReminderState[]> {
  return invoke<ReminderState[]>('list_reminder_modes');
}

/** F11: read-only history of reminders that actually fired, earliest first. */
export function listReminderEvents(): Promise<ReminderEvent[]> {
  return invoke<ReminderEvent[]>('list_reminder_events');
}

/**
 * F11: A/B reminders due on `today` (local `YYYY-MM-DD`) that have not fired yet.
 * The backend owns the three-day window, the A/B dedupe and the stop rules, so
 * the interface never re-implements them.
 */
export function dueReminders(today: string): Promise<DueReminder[]> {
  return invoke<DueReminder[]>('due_reminders', { today });
}

/**
 * F11: records that a reminder was presented. Only the backend's five outcomes
 * are accepted; `delivered` is its "已呈现" state, used for the in-app banner.
 */
export function recordReminder(
  taskId: string, dueDate: string, firedOn: string, outcome: ReminderOutcome, expectedMode: ReminderMode,
): Promise<ReminderEvent> {
  return invoke<ReminderEvent>('record_reminder', { taskId, dueDate, firedOn, outcome, expectedMode });
}

/**
 * EP58: reports that a reminder was surfaced by the background startup check.
 * The backend's schema-8 whitelist gained `shown-startup` for this; it persists
 * as the recorded outcome so the startup E2E can tell trigger types apart.
 */
export function startupReminders(): Promise<DueReminder[]> {
  return invoke<DueReminder[]>('startup_reminders');
}

/**
 * EP58: the real Startup-folder entry state. `enabled` is read from the file
 * system, so the switch can never disagree with what Windows will run.
 */
export function getStartup(): Promise<StartupState> {
  return invoke<StartupState>('get_startup');
}

/** EP58: writes or deletes `task-center-background.cmd` in the current user's Startup folder. */
export function setStartup(enabled: boolean): Promise<StartupState> {
  return invoke<StartupState>('set_startup', { enabled });
}

/**
 * F8: ends the process through the same path as the tray "完全退出" item. The
 * expected outcome is that no response arrives because the app is already gone.
 */
export function quitApp(): Promise<void> {
  return invoke<void>('quit_app');
}

export function errorDetails(reason: unknown): TaskError {
  if (reason && typeof reason === 'object' && 'code' in reason && 'message' in reason) {
    return { code: String(reason.code), message: String(reason.message) };
  }
  return { code: 'UNKNOWN', message: content.genericError };
}
