import { useEffect, useMemo, useRef, useState } from 'react';
import { content } from '../../content';
import { createBlock, deleteBlock, errorDetails, listBlocksRange, updateBlock } from '../../shared/api';
import { Icon } from '../../shared/Icons';
import { toneOf } from '../../shared/tones';
import { POOL_IDS, poolTitle, type PoolId, type ScheduleBlock, type Task } from '../../shared/types';
import { addDays, clipToWindow, needsTimeReview, placeBlocks, scheduleTimeLabel, spanMinutes } from './layout';
import { ScheduleEditor } from './ScheduleEditor';
import { DragGhost, dropValue, useTaskDrag } from '../board/useTaskDrag';

const WEEKDAYS = ['周一', '周二', '周三', '周四', '周五', '周六', '周日'];
const ROW_HEIGHT = 52;
const COLLAPSED_FIRST_HOUR = 6;
const ADD_LABEL = '添加安排';
const DRAWER_DROP = dropValue({ kind: 'drawer' });

function pad(value: number): string {
  return String(value).padStart(2, '0');
}

function clockLabel(hour: number): string {
  return `${pad(hour)}:00`;
}

function dateKey(date: Date): string {
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

function dateFromKey(key: string): Date {
  const [year, month, day] = key.split('-').map(Number);
  return new Date(year, month - 1, day);
}

/** Monday of the current local week (D13 default: week starts on Monday). */
function weekStart(today: Date): Date {
  const copy = new Date(today.getFullYear(), today.getMonth(), today.getDate());
  const weekday = (copy.getDay() + 6) % 7;
  copy.setDate(copy.getDate() - weekday);
  return copy;
}

function newKey(): string {
  return `week-drop-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

type EditorState = { block: ScheduleBlock | null; date: string };

export type WeekTimelineProps = {
  tasks: Task[];
  /** Current local date, refreshed by the app's settlement lifecycle. */
  today: string;
  revision?: number;
  /** Called after a block is saved or deleted, so the day view reloads too. */
  onChanged?: () => void;
};

/**
 * Week view as an hour-row × weekday-column grid (reference image 2). Blocks are
 * the same task blocks the day view uses, so every coloured cell is linked to a
 * real task. A collapsible side drawer lists today's todos; dragging one onto an
 * hour cell creates a one-hour block through the existing `create_block` command.
 */
export function WeekTimeline({ tasks, today, revision = 0, onChanged }: WeekTimelineProps) {
  const [selectedWeek, setSelectedWeek] = useState<string | null>(null);
  const [blocks, setBlocks] = useState<ScheduleBlock[]>([]);
  const [loading, setLoading] = useState(true);
  const [failed, setFailed] = useState(false);
  const [reloadToken, setReloadToken] = useState(0);
  const [expandedEarly, setExpandedEarly] = useState(false);
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [drawerPool, setDrawerPool] = useState<'all' | PoolId>('all');
  const [editor, setEditor] = useState<EditorState | null>(null);
  const [actionError, setActionError] = useState('');
  const [actionNotice, setActionNotice] = useState('');
  const [dropping, setDropping] = useState('');
  const [removingBlock, setRemovingBlock] = useState('');
  const triggerRef = useRef<HTMLElement | null>(null);

  const currentMonday = weekStart(dateFromKey(today));
  const currentWeek = dateKey(currentMonday);
  const monday = selectedWeek ? dateFromKey(selectedWeek) : currentMonday;
  const days = useMemo(() => Array.from({ length: 7 }, (_, index) => {
    const date = new Date(monday.getFullYear(), monday.getMonth(), monday.getDate() + index);
    return { date, key: dateKey(date) };
  }), [monday.getFullYear(), monday.getMonth(), monday.getDate()]);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    listBlocksRange(days[0].key, days[6].key)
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
      .finally(() => { if (!cancelled) setLoading(false); });
    return () => { cancelled = true; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [days[0].key, days[6].key, revision, reloadToken]);

  useEffect(() => {
    if (selectedWeek === currentWeek) setSelectedWeek(null);
  }, [selectedWeek, currentWeek]);

  function moveWeek(direction: number) {
    const target = new Date(monday.getFullYear(), monday.getMonth(), monday.getDate() + direction * 7);
    const key = dateKey(target);
    setSelectedWeek(key === currentWeek ? null : key);
  }

  const activeTasks = tasks.filter((task) => !task.converted_at && !task.archived_at);
  const drawerTasks = activeTasks.filter((task) => drawerPool === 'all' || task.pool === drawerPool);
  const titles = new Map(activeTasks.map((task) => [task.id, task.title]));
  const visibleBlocks = blocks.filter((block) => titles.has(block.task_id));
  const scheduledCount = useMemo(() => {
    const counts = new Map<string, number>();
    for (const block of blocks) counts.set(block.task_id, (counts.get(block.task_id) ?? 0) + 1);
    return counts;
  }, [blocks]);
  const firstHour = expandedEarly ? 0 : COLLAPSED_FIRST_HOUR;
  const visibleHours = Array.from({ length: 24 - firstHour }, (_, index) => firstHour + index);
  const visibleFrom = firstHour * 60;

  function computeSnappedSlot(date: string, pointY: number, durationMinutes: number, snapMinutes: number) {
    const column = document.querySelector<HTMLElement>(`[data-week-column="${date}"]`);
    if (!column) return null;
    const rect = column.getBoundingClientRect();
    const rawMinutes = firstHour * 60 + ((pointY - rect.top) / ROW_HEIGHT) * 60;
    const snapped = snapMinutes === 60
      ? Math.floor(rawMinutes / 60) * 60
      : Math.round(rawMinutes / snapMinutes) * snapMinutes;
    const clampedStart = Math.min(Math.max(snapped, firstHour * 60), 24 * 60 - durationMinutes);
    const endMinutes = clampedStart + durationMinutes;
    return {
      startMinutes: clampedStart,
      endMinutes,
      startAt: `${date}T${pad(Math.floor(clampedStart / 60))}:${pad(clampedStart % 60)}`,
      endAt: endMinutes === 24 * 60
        ? `${addDays(date, 1)}T00:00`
        : `${date}T${pad(Math.floor(endMinutes / 60))}:${pad(endMinutes % 60)}`,
      label: `${pad(Math.floor(clampedStart / 60))}:${pad(clampedStart % 60)}–${endMinutes === 24 * 60 ? '24:00' : `${pad(Math.floor(endMinutes / 60))}:${pad(endMinutes % 60)}`}`,
    };
  }

  async function dropOnHour(task: Task, date: string, point: { x: number; y: number }) {
    if (dropping) return;
    const slot = computeSnappedSlot(date, point.y, 60, 60);
    if (!slot) return;
    setActionError('');
    setActionNotice('');
    setDropping(task.id);
    try {
      await createBlock(task.id, slot.startAt, slot.endAt, newKey());
      setReloadToken((value) => value + 1);
      onChanged?.();
    } catch (reason) {
      setActionError(`${content.weekBlockFailed}${errorDetails(reason).message}`);
    } finally {
      setDropping('');
    }
  }

  async function moveBlockToDay(blockId: string, date: string, point: { x: number; y: number }) {
    if (dropping || removingBlock) return;
    const block = blocks.find((item) => item.id === blockId);
    if (!block) return;
    if (needsTimeReview(block) || block.start_at.slice(0, 10) !== block.end_at.slice(0, 10)) {
      setActionError('跨日或夏令时安排请点开弹窗编辑');
      return;
    }
    const durationMinutes = spanMinutes(block.start_at, block.end_at) ?? 60;
    const slot = computeSnappedSlot(date, point.y, durationMinutes, 15);
    if (!slot) return;
    if (slot.startAt === block.start_at && slot.endAt === block.end_at) return;

    setActionError('');
    setActionNotice('');
    setDropping(block.task_id);
    try {
      await updateBlock(block.id, slot.startAt, slot.endAt, block.revision, { preserveDuration: true });
      setReloadToken((value) => value + 1);
      onChanged?.();
    } catch (reason) {
      setActionError(`${content.weekBlockFailed}${errorDetails(reason).message}`);
    } finally {
      setDropping('');
    }
  }

  /** Dragging a coloured block back into the drawer removes that one block. */
  async function dropOnDrawer(blockId: string) {
    const block = blocks.find((item) => item.id === blockId);
    if (!block || removingBlock) return;
    setActionError('');
    setActionNotice('');
    setRemovingBlock(blockId);
    try {
      await deleteBlock(block.id, block.revision);
      setBlocks((items) => items.filter((item) => item.id !== block.id));
      setReloadToken((value) => value + 1);
      onChanged?.();
      setActionNotice(content.weekBlockRemoved);
    } catch (reason) {
      setActionError(`${content.weekBlockRemoveFailed}${errorDetails(reason).message}`);
    } finally {
      setRemovingBlock('');
    }
  }

  const drag = useTaskDrag({
    disabled: !!editor || !!removingBlock || !!dropping || loading || failed,
    onDrop: (task, target, point, meta) => {
      if (target.kind === 'weekday' && meta?.blockId) void moveBlockToDay(meta.blockId, target.date, point);
      else if (target.kind === 'weekday' && !meta?.blockId) void dropOnHour(task, target.date, point);
      else if (target.kind === 'drawer' && meta?.blockId) void dropOnDrawer(meta.blockId);
    },
  });

  const hoveredDropSlot = useMemo(() => {
    if (!drag.dragging || !drag.pointer || !drag.target?.startsWith('weekday:')) return null;
    const targetDate = drag.target.slice('weekday:'.length);
    const movingBlock = drag.meta?.blockId ? blocks.find((item) => item.id === drag.meta?.blockId) : null;
    if (movingBlock && (needsTimeReview(movingBlock) || movingBlock.start_at.slice(0, 10) !== movingBlock.end_at.slice(0, 10))) {
      return null;
    }
    const duration = movingBlock ? (spanMinutes(movingBlock.start_at, movingBlock.end_at) ?? 60) : 60;
    const snap = movingBlock ? 15 : 60;
    const slot = computeSnappedSlot(targetDate, drag.pointer.y, duration, snap);
    return slot ? { date: targetDate, ...slot } : null;
  }, [drag.dragging, drag.pointer, drag.target, drag.meta, blocks, firstHour]);

  function openAdd(key: string, trigger: HTMLButtonElement) {
    triggerRef.current = trigger;
    setEditor({ block: null, date: key });
  }

  function openEdit(block: ScheduleBlock, trigger: HTMLButtonElement) {
    triggerRef.current = trigger;
    setEditor({ block, date: block.start_at.slice(0, 10) });
  }

  function closeEditor() {
    const trigger = triggerRef.current;
    triggerRef.current = null;
    setEditor(null);
    if (trigger && trigger.isConnected) trigger.focus();
  }

  function handleSaved() {
    setReloadToken((value) => value + 1);
    onChanged?.();
  }

  function handleDeleted() {
    setReloadToken((value) => value + 1);
    onChanged?.();
  }

  return (
    <section aria-label={content.weekTitle} data-schedule="week" className="week-page">
      <div className="week-page-head">
        <p className="text-sm leading-6 text-secondary">{content.weekBlockHint}</p>
        <div className="week-page-actions">
          <p className="text-xs tabular-nums text-muted">{days[0].key} – {days[6].key}</p>
          <button type="button" onClick={() => moveWeek(-1)} className="week-nav-button">上一周</button>
          <button type="button" onClick={() => moveWeek(1)} className="week-nav-button">下一周</button>
          {dateKey(monday) !== currentWeek && (
            <button type="button" onClick={() => setSelectedWeek(null)} className="week-nav-button is-current">回到本周</button>
          )}
          <button type="button" data-week-drawer-toggle aria-expanded={drawerOpen}
            onClick={() => setDrawerOpen((value) => !value)} className="drawer-toggle">
            <Icon name={drawerOpen ? 'chevronRight' : 'chevronLeft'} size={16} />
            {drawerOpen ? content.weekDrawerClose : content.weekDrawerOpen}
            <span className="drawer-count">{drawerTasks.length}</span>
          </button>
        </div>
      </div>

      <button type="button" data-week-early-toggle onClick={() => setExpandedEarly((value) => !value)}
        className="week-early-toggle" aria-expanded={expandedEarly}>
        {expandedEarly ? content.weekCollapseEarly : content.weekExpandEarly}
        <Icon name={expandedEarly ? 'chevronUp' : 'chevronDown'} size={14} />
      </button>

      {loading && <p className="mt-3 text-sm text-muted">{content.scheduleLoading}</p>}
      {failed && !loading && <p className="mt-3 text-sm text-warning">{content.scheduleError}</p>}
      {actionError && <p role="alert" className="mt-2 text-sm text-error">{actionError}</p>}
      {actionNotice && <p role="status" className="mt-2 text-sm text-success">{actionNotice}</p>}
      {dropping && <p className="mt-2 text-sm text-muted">{content.weekBlockPending}</p>}
      {removingBlock && <p className="mt-2 text-sm text-muted">{content.weekBlockRemovePending}</p>}

      <div className="week-grid-scroll">
        <div className="week-grid">
          <div className="week-grid-head">
            <div className="week-corner">{content.weekDateLabel}</div>
            {days.map(({ date, key }, index) => (
              <div key={key} className={`week-day-head ${key === today ? 'is-today' : ''}`}>
                <span>{WEEKDAYS[index]}</span>
                <strong>{pad(date.getDate())}</strong>
                <button type="button" data-week-add={key} aria-label={`${ADD_LABEL}：${WEEKDAYS[index]} ${date.getMonth() + 1}/${date.getDate()}`}
                  onClick={(event) => openAdd(key, event.currentTarget)}
                  className="week-day-add" title={ADD_LABEL}><Icon name="plus" size={14} /></button>
              </div>
            ))}
          </div>
          <div className="week-grid-body">
            <div className="week-hours" data-week-ruler>
              {visibleHours.map((hour) => (
                <div key={hour} className="week-hour" style={{ height: ROW_HEIGHT }}>
                  <span>{clockLabel(hour)}</span>
                </div>
              ))}
            </div>
            <div className="week-columns">
              {days.map(({ key }, index) => {
                const placed = placeBlocks(visibleBlocks, key);
                const maxTrack = Math.max(1, ...placed.map((entry) => entry.track + 1));
                const visible = placed.filter((entry) => !needsTimeReview(entry.block) && clipToWindow(entry.start, entry.end, visibleFrom, 24 * 60) !== null);
                const offWindow = placed.filter((entry) => needsTimeReview(entry.block) || clipToWindow(entry.start, entry.end, visibleFrom, 24 * 60) === null);
                const dayLabel = `${WEEKDAYS[index]} ${dateFromKey(key).getMonth() + 1}/${dateFromKey(key).getDate()}`;
                return (
                  <div key={key} data-week-date={key} className="week-day-wrap">
                    <div data-week-axis={key} data-week-column={key}
                      data-drop={dropValue({ kind: 'weekday', date: key })}
                      className={`week-day-column ${key === today ? 'is-today' : ''} ${drag.target === dropValue({ kind: 'weekday', date: key }) ? 'is-drop-target' : ''}`}
                      style={{ height: visibleHours.length * ROW_HEIGHT }}>
                      {visibleHours.map((hour) => (
                        <div key={hour} aria-hidden="true" className="week-hour-cell" style={{ height: ROW_HEIGHT, top: (hour - firstHour) * ROW_HEIGHT }} />
                      ))}
                      {hoveredDropSlot && hoveredDropSlot.date === key && (
                        <div
                          aria-hidden="true"
                          className="pointer-events-none absolute inset-x-1 z-[1] flex items-center justify-center rounded-xl border-2 border-dashed border-sun-hover bg-sun-soft/75 px-1 text-[11px] font-semibold tabular-nums text-on-sun"
                          style={{
                            top: ((hoveredDropSlot.startMinutes - visibleFrom) / 60) * ROW_HEIGHT + 2,
                            height: Math.max(ROW_HEIGHT * 0.65, ((hoveredDropSlot.endMinutes - hoveredDropSlot.startMinutes) / 60) * ROW_HEIGHT - 4),
                          }}>
                          {hoveredDropSlot.label}
                        </div>
                      )}
                      {visible.map((entry) => {
                        const slice = clipToWindow(entry.start, entry.end, visibleFrom, 24 * 60)!;
                        const tone = toneOf(entry.block.task_id);
                        const title = titles.get(entry.block.task_id) ?? '已删除的任务';
                        const blockTask = activeTasks.find((task) => task.id === entry.block.task_id);
                        const timeLabel = scheduleTimeLabel(entry.block, key, entry.start, entry.end);
                        const label = `${dayLabel} ${title} ${timeLabel}`;
                        const top = ((slice.start - visibleFrom) / 60) * ROW_HEIGHT + 3;
                        const height = Math.max(ROW_HEIGHT * 0.72, ((slice.end - slice.start) / 60) * ROW_HEIGHT - 6);
                        return (
                          <div key={`${entry.block.id}-${entry.start}`} data-week-slot={entry.block.id}
                            className="week-block-wrap"
                            style={{ top, height, left: entry.track * 12, right: Math.max(0, (maxTrack - entry.track - 1) * 12) }}>
                            <button type="button" data-week-block={entry.block.id}
                              aria-label={`${label}，点击编辑，拖回侧栏可取消排期`}
                              title={`${label}（点击编辑；拖回侧栏取消排期）`}
                              onClick={(event) => {
                                if (drag.shouldSuppressClick()) return;
                                openEdit(entry.block, event.currentTarget);
                              }}
                              onPointerDown={(event) => { if (blockTask) drag.begin(event, blockTask, { blockId: entry.block.id }); }}
                              onPointerMove={(event) => drag.move(event)}
                              onPointerUp={(event) => drag.end(event)}
                              onPointerCancel={() => drag.cancel()}
                              className={`week-block ${removingBlock === entry.block.id ? 'is-removing' : ''}`}
                              style={{ background: tone.bg, borderColor: tone.edge, color: tone.text }}>
                              <span className="week-block-title">{title}</span>
                              <span className="week-block-time">{timeLabel}</span>
                            </button>
                          </div>
                        );
                      })}
                    </div>
                    {offWindow.length > 0 && (
                      <div data-week-offwindow={key} className="week-offwindow">
                        {offWindow.map((entry) => {
                          const title = titles.get(entry.block.task_id) ?? '已删除的任务';
                          const blockTask = activeTasks.find((task) => task.id === entry.block.task_id);
                          const timeLabel = scheduleTimeLabel(entry.block, key, entry.start, entry.end);
                          return (
                            <button key={`off-${entry.block.id}-${entry.start}`} type="button"
                              data-week-block={entry.block.id}
                              aria-label={`${dayLabel} ${title} ${timeLabel}，点击编辑，拖回侧栏可取消排期`}
                              onClick={(event) => {
                                if (drag.shouldSuppressClick()) return;
                                openEdit(entry.block, event.currentTarget);
                              }}
                              onPointerDown={(event) => { if (blockTask) drag.begin(event, blockTask, { blockId: entry.block.id }); }}
                              onPointerMove={(event) => drag.move(event)}
                              onPointerUp={(event) => drag.end(event)}
                              onPointerCancel={() => drag.cancel()}
                              className="week-offwindow-chip">
                              {entry.block.time_issue ? '待确认' : '◤'} {title} {timeLabel}
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        </div>
      </div>

      <aside className={`week-drawer ${drawerOpen ? 'is-open' : ''} ${drag.target === DRAWER_DROP ? 'is-drop-target' : ''}`}
        data-drop={DRAWER_DROP} aria-label={content.weekDrawerTitle} inert={!drawerOpen}>
        <div className="week-drawer-body" aria-hidden={!drawerOpen}>
          <button type="button" className="drawer-close" aria-label={content.weekDrawerClose}
            onClick={() => setDrawerOpen(false)}><Icon name="close" size={16} /></button>
          <h2>{content.weekDrawerTitle}</h2>
          <p>{content.weekDrawerHint}</p>
          <div role="group" aria-label="按任务池筛选" className="mt-3 grid grid-cols-4 gap-1 rounded-xl bg-sunken p-1">
            {(['all', ...POOL_IDS] as const).map((poolId) => {
              const active = drawerPool === poolId;
              const count = activeTasks.filter((item) => poolId === 'all' || item.pool === poolId).length;
              return (
                <button key={poolId} type="button" aria-pressed={active}
                  onClick={() => setDrawerPool(poolId)}
                  className={`rounded-lg px-2 py-1 text-xs font-semibold transition ${
                    active ? 'bg-surface text-ink shadow-[var(--shadow-s1)]' : 'text-secondary hover:text-ink'
                  }`}>
                  {poolId === 'all' ? '全部' : poolTitle(poolId)} ({count})
                </button>
              );
            })}
          </div>
          {drag.target === DRAWER_DROP && (
            <p role="status" className="week-drawer-drop-hint">{content.weekDropBackHint}</p>
          )}
          {drawerTasks.length === 0 ? (
            <p className="mt-4 text-sm text-muted">当前「{drawerPool === 'all' ? '全部' : poolTitle(drawerPool)}」没有可排期任务</p>
          ) : (
            <ul className="week-drawer-list">
              {drawerTasks.map((task) => {
                const tone = toneOf(task.id);
                return (
                  <li key={task.id}>
                    <button type="button" data-week-task={task.id}
                      onPointerDown={(event) => drag.begin(event, task)}
                      onPointerMove={(event) => drag.move(event)}
                      onPointerUp={(event) => drag.end(event)}
                      onPointerCancel={() => drag.cancel()}
                      className="week-task-chip"
                      style={{ background: tone.bg, borderColor: tone.edge }}>
                      <Icon name="grip" size={14} className="shrink-0 text-muted" />
                      <span className="truncate">{task.title}</span>
                      {scheduledCount.has(task.id) && (
                        <span className="week-task-scheduled" title="本周已有安排">
                          {content.weekScheduledBadge}{scheduledCount.get(task.id)! > 1 ? `×${scheduledCount.get(task.id)}` : ''}
                        </span>
                      )}
                      <span className="week-task-progress">{task.progress}%</span>
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </aside>

      {editor && (
        <ScheduleEditor tasks={activeTasks} block={editor.block} draft={{ date: editor.date }}
          onClose={closeEditor} onSaved={handleSaved} onDeleted={handleDeleted} />
      )}
      <DragGhost dragging={drag.dragging} pointer={drag.pointer}
        label={drag.meta?.blockId ? content.weekDragBackGhost : content.dragGhostPrefix} />
    </section>
  );
}
