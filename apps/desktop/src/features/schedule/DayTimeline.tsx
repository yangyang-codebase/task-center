import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from 'react';
import { content } from '../../content';
import { deleteBlock, listBlocksRange, updateBlock } from '../../shared/api';
import { Icon } from '../../shared/Icons';
import { toneOf } from '../../shared/tones';
import type { ScheduleBlock, Task } from '../../shared/types';
import {
  DAY_END_MINUTES, DAY_START_MINUTES, clipToWindow, freeGaps, needsTimeReview, percentInWindow, placeBlocks, scheduleTimeLabel,
} from './layout';
import { ScheduleEditor } from './ScheduleEditor';

function clockLabel(minute: number): string {
  const hour = Math.floor(minute / 60);
  const rest = minute % 60;
  return `${String(hour).padStart(2, '0')}:${String(rest).padStart(2, '0')}`;
}

const SNAP_MINUTES = 15;

/** Local wall-clock string for a minute of the given day; 1440 is rejected. */
function wallClock(date: string, minute: number): string {
  const hour = Math.floor(minute / 60);
  const rest = minute % 60;
  return `${date}T${String(hour).padStart(2, '0')}:${String(rest).padStart(2, '0')}`;
}

export type DayTimelineProps = {
  tasks: Task[];
  /** Current local date, refreshed by the app's settlement lifecycle. */
  today: string;
  /** Incremented whenever the board reloads, so titles and blocks stay in sync. */
  revision?: number;
  disabled?: boolean;
  /** Called after a block was added or removed, so the week view reloads too. */
  onChanged?: () => void;
};

/**
 * F9 step 2: today's blocks plus a minimal editor.
 *
 * The open rules (D9/D12) follow the recommended defaults, so the shared editor
 * offers two input modes (start+end or start+duration) and a cross-midnight end.
 * Adding is idempotent (one key per submit), and every block can be deleted.
 * Drag and resize stay on this axis; "edit this block or the whole task" stays out
 * until D9 is confirmed.
 */
export function DayTimeline({ tasks, today, revision = 0, disabled = false, onChanged }: DayTimelineProps) {
  const [blocks, setBlocks] = useState<ScheduleBlock[]>([]);
  const [loading, setLoading] = useState(true);
  const [failed, setFailed] = useState(false);
  const [editing, setEditing] = useState(false);
  const [editingBlock, setEditingBlock] = useState<ScheduleBlock | null>(null);
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState('');
  const addRef = useRef<HTMLButtonElement>(null);
  const axisRef = useRef<HTMLDivElement>(null);
  const [drag, setDrag] = useState<{ id: string; date: string; mode: 'move' | 'resize'; pointerId: number; startX: number; start: number; end: number; revision: number } | null>(null);
  const [preview, setPreview] = useState<{ id: string; start: number; end: number } | null>(null);
  const todayRef = useRef(today);
  todayRef.current = today;
  const requestedDateRef = useRef(today);

  useEffect(() => {
    let cancelled = false;
    if (requestedDateRef.current !== today) {
      requestedDateRef.current = today;
      setLoading(true);
    }
    listBlocksRange(today, today)
      .then((result) => {
        if (cancelled) return;
        setBlocks(result);
        setFailed(false);
      })
      .catch(() => {
        if (cancelled) return;
        setBlocks([]);
        setFailed(true);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [today, revision]);

  const activeTasks = tasks.filter((task) => !task.converted_at && !task.archived_at);
  const titles = new Map(activeTasks.map((task) => [task.id, task.title]));
  const placed = placeBlocks(blocks.filter((block) => titles.has(block.task_id)), today);
  const gaps = freeGaps(placed);
  const trackCount = Math.max(1, ...placed.map((entry) => entry.track + 1));
  const hourMarks = [];
  for (let hour = DAY_START_MINUTES / 60; hour <= DAY_END_MINUTES / 60; hour += 1) {
    hourMarks.push(hour * 60);
  }

  async function reload() {
    const requestedDate = today;
    try {
      const result = await listBlocksRange(requestedDate, requestedDate);
      if (todayRef.current === requestedDate) { setBlocks(result); setFailed(false); }
    } catch {
      if (todayRef.current === requestedDate) setFailed(true);
    }
  }

  function openEdit(block: ScheduleBlock) {
    setActionError('');
    setEditingBlock(block);
    setEditing(true);
  }

  function closeEditor() {
    setEditing(false);
    setEditingBlock(null);
    addRef.current?.focus();
  }

  async function remove(block: ScheduleBlock) {
    if (busy) return;
    setBusy(true);
    try {
      await deleteBlock(block.id, block.revision);
      const refreshed = await listBlocksRange(today, today);
      if (todayRef.current === today) setBlocks(refreshed);
      onChanged?.();
    } catch (error) {
      setFailed(true);
      setActionError(error && typeof error === 'object' && 'message' in error ? String(error.message) : '删除失败，请重试。');
    } finally {
      setBusy(false);
    }
  }

  function minuteFromEvent(clientX: number): number {
    const rect = axisRef.current?.getBoundingClientRect();
    if (!rect || rect.width === 0) return DAY_START_MINUTES;
    const ratio = (clientX - rect.left) / rect.width;
    return Math.round((DAY_START_MINUTES + ratio * (DAY_END_MINUTES - DAY_START_MINUTES)) / SNAP_MINUTES) * SNAP_MINUTES;
  }

  function beginDrag(event: ReactPointerEvent, blockId: string, mode: 'move' | 'resize') {
    if (disabled || busy || drag || event.button !== 0) return;
    const entry = placed.find((item) => item.block.id === blockId);
    if (!entry) return;
    if (needsTimeReview(entry.block) || entry.block.start_at.slice(0, 10) !== today || entry.block.end_at.slice(0, 10) !== today) {
      setActionError('跨日期或涉及夏令时的安排，请通过编辑调整。');
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    setDrag({
      id: blockId,
      date: today,
      mode,
      pointerId: event.pointerId,
      startX: event.clientX,
      start: entry.start,
      end: entry.end,
      revision: entry.block.revision,
    });
    setPreview({ id: blockId, start: entry.start, end: entry.end });
  }

  function dragPreview(clientX: number) {
    if (!drag) return null;
    const delta = minuteFromEvent(clientX) - minuteFromEvent(drag.startX);
    if (drag.mode === 'move') {
      const length = drag.end - drag.start;
      const nextStart = Math.min(Math.max(drag.start + delta, 0), 1440 - length);
      return { id: drag.id, start: nextStart, end: nextStart + length };
    } else {
      const nextEnd = Math.min(Math.max(drag.end + delta, drag.start + SNAP_MINUTES), 1439);
      return { id: drag.id, start: drag.start, end: nextEnd };
    }
  }

  function moveDrag(event: PointerEvent) {
    if (event.pointerId !== drag?.pointerId) return;
    setPreview(dragPreview(event.clientX));
  }

  async function endDrag(event: PointerEvent) {
    if (!drag || event.pointerId !== drag.pointerId) return;
    const next = dragPreview(event.clientX);
    const original = { start: drag.start, end: drag.end, id: drag.id, date: drag.date, revision: drag.revision, mode: drag.mode };
    setDrag(null);
    setPreview(null);
    if (original.date !== today || !next || (next.start === original.start && next.end === original.end)) return;
    setBusy(true);
    setActionError('');
    try {
      await updateBlock(original.id, wallClock(original.date, next.start), wallClock(original.date, next.end), original.revision,
        { preserveDuration: original.mode === 'move' });
      const refreshed = await listBlocksRange(original.date, original.date);
      if (todayRef.current === original.date) setBlocks(refreshed);
      onChanged?.();
    } catch (error) {
      setActionError(error && typeof error === 'object' && 'message' in error ? String(error.message) : '移动失败，请重试。');
      const refreshed = await listBlocksRange(original.date, original.date);
      if (todayRef.current === original.date) setBlocks(refreshed);
    } finally {
      setBusy(false);
    }
  }

  useEffect(() => {
    if (!drag) return;
    const cancel = () => { setDrag(null); setPreview(null); };
    if (drag.date !== today) { cancel(); return; }
    const cancelPointer = (event: PointerEvent) => { if (event.pointerId === drag.pointerId) cancel(); };
    // A horizontal drag can leave the block before release. Keep one owner for
    // movement and completion, including platforms that do not retain capture.
    window.addEventListener('pointermove', moveDrag);
    window.addEventListener('pointerup', endDrag);
    window.addEventListener('pointercancel', cancelPointer);
    window.addEventListener('blur', cancel);
    return () => {
      window.removeEventListener('pointermove', moveDrag);
      window.removeEventListener('pointerup', endDrag);
      window.removeEventListener('pointercancel', cancelPointer);
      window.removeEventListener('blur', cancel);
    };
    // The handlers derive the final time from the release coordinate, without
    // depending on a preview render. A date change cancels the old interaction.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [drag, today]);

  return (
    <section aria-label={content.scheduleTitle} data-schedule="day" data-schedule-date={today}
      className="rounded-[20px] border border-line bg-surface p-4 shadow-[var(--shadow-s1)] sm:p-5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-sm leading-6 text-secondary">{content.scheduleSubtitle}</p>
        <div className="flex items-center gap-3">
          <p className="text-xs tabular-nums text-muted">
            {clockLabel(DAY_START_MINUTES)}–{clockLabel(DAY_END_MINUTES)}
            {' · '}
            {placed.length > 0 ? `${placed.length} 段安排` : '暂无安排'}
          </p>
          <button ref={addRef} type="button" onClick={() => { setActionError(''); setEditingBlock(null); setEditing(true); }}
            disabled={disabled}
            className="btn-sun px-3 py-1.5 text-xs sm:text-sm">
            <Icon name="plus" size={14} />
            <span>{content.scheduleAdd}</span>
          </button>
        </div>
      </div>

      {loading ? <p className="mt-3 text-sm text-muted">{content.scheduleLoading}</p> : (
        <div className="mt-4">
          <div className="overflow-x-auto pt-6">
          <div ref={axisRef} data-schedule-axis className="relative min-w-[640px] touch-none rounded-xl border border-line bg-canvas"
            style={{ height: `${trackCount * 56 + 16}px` }}>
            {hourMarks.map((minute) => {
              const primary = (minute - DAY_START_MINUTES) % 120 === 0;
              return (
                <div key={minute} data-schedule-tick={minute} data-schedule-tick-kind={primary ? 'primary' : 'minor'}
                  className={`pointer-events-none absolute inset-y-0 border-l ${primary ? 'border-border-strong' : 'border-line'}`}
                  style={{ left: `${percentInWindow(minute)}%` }}>
                  {primary && (
                    <span className="absolute -top-6 z-0 whitespace-nowrap text-[11px] font-semibold tabular-nums text-muted"
                      style={{ transform: minute === DAY_START_MINUTES ? 'none' : minute === DAY_END_MINUTES ? 'translateX(-100%)' : 'translateX(-50%)' }}>
                      {clockLabel(minute)}
                    </span>
                  )}
                </div>
              );
            })}

            {placed.length === 0 && !failed && (
              <p className="absolute inset-0 flex items-center justify-center text-sm text-muted">
                {content.scheduleEmpty}
              </p>
            )}
            {failed && (
              <p className="absolute inset-0 flex items-center justify-center px-6 text-center text-sm text-warning">
                {content.scheduleError}
              </p>
            )}

            {placed.map((entry) => {
              if (needsTimeReview(entry.block)) return null;
              const live = preview && preview.id === entry.block.id ? preview : entry;
              const visible = clipToWindow(live.start, live.end);
              if (!visible) return null;
              const left = percentInWindow(visible.start);
              const width = percentInWindow(visible.end) - left;
              const title = titles.get(entry.block.task_id) ?? '已删除的任务';
              const tone = toneOf(entry.block.task_id);
              const mark = `${visible.clippedStart ? '◤ ' : ''}${visible.clippedEnd ? ' ◢' : ''}`.trim();
              const dragging = drag?.id === entry.block.id;
              return (
                <div key={`${entry.block.id}-${entry.start}`}
                  data-schedule-block={entry.block.id}
                  aria-label={`${title} ${clockLabel(live.start)}–${clockLabel(live.end)}`}
                  title={`${title} ${clockLabel(live.start)}–${clockLabel(live.end)}（拖动可改时间）`}
                  onPointerDown={(event) => beginDrag(event, entry.block.id, 'move')}
                  className={`absolute z-10 rounded-xl text-xs ${dragging ? 'cursor-grabbing ring-2 ring-focus' : 'cursor-grab'}`}
                  style={{
                    top: `${8 + entry.track * 56}px`,
                    height: '44px',
                    left: `${left}%`,
                    width: `${width}%`,
                    touchAction: 'none',
                  }}>
                  <div className="pointer-events-none h-full w-full overflow-hidden rounded-xl border shadow-[var(--shadow-s1)]"
                    style={{ background: tone.bg, borderColor: tone.edge, color: tone.text }}>
                    <div className="px-2 py-1">
                    <p className="truncate font-semibold">{mark} {title}</p>
                    <p className="truncate tabular-nums opacity-80">
                      {clockLabel(live.start)}–{clockLabel(live.end)}
                    </p>
                    </div>
                  </div>
                  <div aria-hidden="true" className="absolute left-1/2 top-0 h-full w-full min-w-6 -translate-x-1/2" />
                  <div aria-hidden="true" data-schedule-resize
                    onPointerDown={(event) => beginDrag(event, entry.block.id, 'resize')}
                    className="absolute inset-y-0 right-0 w-1.5 cursor-ew-resize rounded-r-xl bg-sun/25 hover:bg-sun/65" />
                </div>
              );
            })}
          </div>
          </div>

          <ul className="mt-3 space-y-1.5 text-sm">
            {placed.length === 0 ? (
              <li className="text-muted">{content.scheduleEmpty}</li>
            ) : (
              <>
                {placed.map((entry) => {
                  const tone = toneOf(entry.block.task_id);
                  return (
                    <li key={`row-${entry.block.id}-${entry.start}`}
                      className="flex flex-wrap items-center gap-2 rounded-xl border border-line bg-sidebar px-3 py-1.5">
                      <span className="size-2 shrink-0 rounded-full" style={{ background: tone.text }} aria-hidden="true" />
                      <span className="tabular-nums text-xs font-semibold text-secondary">
                        {scheduleTimeLabel(entry.block, today, entry.start, entry.end)}
                      </span>
                      <span className="font-medium text-ink">{titles.get(entry.block.task_id) ?? '已删除的任务'}</span>
                      {entry.block.time_issue && <span className="text-xs text-warning">请编辑确认时间</span>}
                      <button type="button" onClick={() => openEdit(entry.block)}
                        disabled={busy || disabled}
                        className="ml-auto rounded-lg border border-line bg-surface px-2.5 py-0.5 text-xs font-semibold text-secondary transition hover:border-sun-hover hover:bg-sun-soft hover:text-ink focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:opacity-50">
                        {content.scheduleEdit}
                      </button>
                      <button type="button" onClick={() => { void remove(entry.block); }}
                        disabled={busy || disabled}
                        className="rounded-lg border border-line bg-surface px-2.5 py-0.5 text-xs font-semibold text-muted transition hover:border-error/45 hover:bg-[#FDECEE] hover:text-error focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-error disabled:opacity-50">
                        {content.scheduleRemove}
                      </button>
                    </li>
                  );
                })}
                {placed.some((entry) => needsTimeReview(entry.block)) ? <li className="text-xs text-warning">含待确认或跨夏令时安排，暂不计算空档。</li> : <li className="pt-1 text-xs tabular-nums text-muted">
                  空档 {gaps.length} 段
                  {gaps.length > 0 ? `：${gaps.map(([from, to]) => `${clockLabel(from)}–${clockLabel(to)}`).join('、')}` : ''}
                </li>}
              </>
            )}
          </ul>
          {actionError && <p role="alert" className="mt-2 text-sm text-error">{actionError}</p>}
        </div>
      )}

      {editing && (
        <ScheduleEditor tasks={activeTasks} block={editingBlock} draft={{ date: today }}
          onClose={closeEditor}
          onSaved={() => { void reload(); onChanged?.(); }}
          onDeleted={() => { void reload(); onChanged?.(); }} />
      )}
    </section>
  );
}
