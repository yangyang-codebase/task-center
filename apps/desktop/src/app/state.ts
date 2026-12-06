import { useEffect, useRef, useState, type FormEvent, type PointerEvent as ReactPointerEvent } from 'react';
import { content } from '../content';
import {
  archiveTask as archiveTaskRequest, clearDeadline as clearDeadlineRequest, convertNoteToTask,
  convertTaskToNote as convertTaskToNoteRequest,
  copyTask, createBackup as createBackupRequest, createNote as createNoteRequest, createTask,
  deleteNote as deleteNoteRequest,
  desktopAvailable, dueReminders as dueRemindersRequest, editTask, errorDetails, findTaskCreation,
  getStartup as getStartupRequest,
  inspectBackup as inspectBackupRequest,
  listArchived, listTrash, trashTask as trashTaskRequest, listConverted, listDeadlines, listNotes, listReminderModes, listTasks, moveTask,
  plannedPrompts as plannedPromptsRequest, resolvePlannedPrompt as resolvePlannedPromptRequest,
  quitApp as quitAppRequest, recordReminder as recordReminderRequest,
  restoreBackup as restoreBackupRequest, restoreTask as restoreTaskRequest, setDeadline as setDeadlineRequest,
  setReminderMode as setReminderModeRequest,
  setStartup as setStartupRequest, setTaskProgress, settleNow,
  startupReminders as startupRemindersRequest,
} from '../shared/api';
import { defaultBackupPath, nextBackupPath, rememberBackupDirectory } from '../features/backup/backupPath';
import { reminderKey } from '../features/deadlines/summary';
import {
  POOL_IDS, poolTitle,
  type BackupBusy, type BackupInspection, type BackupSummary, type BoardMessage, type CopySnapshot,
  type Deadline, type DueReminder, type Note, type Pending, type PlannedPrompt, type PoolId, type ReminderMode, type ReminderState,
  type RestoreReport, type StartupState, type Task, type TaskMenu,
} from '../shared/types';

/** 输入框、文本域和可编辑区域内保留系统剪贴板快捷键。 */
function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  return target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.tagName === 'SELECT';
}

/**
 * Local `YYYY-MM-DD` in the OS time zone. The backend reads the same wall clock
 * through SQLite's `localtime`, so both sides agree on where the day boundary is.
 */
function localDateString(date = new Date()): string {
  const year = String(date.getFullYear()).padStart(4, '0');
  const month = String(date.getMonth() + 1).padStart(2, '0');
  const day = String(date.getDate()).padStart(2, '0');
  return `${year}-${month}-${day}`;
}

/** How often an open window compares the local date with the last settled date. */
const SETTLEMENT_POLL_MS = 60_000;
/** The attempt on the new date plus one retry on the next tick; then wait for a new date. */
const SETTLEMENT_MAX_ATTEMPTS = 2;

/**
 * 任务板的唯一一份状态与动作：任务列表、选中／编辑、拖拽移池、进度、提示和剪贴板快照。
 * 组件只通过 props／回调读写这里，API 调用统一走 shared/api.ts。
 */
export function useTaskBoard() {
  const desktop = desktopAvailable();
  const [tasks, setTasks] = useState<Task[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState('');
  const [selected, setSelected] = useState<Task | null>(null);
  const [title, setTitle] = useState('');
  const [description, setDescription] = useState('');
  const [busy, setBusy] = useState(false);
  const [pending, setPending] = useState<Pending | null>(null);
  const [stale, setStale] = useState(false);
  const [notice, setNotice] = useState('');
  const [error, setError] = useState('');
  const [dragging, setDragging] = useState<Task | null>(null);
  const [dragOver, setDragOver] = useState<PoolId | null>(null);
  const [dragPointer, setDragPointer] = useState<{ x: number; y: number } | null>(null);
  const [moving, setMoving] = useState('');
  const [boardMessage, setBoardMessage] = useState<BoardMessage | null>(null);
  const [progressPreview, setProgressPreview] = useState<{ id: string; value: number } | null>(null);
  const [savingProgress, setSavingProgress] = useState('');
  const [pasting, setPasting] = useState(false);
  const [clipboardSnapshot, setClipboardSnapshot] = useState<CopySnapshot | null>(null);
  const [newlyCreatedId, setNewlyCreatedId] = useState('');
  const [menu, setMenu] = useState<TaskMenu | null>(null);
  const [archived, setArchived] = useState<Task[]>([]);
  const [trashed, setTrashed] = useState<Task[]>([]);
  const [trashLoading, setTrashLoading] = useState(false);
  const [trashError, setTrashError] = useState('');
  const [archiveLoaded, setArchiveLoaded] = useState(false);
  const [archiveOpen, setArchiveOpen] = useState(false);
  const [archiveLoading, setArchiveLoading] = useState(false);
  const [archiveError, setArchiveError] = useState('');
  const [archiveNotice, setArchiveNotice] = useState<BoardMessage | null>(null);
  const [notes, setNotes] = useState<Note[]>([]);
  const [notesLoading, setNotesLoading] = useState(true);
  const [notesError, setNotesError] = useState('');
  const [noteTitle, setNoteTitle] = useState('');
  const [noteBody, setNoteBody] = useState('');
  const [inspirationBusy, setInspirationBusy] = useState(false);
  const [convertingNoteId, setConvertingNoteId] = useState('');
  const [deletingNoteId, setDeletingNoteId] = useState('');
  const [inspirationMessage, setInspirationMessage] = useState<BoardMessage | null>(null);
  const [converted, setConverted] = useState<Task[]>([]);
  const [convertedLoading, setConvertedLoading] = useState(true);
  const [convertedError, setConvertedError] = useState('');
  const [backupPath, setBackupPath] = useState('');
  const [backupPathNotice, setBackupPathNotice] = useState('');
  const [restorePath, setRestorePath] = useState('');
  const [backupBusy, setBackupBusy] = useState<BackupBusy>('');
  const [backupMessage, setBackupMessage] = useState<BoardMessage | null>(null);
  const [backupSummary, setBackupSummary] = useState<BackupSummary | null>(null);
  const [backupInspection, setBackupInspection] = useState<BackupInspection | null>(null);
  const [restorePending, setRestorePending] = useState<BackupInspection | null>(null);
  const [restoreReport, setRestoreReport] = useState<RestoreReport | null>(null);
  const [quitConfirming, setQuitConfirming] = useState(false);
  const [quitBusy, setQuitBusy] = useState(false);
  const [quitError, setQuitError] = useState('');
  // EP58: the Startup-folder switch is read from the file system, never from a
  // stored preference. The list below is the due set the background startup check
  // surfaced (the check already recorded it, so `due_reminders` is empty).
  const [startup, setStartup] = useState<StartupState>({ enabled: false, path: '', error: null });
  const [startupBusy, setStartupBusy] = useState(false);
  const [startupMessage, setStartupMessage] = useState<BoardMessage | null>(null);
  const [startupReminderList, setStartupReminderList] = useState<DueReminder[]>([]);
  const [startupReminderDate, setStartupReminderDate] = useState('');
  // F11b: one deadline date per task plus the editor's draft value. The list is
  // read once with the tasks and then kept in sync per write, never re-read whole.
  const [deadlines, setDeadlines] = useState<Deadline[]>([]);
  const [deadlineDate, setDeadlineDate] = useState('');
  // F11: the stored A/B/C choice per task (a missing row means C) and the editor's
  // draft. `dueReminderList` is what the backend says is due today; it is re-read
  // after every write that can change eligibility and never polled on a timer.
  const [reminderModes, setReminderModes] = useState<ReminderState[]>([]);
  const [reminderMode, setReminderMode] = useState<ReminderMode>('C');
  const [dueReminderList, setDueReminderList] = useState<DueReminder[]>([]);
  const [plannedPromptList, setPlannedPromptList] = useState<PlannedPrompt[]>([]);
  const [plannedPromptDate, setPlannedPromptDate] = useState('');
  const [plannedPromptError, setPlannedPromptError] = useState('');
  const [plannedPromptBusy, setPlannedPromptBusy] = useState('');
  // The local date the current due list was read for. A window left open across
  // midnight must not render (or record) yesterday's entries against the new day
  // while the fresh read is still in flight.
  const [dueReminderDate, setDueReminderDate] = useState('');
  // The local today drives the overdue style; the settlement poll refreshes it so
  // a window left open across midnight does not keep yesterday's answer.
  const [todayDate, setTodayDate] = useState(() => localDateString());
  const busyRef = useRef(false);
  const creationKey = useRef<string | null>(null);
  const dragRef = useRef<{ task: Task; pointerId: number; startX: number; startY: number; active: boolean; target: PoolId | null } | null>(null);
  const suppressClickRef = useRef(false);
  const clipboardRef = useRef<CopySnapshot | null>(null);
  const newlyCreatedTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const pointerRef = useRef<{ x: number; y: number } | null>(null);
  const hoverPoolRef = useRef<PoolId | null>(null);
  const settledDateRef = useRef('');
  const settleAttemptRef = useRef<{ date: string; attempts: number } | null>(null);
  const settlingRef = useRef(false);
  const backupPathEdited = useRef(false);
  // Monotonic token for `due_reminders` reads: a slower, older answer must not
  // overwrite a newer one when two writes complete close together.
  const dueRequestRef = useRef(0);
  const startupRequestRef = useRef(0);
  const plannedRequestRef = useRef(0);
  const plannedSettlementRefreshRef = useRef(false);
  const plannedRetryRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const deadlineByTask = new Map(deadlines.map((item) => [item.task_id, item.deadline_date]));
  const deadlineOf = (taskId: string): string => deadlineByTask.get(taskId) ?? '';
  const reminderModeOf = (taskId: string): ReminderMode =>
    reminderModes.find((item) => item.task_id === taskId)?.mode ?? 'C';
  const dirty = selected
    ? title !== selected.title || description !== selected.description
      || deadlineDate !== deadlineOf(selected.id) || reminderMode !== reminderModeOf(selected.id)
    : title !== '' || description !== '' || deadlineDate !== '' || reminderMode !== 'C';

  useEffect(() => {
    let active = true;
    if (!desktop) {
      setLoading(false);
      setLoadError(content.desktopMissing);
      setNotesLoading(false);
      setNotesError(content.desktopMissing);
      setConvertedLoading(false);
      setConvertedError(content.desktopMissing);
      return () => { active = false; };
    }
    listTasks().then((items) => {
      if (active) { setTasks(items); setLoadError(''); }
    }).catch((reason: unknown) => {
      if (active) setLoadError(errorDetails(reason).message);
    }).finally(() => { if (active) setLoading(false); });
    // The archive count is not required for the three pools; the archive panel
    // reports its own read error and retries when the user opens it.
    listArchived().then((items) => {
      if (active) { setArchived(items); setArchiveLoaded(true); }
    }).catch(() => {});
    // A deadline read failure only drops the badges (the board stays usable), but
    // it is logged so a broken command is not invisible in a manual run.
    listDeadlines().then((items) => {
      if (active) setDeadlines(items);
    }).catch((reason: unknown) => {
      const failure = errorDetails(reason);
      console.error(`[deadline] list failed code=${failure.code} message=${failure.message}`);
    });
    // F11: the mode list is additive; a failure leaves every task on the default C
    // and is logged instead of blocking the board.
    listReminderModes().then((items) => {
      if (active) setReminderModes(items);
    }).catch((reason: unknown) => {
      const failure = errorDetails(reason);
      console.error(`[reminder] mode list failed code=${failure.code} message=${failure.message}`);
    });
    // EP58: the switch mirrors the real Startup-folder file; a read failure is
    // shown in the section but does not block the board.
    getStartupRequest().then((state) => {
      if (active) setStartup(state);
    }).catch((reason: unknown) => {
      if (!active) return;
      const failure = errorDetails(reason);
      setStartupMessage({ tone: 'error', text: `${content.startupStateFailed}${failure.message}` });
    });
    // A background launch caches entries until the banner can render and report
    // them; reading the cache also covers an event sent before the page mounts.
    void readStartupReminders();
    listNotes().then((items) => {
      if (active) { setNotes(items); setNotesError(''); }
    }).catch((reason: unknown) => {
      if (active) setNotesError(errorDetails(reason).message);
    }).finally(() => { if (active) setNotesLoading(false); });
    listConverted().then((items) => {
      if (active) { setConverted(items); setConvertedError(''); }
    }).catch((reason: unknown) => {
      if (active) setConvertedError(errorDetails(reason).message);
    }).finally(() => { if (active) setConvertedLoading(false); });
    return () => { active = false; startupRequestRef.current += 1; };
  }, [desktop]);

  // F11: the A/B entries are due for one local date at a time. Re-reading on the
  // day change is enough; unlike settlement this is not a write and needs no
  // retry bookkeeping, only the stale-answer guard inside `readDueReminders`.
  useEffect(() => {
    if (!desktop) return;
    void readDueReminders();
  }, [desktop, todayDate]);

  /**
   * F7: the default backup name is generated from the local date and the documents
   * directory. A build without the `core:path` permission gets an explanation
   * instead of a broken path; a user-typed path is never overwritten.
   */
  useEffect(() => {
    if (!desktop) return;
    let active = true;
    defaultBackupPath().then((result) => {
      if (!active || backupPathEdited.current) return;
      setBackupPath(result.path);
      setBackupPathNotice(result.warning);
    }).catch((reason: unknown) => {
      if (!active) return;
      setBackupPathNotice(reason instanceof Error ? reason.message : content.genericError);
    });
    return () => { active = false; };
  }, [desktop]);

  /**
   * EP25: the backend settles once at startup, but the window can stay open across
   * midnight or wake from sleep. The window only compares the local date with the
   * last confirmed settlement date, so a sleep, a long gap or a clock jump needs no
   * tick counting: the first tick after the date moved settles. Focus and
   * visibility checks only shorten the wait after a wake or restore.
   */
  useEffect(() => {
    if (!desktop) return;
    // The startup path already settled today; seeding the marker keeps the first
    // ticks of a normal launch from calling `settle_now` for the same date again.
    settledDateRef.current = localDateString();
    const check = () => { void checkSettlement(); };
    const onVisible = () => { if (document.visibilityState === 'visible') check(); };
    const timer = window.setInterval(check, SETTLEMENT_POLL_MS);
    window.addEventListener('focus', check);
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener('focus', check);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [desktop]);

  useEffect(() => {
    const follow = (event: PointerEvent) => { pointerRef.current = { x: event.clientX, y: event.clientY }; };
    const leave = () => { pointerRef.current = null; };
    window.addEventListener('pointermove', follow, { passive: true });
    document.documentElement.addEventListener('pointerleave', leave);
    return () => {
      window.removeEventListener('pointermove', follow);
      document.documentElement.removeEventListener('pointerleave', leave);
    };
  }, []);

  useEffect(() => {
    if (!menu) return;
    const closeOnEscape = (event: KeyboardEvent) => { if (event.key === 'Escape') setMenu(null); };
    window.addEventListener('keydown', closeOnEscape);
    return () => window.removeEventListener('keydown', closeOnEscape);
  }, [menu]);

  useEffect(() => {
    if (!archiveOpen) return;
    const closeOnEscape = (event: KeyboardEvent) => { if (event.key === 'Escape') setArchiveOpen(false); };
    window.addEventListener('keydown', closeOnEscape);
    return () => window.removeEventListener('keydown', closeOnEscape);
  }, [archiveOpen]);

  useEffect(() => () => {
    if (newlyCreatedTimerRef.current) clearTimeout(newlyCreatedTimerRef.current);
  }, []);

  async function readTasks(): Promise<Task[]> {
    const items = await listTasks();
    setTasks(items);
    setLoadError('');
    return items;
  }

  /** F11b: only used where the whole store may have changed (restore, read retry). */
  async function readDeadlines(): Promise<Deadline[]> {
    const items = await listDeadlines();
    setDeadlines(items);
    return items;
  }

  /** F11: same "whole store changed" reload for the stored reminder choices. */
  async function readReminderModes(): Promise<ReminderState[]> {
    const items = await listReminderModes();
    setReminderModes(items);
    return items;
  }

  /**
   * F11: re-reads the reminders due today. The backend owns the three-day window,
   * the A/B dedupe and the stop rules; the request token drops an answer that
   * arrived after a newer request, so two quick writes cannot paint an older set.
   */
  async function readDueReminders(): Promise<void> {
    const request = dueRequestRef.current + 1;
    dueRequestRef.current = request;
    const date = localDateString();
    try {
      const items = await dueRemindersRequest(date);
      if (request === dueRequestRef.current) {
        setDueReminderList(items);
        setDueReminderDate(date);
      }
    } catch (reason) {
      const failure = errorDetails(reason);
      console.error(`[reminder] due list failed code=${failure.code} message=${failure.message}`);
    }
    await readStartupReminders();
  }

  /**
   * EP58: re-reads the entries the background startup check surfaced. A CHECK
   * from a second launch updates the list on the primary while its window is
   * hidden, so the window's focus/visibility event re-reads it before the banner
   * renders. Outside a startup launch the backend returns an empty list.
   */
  async function readStartupReminders(): Promise<void> {
    const request = ++startupRequestRef.current;
    const date = localDateString();
    try {
      const items = await startupRemindersRequest();
      if (request === startupRequestRef.current && date === localDateString()) {
        setStartupReminderList(items);
        setStartupReminderDate(date);
      }
    } catch (reason) {
      const failure = errorDetails(reason);
      console.error(`[startup] reminder list failed code=${failure.code} message=${failure.message}`);
    }
  }

  function deferPlannedPrompts() {
    if (plannedRetryRef.current) return;
    plannedRetryRef.current = setTimeout(() => {
      plannedRetryRef.current = undefined;
      if (busyRef.current) { deferPlannedPrompts(); return; }
      void readPlannedPrompts(localDateString());
    }, 250);
  }

  async function readPlannedPrompts(date: string): Promise<void> {
    const request = ++plannedRequestRef.current;
    try {
      const result = await plannedPromptsRequest(date);
      if (result.settled) plannedSettlementRefreshRef.current = true;
      if (request !== plannedRequestRef.current || localDateString() !== date) {
        // Even a superseded read may have performed the day's settlement. Ensure
        // another visible read refreshes the board instead of losing that fact.
        if (result.settled) deferPlannedPrompts();
        return;
      }
      if (plannedSettlementRefreshRef.current) {
        if (busyRef.current) { deferPlannedPrompts(); return; }
        // Do not publish a stale task list over an edit or an Agent refresh.
        busyRef.current = true;
        setBusy(true);
        try {
          const fresh = await listTasks();
          if (request !== plannedRequestRef.current || localDateString() !== date) return;
          setTasks(fresh);
          setSelected((previous) => previous ? fresh.find((task) => task.id === previous.id) ?? previous : previous);
          plannedSettlementRefreshRef.current = false;
        } finally {
          busyRef.current = false;
          setBusy(false);
        }
      }
      if (request !== plannedRequestRef.current || localDateString() !== date) return;
      setPlannedPromptList(result.items);
      setPlannedPromptDate(date);
      setPlannedPromptError('');
    } catch (reason) {
      if (request !== plannedRequestRef.current) return;
      const failure = errorDetails(reason);
      if (failure.code === 'DATE_CHANGED') return;
      setPlannedPromptError(`${content.plannedPromptReadFailed}${failure.message}`);
    }
  }

  // A normal opening or an already-running window being shown can reveal today's
  // plans. Merely reading never records a choice or moves a task.
  useEffect(() => {
    if (!desktop) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const refresh = (shownByHost = false) => {
      if (!active || (!shownByHost && document.visibilityState !== 'visible')) return;
      if (timer) clearTimeout(timer);
      if (busyRef.current) { timer = setTimeout(() => refresh(shownByHost), 250); return; }
      void readPlannedPrompts(localDateString());
    };
    const onVisible = () => { if (document.visibilityState === 'visible') refresh(); };
    const onFocus = () => refresh();
    // The backend knows whether the native window is visible; WebView visibility
    // can lag or omit an event after the tray or single-instance path shows it.
    const onShown = () => refresh(true);
    refresh();
    window.addEventListener('focus', onFocus);
    window.addEventListener('task-center:startup-check', onFocus);
    window.addEventListener('task-center:window-shown', onShown);
    window.addEventListener('task-center:schedule-zone-changed', onFocus);
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      active = false;
      plannedRequestRef.current += 1;
      if (timer) clearTimeout(timer);
      if (plannedRetryRef.current) { clearTimeout(plannedRetryRef.current); plannedRetryRef.current = undefined; }
      window.removeEventListener('focus', onFocus);
      window.removeEventListener('task-center:startup-check', onFocus);
      window.removeEventListener('task-center:window-shown', onShown);
      window.removeEventListener('task-center:schedule-zone-changed', onFocus);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [desktop, todayDate]);

  // EP58: a hidden window can be shown by a CHECK wake-up without remounting the
  // page. The backend shows it and dispatches a DOM event; the listener re-reads
  // the surfaced list so the banner appears even when the OS
  // does not move focus to the window. The banner dedupes by reminder key and the
  // backend by natural key, so a repeated read is harmless.
  useEffect(() => {
    if (!desktop) return;
    const refresh = () => {
      setTodayDate(localDateString());
      void readStartupReminders();
    };
    const onVisible = () => { if (document.visibilityState === 'visible') refresh(); };
    window.addEventListener('task-center:startup-check', refresh);
    window.addEventListener('focus', refresh);
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      window.removeEventListener('task-center:startup-check', refresh);
      window.removeEventListener('focus', refresh);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [desktop]);

  // Agent writes and startup checks can arrive outside the current board state.
  // Wait for a local operation, then refresh without discarding editor text.
  useEffect(() => {
    if (!desktop) return;
    let active = true;
    let sequence = 0;
    let retry: ReturnType<typeof setTimeout> | undefined;
    const refresh = async () => {
      if (!active) return;
      if (retry) { clearTimeout(retry); retry = undefined; }
      if (busyRef.current) {
        retry = setTimeout(() => { void refresh(); }, 250);
        return;
      }
      // Hold the same local-operation guard through both reads and state
      // publication, so a completed manual edit cannot be replaced by a stale
      // response that started before it.
      busyRef.current = true;
      setBusy(true);
      const current = ++sequence;
      try {
        const [items, archiveItems] = await Promise.all([listTasks(), listArchived()]);
        if (!active || current !== sequence) return;
        setTasks(items);
        setArchived(archiveItems);
        setArchiveLoaded(true);
        setSelected((previous) => (previous ? items.find((item) => item.id === previous.id) ?? previous : previous));
        await readDueReminders();
      } catch {
        if (active && current === sequence) setBoardMessage({ tone: 'error', text: content.codexRefreshFailed });
      } finally {
        busyRef.current = false;
        setBusy(false);
      }
    };
    const changed = () => { void refresh(); };
    window.addEventListener('task-center:codex-progress', changed);
    window.addEventListener('task-center:startup-check', changed);
    window.addEventListener('task-center:window-shown', changed);
    return () => {
      active = false;
      if (retry) clearTimeout(retry);
      window.removeEventListener('task-center:codex-progress', changed);
      window.removeEventListener('task-center:startup-check', changed);
      window.removeEventListener('task-center:window-shown', changed);
    };
  }, [desktop]);

  /** Re-reads the board after a successful settlement; the editor keeps its text. */
  async function refreshAfterSettlement() {
    try {
      const items = await readTasks();
      setSelected((previous) => (previous ? items.find((item) => item.id === previous.id) ?? previous : previous));
    } catch (reason) {
      const failure = errorDetails(reason);
      console.error(`[settlement] list refresh failed code=${failure.code} message=${failure.message}`);
    }
  }

  /**
   * Settles only when the local date moved past the last confirmed date. The backend
   * owns the watermark and treats a repeated date as `skipped`, so a tick can never
   * move a task twice; the frontend marker only avoids pointless calls. One failed
   * attempt is retried on the next tick, then the day is left alone (no error storm)
   * until the local date changes again.
   */
  async function checkSettlement() {
    if (!desktop || settlingRef.current) return;
    const today = localDateString();
    setTodayDate(today);
    if (today <= settledDateRef.current) return;
    const previousAttempts = settleAttemptRef.current?.date === today ? settleAttemptRef.current.attempts : 0;
    if (previousAttempts >= SETTLEMENT_MAX_ATTEMPTS) return;
    settlingRef.current = true;
    settleAttemptRef.current = { date: today, attempts: previousAttempts + 1 };
    try {
      const settlement = await settleNow(today);
      settledDateRef.current = today;
      settleAttemptRef.current = null;
      if (settlement.outcome !== 'skipped') await refreshAfterSettlement();
    } catch (reason) {
      const failure = errorDetails(reason);
      const attempts = previousAttempts + 1;
      const retry = attempts < SETTLEMENT_MAX_ATTEMPTS ? 'retrying on the next tick' : 'waiting for the next local date';
      console.error(`[settlement] date=${today} attempt=${attempts} code=${failure.code} message=${failure.message}; ${retry}`);
    } finally {
      settlingRef.current = false;
    }
  }

  async function readArchived(): Promise<Task[]> {
    const items = await listArchived();
    setArchived(items);
    setArchiveLoaded(true);
    return items;
  }

  async function readNotes(): Promise<Note[]> {
    const items = await listNotes();
    setNotes(items);
    setNotesError('');
    return items;
  }

  async function readConverted(): Promise<Task[]> {
    const items = await listConverted();
    setConverted(items);
    setConvertedError('');
    return items;
  }

  function retryNotes() {
    if (busyRef.current || notesLoading) return;
    setNotesLoading(true);
    setNotesError('');
    readNotes()
      .catch((reason: unknown) => setNotesError(errorDetails(reason).message))
      .finally(() => setNotesLoading(false));
  }

  function retryConverted() {
    if (busyRef.current || convertedLoading) return;
    setConvertedLoading(true);
    setConvertedError('');
    readConverted()
      .catch((reason: unknown) => setConvertedError(errorDetails(reason).message))
      .finally(() => setConvertedLoading(false));
  }

  async function reloadAfterArchiveChange() {
    try { await readTasks(); } catch (reason) { setLoadError(errorDetails(reason).message); }
    try { await readArchived(); } catch (reason) { setArchiveError(errorDetails(reason).message); }
  }

  function loadArchive() {
    setArchiveLoading(true);
    setArchiveError('');
    readArchived()
      .catch((reason: unknown) => setArchiveError(errorDetails(reason).message))
      .finally(() => setArchiveLoading(false));
  }

  function openArchive() {
    if (locked || loadError || dragging) return;
    setMenu(null);
    setArchiveOpen(true);
    setArchiveNotice(null);
    loadArchive();
  }

  function closeArchive() {
    setArchiveOpen(false);
    setArchiveError('');
    setArchiveNotice(null);
    setProgressPreview(null);
  }

  function retryArchive() {
    if (archiveLoading) return;
    setArchiveNotice(null);
    loadArchive();
  }

  async function loadTrash() {
    if (busyRef.current || trashLoading) return;
    setTrashLoading(true);
    setTrashError('');
    setArchiveNotice(null);
    try { setTrashed(await listTrash()); }
    catch (reason) { setTrashError(errorDetails(reason).message); }
    finally { setTrashLoading(false); }
  }

  async function trashTask(task: Task) {
    if (busyRef.current || pending) return;
    busyRef.current = true;
    setBusy(true);
    setMenu(null);
    setBoardMessage(null);
    try {
      const deleted = await trashTaskRequest(task.id, task.revision);
      setTasks((previous) => previous.filter((item) => item.id !== deleted.id));
      setArchived((previous) => previous.filter((item) => item.id !== deleted.id));
      setTrashed((previous) => [deleted, ...previous.filter((item) => item.id !== deleted.id)]);
      if (selected?.id === deleted.id) {
        setSelected(null);
        setTitle('');
        setDescription('');
        setDeadlineDate('');
        setReminderMode('C');
        setStale(false);
        setError('');
        setNotice('');
      }
      await readDueReminders();
      window.dispatchEvent(new Event('task-center:codex-grants'));
      setBoardMessage({ tone: 'success', text: content.trashSuccess });
    } catch (reason) {
      setBoardMessage({ tone: 'error', text: `${content.trashFailed}${errorDetails(reason).message}` });
      await reloadAfterArchiveChange();
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function retryRead() {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      try { await readTasks(); } catch (reason) { setLoadError(errorDetails(reason).message); }
      // The deadline list is loaded with the tasks, so a retry re-reads it too.
      try { await readDeadlines(); } catch (reason) {
        console.error(`[deadline] read retry failed code=${errorDetails(reason).code}`);
      }
      try { await readReminderModes(); } catch (reason) {
        console.error(`[reminder] read retry failed code=${errorDetails(reason).code}`);
      }
      await readDueReminders();
    } finally { busyRef.current = false; setBusy(false); }
  }

  function switchEditor(task: Task | null) {
    if (busyRef.current || pending || dragging) return false;
    if (dirty && !window.confirm(content.discardConfirm)) return false;
    setSelected(task);
    setTitle(task?.title ?? '');
    setDescription(task?.description ?? '');
    setDeadlineDate(task ? deadlineOf(task.id) : '');
    setReminderMode(task ? reminderModeOf(task.id) : 'C');
    creationKey.current = null;
    setStale(false);
    setError('');
    setNotice('');
    return true;
  }

  /**
   * 保留全局的创建倒序；移动只改所在池，不改变列表顺序。
   * 幂等重试（find_task_creation／copy_task）可能返回已归档或已转换的记录：
   * 这类任务不属于三池，不能插回列表，改为刷新列表与存储对齐并返回 false。
   */
  function saveTask(task: Task): boolean {
    if (task.archived_at !== null || task.converted_at !== null) {
      void reloadAfterArchiveChange();
      return false;
    }
    setTasks((previous) => {
      const exists = previous.some((item) => item.id === task.id);
      return exists ? previous.map((item) => (item.id === task.id ? task : item)) : [task, ...previous];
    });
    return true;
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!desktop || busyRef.current || pending || stale || loadError) return;
    busyRef.current = true;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      if (selected) {
        if (!dirty) { setNotice(content.noChanges); return; }
        const wantedDeadline = deadlineDate;
        const wantedMode = reminderMode;
        const saved = await editTask(selected.id, selected.revision, title, description);
        saveTask(saved);
        setSelected(saved);
        // The task content, the deadline and the reminder choice live in different
        // tables, so the form saves the task first and then applies only the values
        // that actually changed.
        if (wantedDeadline !== deadlineOf(saved.id) && !(await persistDeadline(saved.id, wantedDeadline))) return;
        if (wantedMode !== reminderModeOf(saved.id) && !(await persistReminderMode(saved.id, wantedMode))) return;
        await readDueReminders();
        setNotice(content.editSuccess);
        setBoardMessage({ tone: 'success', text: content.editSuccess });
      } else {
        const key = creationKey.current ?? crypto.randomUUID();
        creationKey.current = key;
        const wantedDeadline = deadlineDate;
        const wantedMode = reminderMode;
        const created = await createTask(key, title, description);
        saveTask(created);
        creationKey.current = null;
        setTitle('');
        setDescription('');
        setDeadlineDate('');
        setReminderMode('C');
        if (wantedDeadline && !(await persistDeadline(created.id, wantedDeadline, content.deadlineRetryHint))) return;
        if (wantedMode !== 'C' && !(await persistReminderMode(created.id, wantedMode, content.reminderRetryHint))) return;
        await readDueReminders();
        setNewlyCreatedId(created.id);
        if (newlyCreatedTimerRef.current) clearTimeout(newlyCreatedTimerRef.current);
        newlyCreatedTimerRef.current = setTimeout(() => {
          setNewlyCreatedId((current) => (current === created.id ? '' : current));
        }, 1500);
        setNotice(content.createSuccess);
        setBoardMessage({ tone: 'success', text: `${content.createSuccess}已加入待办 · 可直接拖入今日` });
      }
    } catch (reason) {
      const failure = errorDetails(reason);
      setError(failure.message);
      if (failure.code === 'VALIDATION') return;
      if (selected && (failure.code === 'CONFLICT' || failure.code === 'NOT_FOUND')) {
        setStale(true);
      } else if (selected) {
        setPending({ kind: 'edit', task: selected });
      } else if (creationKey.current) {
        setPending({ kind: 'create', key: creationKey.current });
      }
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  /** F11b: one local list update after a deadline write; the table is never re-read whole. */
  function rememberDeadline(deadline: Deadline) {
    setDeadlines((previous) => [
      ...previous.filter((item) => item.task_id !== deadline.task_id),
      deadline,
    ].sort((left, right) => left.deadline_date.localeCompare(right.deadline_date) || left.task_id.localeCompare(right.task_id)));
  }

  function forgetDeadline(taskId: string) {
    setDeadlines((previous) => previous.filter((item) => item.task_id !== taskId));
  }

  /**
   * Applies the editor's date to one task; `''` clears the deadline. A missing row
   * on clear (`NOT_FOUND`) means the list was already stale, which is the state the
   * caller wants, so it is not reported as a failure. Returns false after showing
   * the failure, leaving the form value in place for a retry.
   */
  async function persistDeadline(taskId: string, date: string, hint = ''): Promise<boolean> {
    try {
      if (date) {
        rememberDeadline(await setDeadlineRequest(taskId, date));
      } else {
        try {
          await clearDeadlineRequest(taskId);
        } catch (reason) {
          if (errorDetails(reason).code !== 'NOT_FOUND') throw reason;
        }
        forgetDeadline(taskId);
      }
      return true;
    } catch (reason) {
      const failure = errorDetails(reason);
      setError(`${content.deadlineSaveFailed}${failure.message}${hint ? ` ${hint}` : ''}`);
      return false;
    }
  }

  /**
   * F11: one local list update after a mode write; the whole table is never
   * re-read for a single save.
   */
  function rememberReminderMode(state: ReminderState) {
    setReminderModes((previous) => [
      ...previous.filter((item) => item.task_id !== state.task_id),
      state,
    ]);
  }

  /**
   * F11: stores the editor's A/B/C choice for one task. The caller only calls it
   * after seeing a difference; the backend bumps the revision on every write,
   * including saving the same mode again, so this is a real save either way.
   */
  async function persistReminderMode(taskId: string, mode: ReminderMode, hint = ''): Promise<boolean> {
    try {
      rememberReminderMode(await setReminderModeRequest(taskId, mode));
      return true;
    } catch (reason) {
      const failure = errorDetails(reason);
      setError(`${content.reminderSaveFailed}${failure.message}${hint ? ` ${hint}` : ''}`);
      return false;
    }
  }

  /** Clears the deadline of the selected task; with nothing stored it only empties the input. */
  async function clearDeadline() {
    if (!desktop || busyRef.current || pending || stale) return;
    const task = selected;
    const stored = task ? deadlineOf(task.id) : '';
    if (!task || !stored) {
      setDeadlineDate('');
      setNotice('');
      setError('');
      return;
    }
    busyRef.current = true;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      try {
        await clearDeadlineRequest(task.id);
      } catch (reason) {
        if (errorDetails(reason).code !== 'NOT_FOUND') throw reason;
      }
      forgetDeadline(task.id);
      setDeadlineDate('');
      await readDueReminders();
      setNotice(content.deadlineClearSuccess);
    } catch (reason) {
      setError(`${content.deadlineClearFailed}${errorDetails(reason).message}`);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function checkPending() {
    if (!pending || busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setError('');
    try {
      if (pending.kind === 'create') {
        const task = await findTaskCreation(pending.key);
        if (task) {
          const placed = saveTask(task);
          creationKey.current = null;
          if (!placed) {
            setTitle('');
            setDescription('');
            setNotice(content.checkArchived);
          } else if (task.title === title && task.description === description) {
            setTitle('');
            setDescription('');
            setNotice(content.checkFound);
          } else {
            setError(content.checkCreateChanged);
          }
        } else {
          setNotice(content.checkNotFound);
        }
      } else {
        const items = await readTasks();
        const task = items.find((item) => item.id === pending.task.id);
        if (!task) { setStale(true); setError(content.missing); }
        else if (task.revision > pending.task.revision && task.title === title && task.description === description) {
          setSelected(task);
          setNotice(content.checkFound);
        } else if (task.revision === pending.task.revision) {
          setNotice(content.checkNotFound);
        } else {
          setStale(true);
          setError(content.checkChanged);
        }
      }
      setPending(null);
    } catch (reason) {
      setError(errorDetails(reason).message);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function loadLatest() {
    if (!selected || busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const items = await readTasks();
      const latest = items.find((item) => item.id === selected.id);
      if (!latest) { setError(content.missing); return; }
      setSelected(latest);
      setTitle(latest.title);
      setDescription(latest.description);
      setDeadlineDate(deadlineOf(latest.id));
      setReminderMode(reminderModeOf(latest.id));
      setStale(false);
      setError('');
      setNotice(content.latestLoaded);
    } catch (reason) { setError(errorDetails(reason).message); }
    finally { busyRef.current = false; setBusy(false); }
  }

  const locked = busy || pending !== null || inspirationBusy || backupBusy !== '';
  // Never show a list read for another local date; the day-change effect replaces
  // it as soon as the fresh answer arrives.
  const dueRemindersForToday = dueReminderDate === todayDate ? dueReminderList : [];
  // Keep startup entries available to this window after their render is recorded;
  // merge with the due list by key so a CHECK cannot paint the same entry twice.
  const startupRemindersForToday = startupReminderDate === todayDate ? startupReminderList : [];
  const dueKeys = new Set(dueRemindersForToday.map(reminderKey));
  const activeReminderTasks = new Set(tasks.filter((task) =>
    task.progress < 100 && task.archived_at === null && task.converted_at === null).map((task) => task.id));
  const remindersForToday = [
    ...dueRemindersForToday,
    ...startupRemindersForToday.filter((reminder) => !dueKeys.has(reminderKey(reminder))),
  ].filter((reminder) => activeReminderTasks.has(reminder.task_id));
  const plannedForToday = plannedPromptDate === todayDate ? plannedPromptList.flatMap((item) => {
    const task = tasks.find((candidate) => candidate.id === item.task_id);
    return task && task.pool === 'todo' && task.progress < 100 && task.archived_at === null && task.converted_at === null
      ? [{ ...item, title: task.title, revision: task.revision }]
      : [];
  }) : [];

  useEffect(() => {
    if (!desktop) return;
    function handleKeyDown(event: KeyboardEvent) {
      if (event.key === 'Escape' && clipboardRef.current && !menu && !archiveOpen && !quitConfirming) {
        const hasDialog = Boolean(document.querySelector('dialog[open], [role="dialog"]'));
        if (!hasDialog) {
          event.preventDefault();
          clearClipboard();
          setBoardMessage(null);
          return;
        }
      }
      if (!event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return;
      const key = event.key.toLowerCase();
      if (key !== 'c' && key !== 'v') return;
      if (isEditableTarget(event.target) || locked || loadError) return;
      event.preventDefault();
      if (key === 'c') copySelected();
      else void pasteAtPointer();
    }
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [desktop, locked, loadError, selected, menu, archiveOpen, quitConfirming]);

  function clearClipboard() {
    clipboardRef.current = null;
    setClipboardSnapshot(null);
  }

  /** 记录复制那一刻的卡片内容；只留在当前窗口内存，不落库。 */
  function copyTaskSnapshot(task: Task) {
    if (busyRef.current || pending) return;
    const next: CopySnapshot = {
      token: crypto.randomUUID(),
      sourceId: task.id,
      title: task.title,
      description: task.description,
      progress: task.progress,
    };
    clipboardRef.current = next;
    setClipboardSnapshot(next);
    setMenu(null);
    setBoardMessage({
      tone: 'success',
      text: `${content.copySuccessPrefix}${task.title}${content.copySuccessSuffix}`,
    });
  }

  function copySelected() {
    if (busyRef.current || pending) return;
    if (!selected) {
      setBoardMessage({ tone: 'error', text: content.copyNoSelection });
      return;
    }
    copyTaskSnapshot(selected);
  }

  async function pasteIntoPool(target: PoolId) {
    const snapshot = clipboardRef.current;
    if (!snapshot) {
      setBoardMessage({ tone: 'error', text: content.copyNoClipboard });
      return;
    }
    if (busyRef.current || pending) return;
    busyRef.current = true;
    setBusy(true);
    setPasting(true);
    setBoardMessage(null);
    try {
      const copied = await copyTask({
        sourceId: snapshot.sourceId,
        targetPool: target,
        copyKey: `${snapshot.token}-${target}`,
        snapshot: { title: snapshot.title, description: snapshot.description, progress: snapshot.progress },
      });
      if (saveTask(copied)) {
        clearClipboard();
        setBoardMessage({ tone: 'success', text: `${content.pasteSuccessPrefix}${poolTitle(copied.pool)}「${copied.title}」。` });
      } else {
        setBoardMessage({ tone: 'error', text: content.pasteArchived });
      }
    } catch (reason) {
      const failure = errorDetails(reason);
      setBoardMessage({ tone: 'error', text: `${content.pasteFailed}${failure.message}` });
      if (failure.code === 'NOT_FOUND') {
        try { await readTasks(); } catch (refreshReason) { setLoadError(errorDetails(refreshReason).message); }
      }
    } finally {
      busyRef.current = false;
      setBusy(false);
      setPasting(false);
    }
  }

  /** 粘贴到指针当前所在的正式池；同一份快照在同一池的重复粘贴由 copy_key 去重。 */
  async function pasteAtPointer() {
    const snapshot = clipboardRef.current;
    if (!snapshot) {
      setBoardMessage({ tone: 'error', text: content.copyNoClipboard });
      return;
    }
    const point = pointerRef.current;
    const target = (point ? poolAtPoint(point.x, point.y) : null) ?? hoverPoolRef.current;
    if (!target) {
      setBoardMessage({ tone: 'error', text: content.pasteNoPool });
      return;
    }
    await pasteIntoPool(target);
  }

  /** 归档成功后从三池移除并放进归档列表；失败时卡片留在原处。 */
  async function archiveTask(task: Task) {
    if (busyRef.current || pending) return;
    busyRef.current = true;
    setBusy(true);
    setMenu(null);
    setBoardMessage(null);
    try {
      const archivedTask = await archiveTaskRequest(task.id, task.revision);
      setTasks((previous) => previous.filter((item) => item.id !== archivedTask.id));
      setArchived((previous) => [archivedTask, ...previous.filter((item) => item.id !== archivedTask.id)]);
      setArchiveLoaded(true);
      if (selected?.id === archivedTask.id) {
        setSelected(null);
        setTitle('');
        setDescription('');
        setDeadlineDate('');
        setReminderMode('C');
        setStale(false);
        setError('');
        setNotice('');
      }
      await readDueReminders();
      setBoardMessage({
        tone: 'success',
        text: `${content.archiveSuccessPrefix}${archivedTask.title}${content.archiveSuccessSuffix}`,
      });
    } catch (reason) {
      const failure = errorDetails(reason);
      if (failure.code === 'CONFLICT') {
        setBoardMessage({ tone: 'error', text: content.archiveConflict, hint: content.archiveConflictDetail });
        await reloadAfterArchiveChange();
      } else if (failure.code === 'NOT_FOUND') {
        setBoardMessage({ tone: 'error', text: failure.message });
        await reloadAfterArchiveChange();
      } else {
        setBoardMessage({ tone: 'error', text: `${content.archiveFailed}${failure.message}` });
      }
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  /** 恢复固定回到待办，保留最新进度与历史；成功后归档行消失、任务重新出现在待办。 */
  async function restoreArchivedTask(task: Task) {
    if (busyRef.current || pending) return;
    busyRef.current = true;
    setBusy(true);
    setArchiveError('');
    setArchiveNotice(null);
    try {
      const restored = await restoreTaskRequest(task.id, task.revision);
      setArchived((previous) => previous.filter((item) => item.id !== restored.id));
      setTrashed((previous) => previous.filter((item) => item.id !== restored.id));
      saveTask(restored);
      if (selected?.id === restored.id) {
        setSelected(restored);
        setTitle(restored.title);
        setDescription(restored.description);
        setDeadlineDate(deadlineOf(restored.id));
        setReminderMode(reminderModeOf(restored.id));
        setStale(false);
      }
      await readDueReminders();
      const text = `${content.restoreSuccessPrefix}${restored.title}${content.restoreSuccessSuffix}`;
      setArchiveNotice({ tone: 'success', text });
      setBoardMessage({ tone: 'success', text });
      try { await readTasks(); } catch (reason) { setLoadError(errorDetails(reason).message); }
    } catch (reason) {
      const failure = errorDetails(reason);
      if (failure.code === 'CONFLICT') {
        setArchiveError(content.restoreConflict);
        await reloadAfterArchiveChange();
      } else if (failure.code === 'NOT_FOUND') {
        setArchiveError(failure.message);
        await reloadAfterArchiveChange();
      } else {
        setArchiveError(`${content.restoreFailed}${failure.message}`);
      }
      setTrashError(`${content.restoreFailed}${failure.message}`);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  /**
   * Records one note. The title is required and trimmed before sending; the body
   * stays exactly as typed because a note has no separate editing step.
   */
  async function createNote() {
    if (!desktop || busyRef.current || pending || loadError || notesLoading) return;
    const title = noteTitle.trim();
    if (!title) {
      setInspirationMessage({ tone: 'error', text: content.noteTitleRequired });
      return;
    }
    busyRef.current = true;
    setInspirationBusy(true);
    setInspirationMessage(null);
    try {
      const created = await createNoteRequest(title, noteBody);
      setNotes((previous) => [created, ...previous.filter((item) => item.id !== created.id)]);
      setNotesError('');
      setNoteTitle('');
      setNoteBody('');
      setInspirationMessage({ tone: 'success', text: content.noteCreateSuccess });
    } catch (reason) {
      const failure = errorDetails(reason);
      setInspirationMessage({ tone: 'error', text: `${content.noteCreateFailed}${failure.message}` });
    } finally {
      busyRef.current = false;
      setInspirationBusy(false);
    }
  }

  /**
   * 永久删除一条便签：只删便签本身，任务、历史与只读转换记录不变。
   * 失败时便签原样保留；NOT_FOUND 时重读列表，避免显示已删除的条目。
   */
  async function deleteNote(note: Note) {
    if (!desktop || busyRef.current || pending || loadError) return;
    busyRef.current = true;
    setInspirationBusy(true);
    setDeletingNoteId(note.id);
    setInspirationMessage(null);
    try {
      await deleteNoteRequest(note.id);
      setNotes((previous) => previous.filter((item) => item.id !== note.id));
      setNotesError('');
      setInspirationMessage({ tone: 'success', text: content.noteDeleteSuccess });
    } catch (reason) {
      const failure = errorDetails(reason);
      const refreshed = failure.code === 'NOT_FOUND';
      setInspirationMessage({
        tone: 'error',
        text: `${content.noteDeleteFailed}${failure.message}`,
        hint: refreshed ? content.noteDeleteRefreshHint : undefined,
      });
      if (refreshed) {
        try { await readNotes(); } catch (refreshReason) { setNotesError(errorDetails(refreshReason).message); }
      }
    } finally {
      busyRef.current = false;
      setInspirationBusy(false);
      setDeletingNoteId('');
    }
  }

  /** D2：成功后便签消失，返回的新任务直接进入待办列表。失败时便签原样保留。 */
  async function convertNote(note: Note) {
    if (busyRef.current || pending || loadError) return;
    busyRef.current = true;
    setInspirationBusy(true);
    setConvertingNoteId(note.id);
    setInspirationMessage(null);
    try {
      const task = await convertNoteToTask(note.id, crypto.randomUUID());
      setNotes((previous) => previous.filter((item) => item.id !== note.id));
      saveTask(task);
      setInspirationMessage({
        tone: 'success',
        text: `${content.noteConvertSuccessPrefix}${task.title}${content.noteConvertSuccessSuffix}`,
      });
    } catch (reason) {
      const failure = errorDetails(reason);
      const refreshed = failure.code === 'NOT_FOUND';
      setInspirationMessage({
        tone: 'error',
        text: `${content.noteConvertFailed}${failure.message}`,
        hint: refreshed ? content.noteConvertRefreshHint : undefined,
      });
      if (refreshed) {
        try { await readNotes(); } catch (refreshReason) { setNotesError(errorDetails(refreshReason).message); }
      }
    } finally {
      busyRef.current = false;
      setInspirationBusy(false);
      setConvertingNoteId('');
    }
  }

  /**
   * D7：任务变成只读转换记录并生成一条便签。成功后任务离开三池、便签出现在
   * 灵感区、转换记录重读；失败时任务和列表保持可用，过期状态先重读再让用户决定。
   */
  async function convertTaskToNote(task: Task) {
    if (busyRef.current || pending || loadError) return;
    busyRef.current = true;
    setBusy(true);
    setMenu(null);
    setBoardMessage(null);
    setInspirationMessage(null);
    try {
      const note = await convertTaskToNoteRequest(task.id, crypto.randomUUID());
      setTasks((previous) => previous.filter((item) => item.id !== task.id));
      setNotes((previous) => [note, ...previous.filter((item) => item.id !== note.id)]);
      setNotesError('');
      setNotesLoading(false);
      if (selected?.id === task.id) {
        setSelected(null);
        setTitle('');
        setDescription('');
        setDeadlineDate('');
        setReminderMode('C');
        setStale(false);
        setError('');
        setNotice('');
      }
      await readDueReminders();
      try { await readConverted(); } catch (reason) { setConvertedError(errorDetails(reason).message); }
      setBoardMessage({
        tone: 'success',
        text: `${content.convertTaskSuccessPrefix}${note.title}${content.convertTaskSuccessSuffix}`,
      });
    } catch (reason) {
      const failure = errorDetails(reason);
      if (failure.code === 'VALIDATION' || failure.code === 'CONFLICT' || failure.code === 'NOT_FOUND') {
        setBoardMessage({
          tone: 'error',
          text: `${content.convertTaskFailed}${failure.message}`,
          hint: content.convertTaskRetryHint,
        });
        try { await readTasks(); } catch (refreshReason) { setLoadError(errorDetails(refreshReason).message); }
        try { await readNotes(); } catch (refreshReason) { setNotesError(errorDetails(refreshReason).message); }
        try { await readConverted(); } catch (refreshReason) { setConvertedError(errorDetails(refreshReason).message); }
      } else {
        setBoardMessage({ tone: 'error', text: `${content.convertTaskFailed}${failure.message}` });
      }
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  function changeNoteTitle(value: string) {
    setNoteTitle(value);
    setInspirationMessage(null);
  }

  function changeNoteBody(value: string) {
    setNoteBody(value);
    setInspirationMessage(null);
  }

  function poolAtPoint(x: number, y: number): PoolId | null {
    const element = document.elementFromPoint(x, y);
    const value = element?.closest('[data-pool]')?.getAttribute('data-pool');
    return POOL_IDS.find((id) => id === value) ?? null;
  }

  function beginDrag(event: ReactPointerEvent<HTMLButtonElement>, task: Task) {
    if (locked || loadError || event.button !== 0) return;
    suppressClickRef.current = false;
    dragRef.current = { task, pointerId: event.pointerId, startX: event.clientX, startY: event.clientY, active: false, target: null };
    event.currentTarget.setPointerCapture(event.pointerId);
  }

  function updateDrag(event: ReactPointerEvent<HTMLButtonElement>) {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    if (!drag.active) {
      if (Math.abs(event.clientX - drag.startX) < 5 && Math.abs(event.clientY - drag.startY) < 5) return;
      drag.active = true;
      setDragging(drag.task);
      setBoardMessage(null);
    }
    const target = poolAtPoint(event.clientX, event.clientY);
    drag.target = target;
    setDragOver(target && target !== drag.task.pool ? target : null);
    setDragPointer({ x: event.clientX, y: event.clientY });
  }

  function endDrag(event: ReactPointerEvent<HTMLButtonElement>) {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    dragRef.current = null;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    setDragging(null);
    setDragOver(null);
    setDragPointer(null);
    if (!drag.active) return;
    suppressClickRef.current = true;
    if (drag.target && drag.target !== drag.task.pool) void moveTaskTo(drag.task, drag.target);
  }

  function cancelDrag() {
    dragRef.current = null;
    setDragging(null);
    setDragOver(null);
    setDragPointer(null);
  }

  /** 拖拽松手后浏览器还会补一次 click，这里消费掉它以免误改编辑器。 */
  function handleCardClick(task: Task) {
    if (suppressClickRef.current) { suppressClickRef.current = false; return false; }
    return switchEditor(task);
  }

  function openTaskMenu(
    task: Task,
    x: number,
    y: number,
    extra?: Omit<TaskMenu, 'task' | 'x' | 'y'>,
  ) {
    if (locked || loadError || dragging) return;
    setMenu({ task, x, y, ...extra });
  }

  function enterPool(poolId: PoolId) { hoverPoolRef.current = poolId; }
  function leavePool(poolId: PoolId) { if (hoverPoolRef.current === poolId) hoverPoolRef.current = null; }

  async function moveTaskTo(task: Task, targetPool: PoolId) {
    busyRef.current = true;
    setBusy(true);
    setMoving(task.id);
    setBoardMessage(null);
    try {
      const moved = await moveTask(task.id, targetPool, task.revision);
      saveTask(moved);
      setSelected((previous) => (previous && previous.id === moved.id ? moved : previous));
      setBoardMessage({ tone: 'success', text: `${content.moveSuccessPrefix}${poolTitle(moved.pool)}。` });
    } catch (reason) {
      const failure = errorDetails(reason);
      if (failure.code === 'CONFLICT') {
        setBoardMessage({ tone: 'error', text: content.moveConflict, hint: content.moveConflictDetail });
        try { await readTasks(); } catch (refreshReason) { setLoadError(errorDetails(refreshReason).message); }
      } else if (failure.code === 'NOT_FOUND') {
        setBoardMessage({ tone: 'error', text: failure.message });
        try { await readTasks(); } catch (refreshReason) { setLoadError(errorDetails(refreshReason).message); }
      } else {
        setBoardMessage({ tone: 'error', text: `${content.moveFailed}${failure.message}` });
      }
    } finally {
      busyRef.current = false;
      setBusy(false);
      setMoving('');
    }
  }

  /** 拖动中的预览值优先显示；松手失败时清空预览即回到上次成功值。 */
  function progressOf(task: Task): number {
    return progressPreview?.id === task.id ? progressPreview.value : task.progress;
  }

  function previewProgress(task: Task, value: number) {
    setProgressPreview({ id: task.id, value });
    if (task.archived_at !== null) {
      setArchiveError('');
      setArchiveNotice(null);
    } else {
      setBoardMessage(null);
    }
  }

  function cancelProgressPreview() {
    setProgressPreview(null);
  }

  async function commitProgress(task: Task, value: number) {
    if (busyRef.current || value === task.progress) { setProgressPreview(null); return; }
    const archivedTask = task.archived_at !== null;
    busyRef.current = true;
    setBusy(true);
    setSavingProgress(task.id);
    if (archivedTask) setArchiveNotice(null); else setBoardMessage(null);
    try {
      const saved = await setTaskProgress(task.id, task.revision, value);
      setProgressPreview(null);
      if (archivedTask) {
        setArchived((previous) => previous.map((item) => (item.id === saved.id ? saved : item)));
        setArchiveNotice({ tone: 'success', text: `${content.archiveProgressSavedPrefix}${saved.progress}%。` });
      } else {
        saveTask(saved);
        setSelected((previous) => (previous && previous.id === saved.id ? saved : previous));
        // 100% stops A/B eligibility in the backend; re-read so the banner follows.
        await readDueReminders();
        setBoardMessage({ tone: 'success', text: `${content.progressSavedPrefix}${saved.progress}%。` });
      }
    } catch (reason) {
      const failure = errorDetails(reason);
      setProgressPreview(null);
      if (archivedTask) {
        if (failure.code === 'CONFLICT') {
          setArchiveError(content.progressConflict);
          await reloadAfterArchiveChange();
        } else if (failure.code === 'NOT_FOUND') {
          setArchiveError(failure.message);
          await reloadAfterArchiveChange();
        } else {
          setArchiveError(`${content.progressFailed}${failure.message}`);
        }
      } else if (failure.code === 'CONFLICT') {
        setBoardMessage({ tone: 'error', text: content.progressConflict, hint: content.progressConflictDetail });
        try { await readTasks(); } catch (refreshReason) { setLoadError(errorDetails(refreshReason).message); }
      } else if (failure.code === 'NOT_FOUND') {
        setBoardMessage({ tone: 'error', text: failure.message });
        try { await readTasks(); } catch (refreshReason) { setLoadError(errorDetails(refreshReason).message); }
      } else {
        setBoardMessage({ tone: 'error', text: `${content.progressFailed}${failure.message}`, hint: content.progressRevertHint });
      }
    } finally {
      busyRef.current = false;
      setBusy(false);
      setSavingProgress('');
    }
  }

  /** Maps the backup error codes that have a useful next step to the same hint text. */
  function backupErrorHint(code: string): string | undefined {
    if (code === 'BACKUP_NOT_DATABASE' || code === 'BACKUP_FOREIGN' || code === 'BACKUP_CORRUPT') {
      return content.inspectNotBackupHint;
    }
    return undefined;
  }

  function changeBackupPath(value: string) {
    backupPathEdited.current = true;
    setBackupPath(value);
    setBackupPathNotice('');
    setBackupSummary(null);
    setBackupMessage(null);
  }

  /** Editing the restore path invalidates a confirmation made for another file. */
  function changeRestorePath(value: string) {
    setRestorePath(value);
    setBackupInspection(null);
    setRestorePending(null);
    setRestoreReport(null);
    setBackupMessage(null);
  }

  async function backupToFile() {
    if (!desktop || busyRef.current || pending || inspirationBusy || backupBusy !== '') return;
    const path = backupPath.trim();
    if (!path) {
      setBackupMessage({ tone: 'error', text: content.backupPathRequired });
      return;
    }
    busyRef.current = true;
    setBackupBusy('backup');
    setBackupMessage(null);
    setBackupSummary(null);
    setBackupInspection(null);
    setRestorePending(null);
    setRestoreReport(null);
    try {
      const summary = await createBackupRequest(path);
      setBackupSummary(summary);
      setBackupMessage({ tone: 'success', text: content.backupSuccess });
      rememberBackupDirectory(summary.path);
      // A fresh name in the chosen folder keeps the next click from colliding with
      // the file that was just created. The edited folder is preserved.
      const next = nextBackupPath(summary.path);
      if (next) {
        setBackupPath(next);
        setBackupPathNotice('');
        backupPathEdited.current = false;
      } else {
        try {
          const fallback = await defaultBackupPath();
          if (fallback.path) {
            setBackupPath(fallback.path);
            setBackupPathNotice(fallback.warning);
            backupPathEdited.current = false;
          }
        } catch {
          // Only the next suggestion is affected; the completed backup stays visible.
        }
      }
      setRestorePath((previous) => (previous.trim() ? previous : summary.path));
    } catch (reason) {
      const failure = errorDetails(reason);
      setBackupMessage({
        tone: 'error',
        text: `${content.backupFailed}${failure.message}`,
        hint: backupErrorHint(failure.code),
      });
    } finally {
      busyRef.current = false;
      setBackupBusy('');
    }
  }

  async function inspectBackupFile() {
    if (!desktop || busyRef.current || pending || inspirationBusy || backupBusy !== '') return;
    const path = restorePath.trim();
    if (!path) {
      setBackupMessage({ tone: 'error', text: content.backupPathRequired });
      return;
    }
    busyRef.current = true;
    setBackupBusy('inspect');
    setBackupMessage(null);
    setBackupInspection(null);
    setRestorePending(null);
    setRestoreReport(null);
    try {
      const inspection = await inspectBackupRequest(path);
      setBackupInspection(inspection);
      setBackupMessage({ tone: 'success', text: content.inspectSuccess });
    } catch (reason) {
      const failure = errorDetails(reason);
      setBackupMessage({
        tone: 'error',
        text: `${content.inspectFailed}${failure.message}`,
        hint: backupErrorHint(failure.code),
      });
    } finally {
      busyRef.current = false;
      setBackupBusy('');
    }
  }

  /**
   * The first half of restore: validate the file read-only, then show its contents
   * and the replacement warning. Nothing is overwritten until `confirmRestore`.
   */
  async function beginRestore() {
    if (!desktop || busyRef.current || pending || inspirationBusy || backupBusy !== '') return;
    const path = restorePath.trim();
    if (!path) {
      setBackupMessage({ tone: 'error', text: content.backupPathRequired });
      return;
    }
    busyRef.current = true;
    setBackupBusy('restoreCheck');
    setBackupMessage(null);
    setBackupInspection(null);
    setRestorePending(null);
    setRestoreReport(null);
    try {
      const inspection = await inspectBackupRequest(path);
      setBackupInspection(inspection);
      setRestorePending(inspection);
    } catch (reason) {
      const failure = errorDetails(reason);
      setBackupMessage({
        tone: 'error',
        text: `${content.restoreCheckFailed}${failure.message}`,
        hint: backupErrorHint(failure.code),
      });
    } finally {
      busyRef.current = false;
      setBackupBusy('');
    }
  }

  /**
   * The second half of restore. The backend keeps a safety copy and reopens the
   * store before returning, so the four lists are re-read here and the editor is
   * cleared: its task and revision belong to the replaced database.
   */
  async function confirmRestore() {
    const candidate = restorePending;
    if (!desktop || !candidate || busyRef.current || backupBusy !== '') return;
    busyRef.current = true;
    setBackupBusy('restore');
    setBackupMessage(null);
    setRestoreReport(null);
    let restored = false;
    try {
      const report = await restoreBackupRequest(candidate.path);
      restored = true;
      startupRequestRef.current += 1;
      setStartupReminderList([]);
      setStartupReminderDate('');
      plannedRequestRef.current += 1;
      setPlannedPromptList([]);
      setPlannedPromptDate('');
      setPlannedPromptError('');
      setRestorePending(null);
      setBackupInspection(null);
      setBackupSummary(null);
      setRestoreReport(report);
      setBackupMessage({ tone: 'success', text: content.restoreSuccess });
      setBoardMessage(null);
      setInspirationMessage(null);
      setArchiveNotice(null);
      setProgressPreview(null);
      setMenu(null);
      creationKey.current = null;
      setPending(null);
      setSelected(null);
      setTitle('');
      setDescription('');
      setDeadlineDate('');
      setReminderMode('C');
      setStale(false);
      setError('');
      setNotice('');
      try { await readTasks(); } catch (reason) { setLoadError(errorDetails(reason).message); }
      try { await readArchived(); } catch (reason) { setArchiveError(errorDetails(reason).message); }
      try { await readNotes(); } catch (reason) { setNotesError(errorDetails(reason).message); }
      try { await readConverted(); } catch (reason) { setConvertedError(errorDetails(reason).message); }
      // The restored database has its own deadline rows; the old list must not
      // keep painting badges for tasks that no longer exist.
      try { await readDeadlines(); } catch (reason) {
        console.error(`[deadline] reload after restore failed code=${errorDetails(reason).code}`);
      }
      // The reminder choices and today's due set also belong to the replaced file.
      try { await readReminderModes(); } catch (reason) {
        console.error(`[reminder] reload after restore failed code=${errorDetails(reason).code}`);
      }
      await readDueReminders();
    } catch (reason) {
      const failure = errorDetails(reason);
      setBackupMessage({
        tone: 'error',
        text: `${content.restoreFromBackupFailed}${failure.message}`,
      });
    } finally {
      busyRef.current = false;
      setBackupBusy('');
      if (restored && document.visibilityState === 'visible') void readPlannedPrompts(localDateString());
    }
  }

  function cancelRestore() {
    if (busyRef.current) return;
    setRestorePending(null);
    setBackupMessage({ tone: 'success', text: content.restoreCancelled });
  }

  function beginQuit() {
    if (!desktop || quitBusy) return;
    // 两个模态不能同时开：退出确认起来时把归档页收掉，否则一次 Esc 会关掉两个。
    setArchiveOpen(false);
    setQuitError('');
    setQuitConfirming(true);
  }

  function cancelQuit() {
    if (quitBusy) return;
    setQuitConfirming(false);
  }

  /**
   * F8: the expected outcome is that the process exits before this call answers. A
   * resolved call therefore means the app is still running and is reported as such.
   */
  async function confirmQuit() {
    if (!desktop || quitBusy) return;
    setQuitBusy(true);
    setQuitError('');
    try {
      await quitAppRequest();
      setQuitBusy(false);
      setQuitError(content.quitStillRunning);
    } catch (reason) {
      setQuitBusy(false);
      setQuitError(`${content.quitFailed}${errorDetails(reason).message}`);
    }
  }

  /**
   * EP58: creates or deletes the Startup-folder entry. The returned state is the
   * file system's real answer, so the checkbox shows what Windows will actually
   * run; a failure reason stays in the section instead of becoming a board error.
   */
  async function toggleStartup(enabled: boolean) {
    if (!desktop || startupBusy) return;
    setStartupBusy(true);
    setStartupMessage(null);
    try {
      const next = await setStartupRequest(enabled);
      setStartup(next);
      setStartupMessage(next.error
        ? { tone: 'error', text: `${content.startupStateFailed}${next.error}` }
        : { tone: 'success', text: enabled ? content.startupStateEnabled : content.startupStateDisabled });
    } catch (reason) {
      const failure = errorDetails(reason);
      setStartupMessage({ tone: 'error', text: `${content.startupStateFailed}${failure.message}` });
      // Do not keep the user's click if the write was rejected: re-read the file.
      try { setStartup(await getStartupRequest()); } catch { /* keep the last known state */ }
    } finally {
      setStartupBusy(false);
    }
  }

  function changeTitle(value: string) {
    setTitle(value);
    setNotice('');
    setError('');
  }

  function changeDescription(value: string) {
    setDescription(value);
    setNotice('');
    setError('');
  }

  function changeDeadline(value: string) {
    setDeadlineDate(value);
    setNotice('');
    setError('');
  }

  function changeReminderMode(value: ReminderMode) {
    setReminderMode(value);
    setNotice('');
    setError('');
  }

  /**
   * F11: reports one reminder that the banner actually rendered. The backend's
   * schema-8 outcome whitelist is `pending/delivered/failed/unknown/missed`, so
   * the in-app presentation is recorded as `delivered` (its "已呈现" state) rather
   * than the dispatch's `shown-in-app`; that is also what keeps the same-day A and
   * per-deadline B dedupe working after a restart. A failure is logged and never
   * replaces the banner with an error.
   */
  async function recordReminderShown(reminder: DueReminder) {
    try {
      await recordReminderRequest(reminder.task_id, reminder.due_date, todayDate, 'delivered', reminder.mode);
    } catch (reason) {
      const failure = errorDetails(reason);
      console.error(`[reminder] record failed task=${reminder.task_id} code=${failure.code} message=${failure.message}`);
      if (failure.code === 'NO_LONGER_ELIGIBLE' || failure.code === 'REMINDER_NOT_VISIBLE') throw reason;
    }
  }

  async function resolvePlannedPrompt(item: PlannedPrompt, outcome: 'move' | 'skip') {
    if (!desktop || busyRef.current || plannedPromptDate !== todayDate) return;
    const date = plannedPromptDate;
    plannedRequestRef.current += 1;
    busyRef.current = true;
    setBusy(true);
    setPlannedPromptBusy(item.task_id);
    setPlannedPromptError('');
    try {
      const task = await resolvePlannedPromptRequest(item.task_id, date, item.revision, outcome);
      if (outcome === 'move') {
        setTasks((previous) => previous.map((current) =>
          current.id === task.id && current.revision <= task.revision ? task : current));
        setSelected((previous) => previous && previous.id === task.id && previous.revision <= task.revision ? task : previous);
      }
      if (localDateString() === date) {
        setPlannedPromptList((previous) => previous.filter((candidate) => candidate.task_id !== item.task_id));
      }
    } catch (reason) {
      const failure = errorDetails(reason);
      setPlannedPromptError(`${content.plannedPromptFailed}${failure.message}`);
    } finally {
      busyRef.current = false;
      setBusy(false);
      setPlannedPromptBusy('');
    }
  }

  function retryPlannedPrompts() {
    if (!desktop || busyRef.current) return;
    void readPlannedPrompts(localDateString());
  }

  function closeMenu() {
    setMenu(null);
  }

  return {
    desktop, tasks, loading, loadError, selected, title, description, busy, pending, stale, notice, error,
    dragging, dragOver, dragPointer, moving, boardMessage, savingProgress, pasting, clipboardSnapshot, newlyCreatedId, menu, locked, dirty,
    deadlineDate, deadlineOf, today: todayDate,
    dueReminders: remindersForToday, reminderMode,
    plannedPrompts: plannedForToday, plannedPromptError, plannedPromptBusy,
    archived, archiveLoaded, archiveOpen, archiveLoading, archiveError, archiveNotice,
    trashed, trashLoading, trashError, loadTrash, trashTask,
    notes, notesLoading, notesError, noteTitle, noteBody, inspirationBusy, convertingNoteId, deletingNoteId, inspirationMessage,
    converted, convertedLoading, convertedError,
    backupPath, backupPathNotice, restorePath, backupBusy, backupMessage, backupSummary,
    backupInspection, restorePending, restoreReport,
    startup, startupBusy, startupMessage,
    quitConfirming, quitBusy, quitError,
    setMenu, closeMenu, changeTitle, changeDescription, changeDeadline, changeReminderMode, clearDeadline,
    recordReminderShown, toggleStartup, resolvePlannedPrompt, retryPlannedPrompts,
    switchEditor, handleCardClick, openTaskMenu, submit, checkPending, loadLatest, retryRead,
    copySelected, copyTaskSnapshot, clearClipboard, pasteIntoPool, pasteAtPointer,
    archiveTask, restoreArchivedTask, openArchive, closeArchive, retryArchive,
    createNote, deleteNote, convertNote, convertTaskToNote, changeNoteTitle, changeNoteBody, retryNotes, retryConverted,
    changeBackupPath, changeRestorePath, backupToFile, inspectBackupFile, beginRestore, confirmRestore, cancelRestore,
    beginQuit, cancelQuit, confirmQuit,
    beginDrag, updateDrag, endDrag, cancelDrag, enterPool, leavePool,
    moveTask: moveTaskTo,
    progressOf, previewProgress, cancelProgressPreview, commitProgress,
  };
}

export type TaskBoard = ReturnType<typeof useTaskBoard>;
