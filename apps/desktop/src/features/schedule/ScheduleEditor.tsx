import { useEffect, useRef, useState } from 'react';
import { content } from '../../content';
import { createBlock, deleteBlock, inspectScheduleTime, previewScheduleEnd, updateBlock } from '../../shared/api';
import type { LocalTimeInspection, ScheduleBlock, ScheduleProjection, Task, TimeOccurrence } from '../../shared/types';
import { addDays, clockMinutes } from './layout';

/** A fresh idempotency key; the backend returns the existing block for a retry. */
function newKey(): string {
  if (typeof crypto !== 'undefined' && 'randomUUID' in crypto) return `block-${crypto.randomUUID()}`;
  return `block-${Date.now()}-${Math.random().toString(16).slice(2)}`;
}

type TimeSnapshot = { value: string; result: LocalTimeInspection };
type SelectedOccurrence = { value: string; zone: string; occurrence: TimeOccurrence };

function selectedChoice(snapshot: TimeSnapshot | null, value: string, selection: SelectedOccurrence | null) {
  if (!snapshot || snapshot.value !== value || snapshot.result.kind === 'unavailable') return null;
  if (snapshot.result.kind === 'unique') return snapshot.result.choices[0] ?? null;
  if (!selection || selection.value !== value || selection.zone !== snapshot.result.zone) return null;
  return snapshot.result.choices.find((choice) => choice.occurrence === selection.occurrence) ?? null;
}

function offsetLabel(seconds: number): string {
  const sign = seconds < 0 ? '−' : '+';
  const minutes = Math.abs(seconds) / 60;
  return `UTC${sign}${String(Math.floor(minutes / 60)).padStart(2, '0')}:${String(minutes % 60).padStart(2, '0')}`;
}

function OccurrencePicker({ label, snapshot, value, selection, onChoose }: {
  label: string; snapshot: TimeSnapshot | null; value: string; selection: SelectedOccurrence | null;
  onChoose: (selection: SelectedOccurrence) => void;
}) {
  if (!snapshot || snapshot.value !== value) return null;
  if (snapshot.result.kind === 'unavailable') {
    return <p role="alert" className="mt-2 text-sm text-error">{label}时间不存在，或系统时区不可用；请调整时间。</p>;
  }
  if (snapshot.result.kind !== 'repeated') return null;
  return (
    <fieldset className="mt-2 rounded-xl border border-warning/40 px-3 py-2 text-sm">
      <legend className="px-1 text-warning">{label}时间出现两次，请选择</legend>
      <div className="flex flex-wrap gap-3">
        {snapshot.result.choices.map((choice) => choice.occurrence && (
          <label key={choice.occurrence} className="flex items-center gap-1">
            <input type="radio" name={`schedule-${label}-occurrence`} value={choice.occurrence}
              checked={selection?.value === value && selection.zone === snapshot.result.zone && selection.occurrence === choice.occurrence}
              onChange={() => onChoose({ value, zone: snapshot.result.zone, occurrence: choice.occurrence! })} />
            {choice.occurrence === 'first' ? '第一次' : '第二次'}（{offsetLabel(choice.offset_seconds)}）
          </label>
        ))}
      </div>
    </fieldset>
  );
}

export type ScheduleEditorDraft = {
  /** `YYYY-MM-DD` the new block starts on. */
  date: string;
  /** Optional pre-selected task id when creating from card menu. */
  taskId?: string;
  /** Defaults to 09:00, like the day timeline always did. */
  start?: string;
  /** Defaults to 10:00, like the day timeline always did. */
  end?: string;
};

export type ScheduleEditorProps = {
  /** Tasks that may be scheduled; callers filter out converted notes first. */
  tasks: Task[];
  /** Existing block when editing; omit or null to create a new one. */
  block?: ScheduleBlock | null;
  /** Pre-filled values for a new block; ignored while editing. */
  draft: ScheduleEditorDraft;
  onClose: () => void;
  /** Called after the backend accepted the create/update, right before `onClose`. */
  onSaved: (block: ScheduleBlock) => void;
  /** Called after the backend deleted the block; the delete entry is hidden when omitted. */
  onDeleted?: (block: ScheduleBlock) => void;
};

type InputMode = 'end' | 'duration';

const MIN_DURATION = 15;
const MAX_DURATION = 7 * 24 * 60;

/**
 * F9/F10 shared block editor.
 *
 * The day timeline, every week "+" and every week block open the same dialog, so
 * the form, validation, idempotency key and focus rules exist once. Two input
 * modes share one truth: "start + end" (the historical default) and "start +
 * duration" (15 minutes to 24 hours). Both use the backend's local-time rules.
 * An end at or before the start defaults to the next day; the user may choose
 * the same day explicitly for a repeated hour. Editing locks the task, keeps the delete
 * entry and submits the block's revision so a stale edit conflicts instead of
 * overwriting.
 *
 * The component owns the initial focus, the Tab trap and Esc; the caller
 * restores focus to the trigger inside `onClose`, which keeps the week "+" and
 * week block buttons working per column.
 */
export function ScheduleEditor({
  tasks, block = null, draft, onClose, onSaved, onDeleted,
}: ScheduleEditorProps) {
  const initialStart = block ? block.start_at.slice(11, 16) : draft.start ?? '09:00';
  const initialEnd = block ? block.end_at.slice(11, 16) : draft.end ?? '10:00';
  const initialSpan = block?.elapsed_minutes ?? 60;

  const [taskId, setTaskId] = useState(() => (block ? block.task_id : (draft.taskId ?? '')));
  const [date, setDate] = useState(() => (block ? block.start_at.slice(0, 10) : draft.date));
  const [start, setStart] = useState(initialStart);
  const [end, setEnd] = useState(initialEnd);
  // If a saved start becomes invalid or ambiguous in the new zone, resolving
  // it must retain its existing elapsed duration, not reinterpret a stale end.
  const [mode, setMode] = useState<InputMode>(() => block && block.elapsed_minutes != null
    && (block.time_issue || block.end_at.slice(0, 10) > addDays(block.start_at.slice(0, 10), 1)) ? 'duration' : 'end');
  const [endDay, setEndDay] = useState<'auto' | 'same' | 'next'>(() => {
    if (!block) return 'auto';
    const endIsNext = block.end_at.slice(0, 10) > block.start_at.slice(0, 10);
    const clocksSuggestNext = initialEnd <= initialStart;
    return endIsNext === clocksSuggestNext ? 'auto' : endIsNext ? 'next' : 'same';
  });
  const initialSelection = (value: string, occurrence: TimeOccurrence | null): SelectedOccurrence | null =>
    block && !block.time_issue && block.occurrence_zone && occurrence
      ? { value, zone: block.occurrence_zone, occurrence } : null;
  const [startSelection, setStartSelection] = useState<SelectedOccurrence | null>(() =>
    initialSelection(block?.start_at ?? '', block?.start_occurrence ?? null));
  const [endSelection, setEndSelection] = useState<SelectedOccurrence | null>(() =>
    initialSelection(block?.end_at ?? '', block?.end_occurrence ?? null));
  const [startSnapshot, setStartSnapshot] = useState<TimeSnapshot | null>(null);
  const [endSnapshot, setEndSnapshot] = useState<TimeSnapshot | null>(null);
  const [timeError, setTimeError] = useState('');
  const [zoneRefresh, setZoneRefresh] = useState(0);
  const [projection, setProjection] = useState<{ startAt: string; occurrence: TimeOccurrence | null; minutes: number; zone: string; value: ScheduleProjection } | null>(null);
  // Minutes are kept as text so an empty or half-typed number input is legal
  // while editing; only a valid value is converted into `end`.
  const [duration, setDuration] = useState(String(initialSpan));
  // One key per opened dialog: retrying a failed save stays idempotent, while a
  // freshly opened dialog can create a second block with the same values.
  const [creationKey] = useState(() => (block ? '' : newKey()));
  const [busy, setBusy] = useState(false);
  const [formError, setFormError] = useState('');
  const dialogRef = useRef<HTMLDivElement>(null);
  const selectRef = useRef<HTMLSelectElement>(null);
  const dateRef = useRef<HTMLInputElement>(null);

  const editing = Boolean(block);
  const minimumDuration = block?.time_issue && block.elapsed_minutes != null && block.elapsed_minutes < MIN_DURATION ? 1 : MIN_DURATION;
  const startMinutes = clockMinutes(start);
  const typedDuration = Number(duration);
  const durationValid = Number.isInteger(typedDuration)
    && typedDuration >= minimumDuration && typedDuration <= MAX_DURATION;
  const startAt = `${date}T${start}`;
  const nextDay = endDay === 'next' || (endDay === 'auto' && end <= start);
  const endAt = `${nextDay && date ? addDays(date, 1) : date}T${end}`;
  const startChoice = selectedChoice(startSnapshot, startAt, startSelection);
  const endChoice = selectedChoice(endSnapshot, endAt, endSelection);
  const currentProjection = projection && projection.startAt === startAt
    && projection.occurrence === startChoice?.occurrence && projection.minutes === typedDuration
    && projection.zone === startSnapshot?.result.zone ? projection.value : null;
  const taskGone = editing && block !== null && !tasks.some((task) => task.id === block.task_id);

  useEffect(() => {
    const onZoneChange = () => {
      setStartSelection(null);
      setEndSelection(null);
      setZoneRefresh((value) => value + 1);
      setFormError('系统时区已变化，请重新确认安排。');
    };
    window.addEventListener('task-center:schedule-zone-changed', onZoneChange);
    return () => window.removeEventListener('task-center:schedule-zone-changed', onZoneChange);
  }, []);

  useEffect(() => {
    let active = true;
    setStartSnapshot(null);
    setTimeError('');
    if (date && startMinutes !== null) {
      void inspectScheduleTime(startAt).then((result) => {
        if (active) setStartSnapshot({ value: startAt, result });
      }).catch((error: unknown) => {
        if (active) setTimeError(error && typeof error === 'object' && 'message' in error ? String(error.message) : '无法读取本地时区。');
      });
    }
    return () => { active = false; };
  }, [date, start, startAt, startMinutes, zoneRefresh]);

  useEffect(() => {
    let active = true;
    setEndSnapshot(null);
    if (mode === 'end' && date && clockMinutes(end) !== null) {
      void inspectScheduleTime(endAt).then((result) => {
        if (active) setEndSnapshot({ value: endAt, result });
      }).catch((error: unknown) => {
        if (active) setTimeError(error && typeof error === 'object' && 'message' in error ? String(error.message) : '无法读取本地时区。');
      });
    }
    return () => { active = false; };
  }, [date, end, endAt, mode, zoneRefresh]);

  useEffect(() => {
    let active = true;
    setProjection(null);
    if (mode === 'duration' && durationValid && startChoice && startSnapshot?.value === startAt) {
      const zone = startSnapshot.result.zone;
      const occurrence = startChoice.occurrence;
      void previewScheduleEnd(startAt, occurrence, typedDuration, zone).then((value) => {
        if (active) setProjection({ startAt, occurrence, minutes: typedDuration, zone, value });
      }).catch((error: unknown) => {
        if (active) setTimeError(error && typeof error === 'object' && 'message' in error ? String(error.message) : '无法计算结束时间。');
      });
    }
    return () => { active = false; };
  }, [mode, durationValid, typedDuration, startAt, startChoice, startSnapshot]);

  useEffect(() => {
    // Focus moves into the dialog on open; a disabled task select is not a
    // focus stop, so editing starts on the date field.
    (editing ? dateRef.current : selectRef.current)?.focus();
  }, [editing]);

  useEffect(() => {
    // Tab stays between the dialog controls; Esc closes it and the trigger gets
    // focus back through the caller's onClose.
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        onClose();
        return;
      }
      if (event.key !== 'Tab') return;
      const dialog = dialogRef.current;
      if (!dialog) return;
      const focusable = [...dialog.querySelectorAll<HTMLElement>(
        'button:not([disabled]), select:not([disabled]), input:not([disabled])',
      )];
      if (focusable.length === 0) return;
      const first = focusable[0];
      const last = focusable[focusable.length - 1];
      const active = document.activeElement;
      const inside = active instanceof HTMLElement && focusable.includes(active);
      if (event.shiftKey && (!inside || active === first)) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && (!inside || active === last)) {
        event.preventDefault();
        first.focus();
      }
    };
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, [onClose]);

  function switchMode(next: InputMode) {
    if (next === mode) return;
    setFormError('');
    if (next === 'duration') {
      const span = startChoice && endChoice && startSnapshot?.result.zone === endSnapshot?.result.zone
        ? (endChoice.timestamp - startChoice.timestamp) / 60 : null;
      setDuration(span !== null && span >= MIN_DURATION && span <= MAX_DURATION ? String(span) : '');
    } else if (durationValid && !currentProjection) {
      setFormError('正在计算结束时间，请稍后再切换。');
      return;
    } else if (currentProjection) {
      const projected = currentProjection.end_at;
      if (projected.slice(0, 10) !== date && projected.slice(0, 10) !== addDays(date, 1)) {
        setFormError('结束日期超出次日，请继续使用时长方式编辑。');
        return;
      }
      setEnd(projected.slice(11, 16));
      setEndDay(projected.slice(0, 10) === date ? 'same' : 'next');
      setEndSelection(currentProjection.end_occurrence && startSnapshot
        ? { value: projected, zone: startSnapshot.result.zone, occurrence: currentProjection.end_occurrence } : null);
    }
    setMode(next);
  }

  function changeStart(value: string) {
    setStart(value);
    setStartSelection(null);
    setEndSelection(null);
    setFormError('');
    setTimeError('');
  }

  async function submit() {
    if (busy) return;
    setFormError('');
    if (!taskId) {
      setFormError('请先选择一个任务。');
      return;
    }
    if (!date) {
      setFormError('日期要填。');
      return;
    }
    if (startMinutes === null) {
      setFormError('开始时间要填。');
      return;
    }
    if (mode === 'duration') {
      if (!durationValid) {
        setFormError(`时长要在 ${minimumDuration} 分钟到 7 天之间。`);
        return;
      }
    } else if (!end || clockMinutes(end) === null) {
      setFormError('结束时间要填。');
      return;
    }
    setBusy(true);
    try {
      // Reinspect at submit time: visible previews may still be loading, and the
      // OS zone can change while this dialog is open. The write checks it again.
      const startInfo = await inspectScheduleTime(startAt);
      if (startInfo.kind === 'unavailable') throw new Error('这个开始时间不存在，或系统时区不可用，请调整时间。');
      const confirmedStart = selectedChoice({ value: startAt, result: startInfo }, startAt, startSelection);
      if (!confirmedStart) throw new Error('开始时间出现两次，请选择第一次或第二次。');
      let resolvedEnd = endAt;
      let resolvedEndOccurrence: TimeOccurrence | null = null;
      if (mode === 'duration') {
        const result = await previewScheduleEnd(startAt, confirmedStart.occurrence, typedDuration, startInfo.zone);
        resolvedEnd = result.end_at;
        resolvedEndOccurrence = result.end_occurrence;
      } else {
        const endInfo = await inspectScheduleTime(endAt);
        if (endInfo.zone !== startInfo.zone) throw new Error('系统时区已变化，请重新确认安排。');
        if (endInfo.kind === 'unavailable') throw new Error('这个结束时间不存在，或系统时区不可用，请调整时间。');
        const confirmedEnd = selectedChoice({ value: endAt, result: endInfo }, endAt, endSelection);
        if (!confirmedEnd) throw new Error('结束时间出现两次，请选择第一次或第二次。');
        resolvedEndOccurrence = confirmedEnd.occurrence;
      }
      const selection = { startOccurrence: confirmedStart.occurrence, endOccurrence: resolvedEndOccurrence, expectedZone: startInfo.zone };
      const saved = block
        ? await updateBlock(block.id, startAt, resolvedEnd, block.revision, selection)
        : await createBlock(taskId, startAt, resolvedEnd, creationKey, selection);
      onSaved(saved);
      onClose();
    } catch (error) {
      setFormError(error && typeof error === 'object' && 'message' in error ? String(error.message) : '保存失败，请重试。');
    } finally {
      setBusy(false);
    }
  }

  async function remove() {
    if (busy || !block || !onDeleted) return;
    setBusy(true);
    setFormError('');
    try {
      await deleteBlock(block.id, block.revision);
      onDeleted(block);
      onClose();
    } catch (error) {
      setFormError(error && typeof error === 'object' && 'message' in error ? String(error.message) : '删除失败，请重试。');
    } finally {
      setBusy(false);
    }
  }

  const modeClass = (active: boolean) => (active
    ? 'rounded-xl border border-sun bg-sun-soft px-3 py-1.5 text-xs font-semibold text-on-sun transition focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus'
    : 'rounded-xl border border-line bg-surface px-3 py-1.5 text-xs font-semibold text-secondary transition hover:border-sun-hover hover:text-ink focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus');

  return (
    <div role="presentation" className="fixed inset-0 z-50 flex items-end justify-center bg-ink/30 p-4 sm:items-center"
      onMouseDown={(event) => { if (event.target === event.currentTarget) event.preventDefault(); }}
      onClick={(event) => { if (event.target === event.currentTarget) onClose(); }}>
      <div ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby="schedule-dialog-title"
        className="max-h-[calc(100vh-2rem)] w-full max-w-[520px] overflow-y-auto rounded-2xl border border-line bg-surface p-5 shadow-[var(--shadow-s3)]"
        onClick={(event) => event.stopPropagation()}>
        <p id="schedule-dialog-title" className="text-lg font-semibold text-ink">
          {editing ? content.scheduleEditTitle : content.scheduleAddTitle}
        </p>
        <p className="mt-1 text-xs text-muted">本表单使用系统本地时间；未来看板按北京时间显示同一时段。</p>
        <fieldset disabled={busy} className="min-w-0">
        <label className="mt-3 block text-sm">
          <span className="font-semibold text-ink">任务</span>
          <select ref={selectRef} id="schedule-task" value={taskId} disabled={editing}
            onChange={(event) => { setTaskId(event.target.value); setFormError(''); }}
            className="mt-1.5 w-full rounded-xl border border-line bg-canvas px-3 py-2 text-ink outline-none focus:border-focus focus:bg-surface focus:ring-2 focus:ring-sun-soft disabled:bg-sunken disabled:text-muted">
            <option value="">选择一个任务</option>
            {taskGone && block && <option value={block.task_id}>已删除的任务</option>}
            {tasks.map((task) => (
              <option key={task.id} value={task.id}>{task.title}</option>
            ))}
          </select>
        </label>
        <div role="group" aria-label="时间输入方式" className="mt-3 flex flex-wrap gap-2">
          <button type="button" data-schedule-mode="end" aria-pressed={mode === 'end'}
            onClick={() => switchMode('end')} className={modeClass(mode === 'end')}>
            开始＋结束
          </button>
          <button type="button" data-schedule-mode="duration" aria-pressed={mode === 'duration'}
            onClick={() => switchMode('duration')} className={modeClass(mode === 'duration')}>
            开始＋时长
          </button>
        </div>
        <div className="mt-3 grid grid-cols-3 gap-2">
          <label className="block text-sm">
            <span className="text-secondary">日期</span>
            <input ref={dateRef} id="schedule-date" type="date" value={date} onChange={(event) => { setDate(event.target.value); setStartSelection(null); setEndSelection(null); setFormError(''); setTimeError(''); }}
              className="mt-1 w-full rounded-xl border border-line bg-canvas px-2.5 py-2 tabular-nums outline-none focus:border-focus focus:bg-surface focus:ring-2 focus:ring-sun-soft" />
          </label>
          <label className="block text-sm">
            <span className="text-secondary">开始</span>
            <input id="schedule-start" type="time" value={start} onChange={(event) => changeStart(event.target.value)}
              className="mt-1 w-full rounded-xl border border-line bg-canvas px-2.5 py-2 tabular-nums outline-none focus:border-focus focus:bg-surface focus:ring-2 focus:ring-sun-soft" />
          </label>
          {mode === 'end' ? (
            <label className="block text-sm">
              <span className="text-secondary">结束</span>
              <input id="schedule-end" type="time" value={end} onChange={(event) => { setEnd(event.target.value); setEndSelection(null); setFormError(''); setTimeError(''); }}
                className="mt-1 w-full rounded-xl border border-line bg-canvas px-2.5 py-2 tabular-nums outline-none focus:border-focus focus:bg-surface focus:ring-2 focus:ring-sun-soft" />
            </label>
          ) : (
            <label className="block text-sm">
              <span className="text-secondary">时长（分钟）</span>
              <input id="schedule-duration" type="number" min={minimumDuration} max={MAX_DURATION} step={15}
                inputMode="numeric" value={duration} onChange={(event) => { setDuration(event.target.value); setFormError(''); setTimeError(''); }}
                className="mt-1 w-full rounded-xl border border-line bg-canvas px-2.5 py-2 tabular-nums outline-none focus:border-focus focus:bg-surface focus:ring-2 focus:ring-sun-soft" />
            </label>
          )}
        </div>
        <OccurrencePicker label="开始" snapshot={startSnapshot} value={startAt} selection={startSelection} onChoose={(choice) => { setStartSelection(choice); setFormError(''); }} />
        {mode === 'end' && (
          <>
            <label className="mt-2.5 block text-sm">
              <span className="text-secondary">结束日期</span>
              <select aria-label="结束日期" value={endDay} onChange={(event) => { setEndDay(event.target.value as typeof endDay); setEndSelection(null); setFormError(''); setTimeError(''); }}
                className="ml-2 rounded-xl border border-line bg-canvas px-2.5 py-1 outline-none focus:border-focus focus:bg-surface">
                <option value="auto">自动（不晚于开始时为次日）</option>
                <option value="same">当天</option>
                <option value="next">次日</option>
              </select>
            </label>
            <OccurrencePicker label="结束" snapshot={endSnapshot} value={endAt} selection={endSelection} onChoose={(choice) => { setEndSelection(choice); setFormError(''); }} />
          </>
        )}
        {mode === 'duration' && (
          <p data-schedule-end-preview className="mt-2 text-xs tabular-nums text-muted">
            {currentProjection ? `结束 ${currentProjection.end_at.slice(0, 10) !== date ? `${currentProjection.end_at.slice(0, 10)} ` : ''}${currentProjection.end_at.slice(11, 16)}${currentProjection.end_occurrence ? `（${currentProjection.end_occurrence === 'first' ? '第一次' : '第二次'}）` : ''}` : '请填写有效时长并确认开始时间'}
            {' · 按实际经过时间计算'}
          </p>
        )}
        {((mode === 'end' && nextDay) || (mode === 'duration' && currentProjection && currentProjection.end_at.slice(0, 10) !== date)) && (
          <p data-schedule-crossday="1" role="note"
            className="mt-2 rounded-xl border border-sun/40 bg-sun-soft px-3 py-2 text-sm text-ink">
            {mode === 'end' ? `将保存为次日 ${end}。`
              : currentProjection?.end_at.slice(0, 10) === addDays(date, 1)
                ? `将结束于次日 ${currentProjection.end_at.slice(11, 16)}。`
                : `将结束于 ${currentProjection?.end_at.replace('T', ' ')}。`}
          </p>
        )}
        </fieldset>
        {block?.time_issue && <p className="mt-2 text-sm text-warning">旧安排或当前时区的时间尚未确认，请检查开始、结束和重复时刻后保存。</p>}
        {timeError && <p role="alert" className="mt-2 text-sm text-error">{timeError}</p>}
        {formError && <p role="alert" className="mt-2 text-sm text-error">{formError}</p>}
        <div className="mt-5 flex flex-wrap items-center gap-2">
          {editing && onDeleted && (
            <button type="button" data-schedule-delete onClick={() => { void remove(); }} disabled={busy}
              className="rounded-xl px-3 py-2 text-sm font-semibold text-error transition hover:bg-[#FDECEE] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-error disabled:opacity-50">
              {content.scheduleRemove}
            </button>
          )}
          <div className="ml-auto flex items-center gap-2">
            <button type="button" onClick={onClose} disabled={busy}
              className="rounded-xl border border-border-strong bg-surface px-4 py-2 text-sm font-semibold text-secondary transition hover:bg-sunken hover:text-ink disabled:opacity-50">
              {content.scheduleCancel}
            </button>
            <button type="button" onClick={() => { void submit(); }} disabled={busy}
              className="btn-sun px-4 py-2 text-sm">
              {busy ? content.scheduleSaving : content.scheduleSave}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
