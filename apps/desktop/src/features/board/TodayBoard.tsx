import { useEffect, useMemo, useState, type PointerEvent as ReactPointerEvent } from 'react';
import { content } from '../../content';
import { createBlock, errorDetails, listBlocksRange, removeTaskBlocksFromBeijingDay, scheduleTimeZone } from '../../shared/api';
import { Icon } from '../../shared/Icons';
import { toneOf } from '../../shared/tones';
import type { PoolId, ScheduleBlock, Task } from '../../shared/types';
import type { TaskBoard } from '../../app/state';
import { addDays, beijingScheduleBlock, beijingWallToLocal, clockLabel, freeGaps, placeBlocks, scheduleTimeLabel } from '../schedule/layout';
import { ScheduleEditor } from '../schedule/ScheduleEditor';
import { ProgressBar } from '../progress/ProgressBar';
import { PoolColumn } from '../pools/PoolColumn';
import { deadlineDayLabel, isDeadlineOverdue } from '../tasks/deadline';
import { CatMascot } from './CatMascot';
import { DragGhost, dropValue, useTaskDrag, type DropTarget } from './useTaskDrag';

/** The five dates the reference date strip offers: two back, today, two ahead. */
const DATE_OFFSETS = [-2, -1, 0, 1, 2];
const DATE_LABELS = ['前天', '昨天', '今日', '明天', '后天'];
const WEEKDAYS = ['周日', '周一', '周二', '周三', '周四', '周五', '周六'];
const PANEL_STORAGE_KEY = 'task-center.board-panel-open';
const PLAN_WINDOW_START = 9 * 60;
const PLAN_WINDOW_END = 23 * 60;
const PLAN_SLOT_MINUTES = 60;

function dateParts(date: string) {
  const [year, month, day] = date.split('-').map(Number);
  const weekday = WEEKDAYS[new Date(year, month - 1, day).getDay()];
  return { weekday, day: String(day) };
}

function newKey(): string {
  return `board-day-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

function readInitialPanelOpen(): boolean {
  try {
    const saved = window.localStorage.getItem(PANEL_STORAGE_KEY);
    if (saved === 'true') return true;
    if (saved === 'false') return false;
  } catch { /* ignore storage restrictions */ }
  return window.innerWidth >= 960;
}

type BoardScheduleEditorState = {
  block: ScheduleBlock | null;
  date: string;
  taskId?: string;
};

export type TodayBoardProps = {
  board: TaskBoard;
  /** App owns the editor dialog; the board only asks for it. */
  onEditTask: (task: Task) => void;
  /** Bump the shared schedule revision so the week/day views reload their blocks. */
  onScheduleChanged: () => void;
};

/**
 * Board page:
 * - Today shows `pool === 'today'` execution cards in a compact 3-col grid.
 * - Tomorrow/DayAfter show planned `task_blocks` with auto first free >= 09:00 1h placement.
 * - Yesterday/BeforeYesterday are read-only history views.
 * - Right pool panel (`必做` above `待办`) is persistent & collapsible at >= 960px and falls back to an overlay drawer at < 960px.
 */
export function TodayBoard({ board, onEditTask, onScheduleChanged }: TodayBoardProps) {
  const {
    tasks, today, loading, loadError, locked, selected, moving, boardMessage, savingProgress,
    clipboardSnapshot, clearClipboard, pasteIntoPool, newlyCreatedId,
    progressOf, previewProgress, cancelProgressPreview, commitProgress, deadlineOf,
    openTaskMenu, retryRead, moveTask,
  } = board;

  const [selectedDate, setSelectedDate] = useState(today);
  const [drawerOpen, setDrawerOpen] = useState<boolean>(readInitialPanelOpen);
  const [blocks, setBlocks] = useState<ScheduleBlock[]>([]);
  const [reloadToken, setReloadToken] = useState(0);
  const [planningId, setPlanningId] = useState('');
  const [actionError, setActionError] = useState('');
  const [fullDayFallback, setFullDayFallback] = useState<{ task: Task; date: string } | null>(null);
  const [planToast, setPlanToast] = useState<{ text: string; block: ScheduleBlock; date: string } | null>(null);
  const [scheduleEditor, setScheduleEditor] = useState<BoardScheduleEditorState | null>(null);

  const tasksRevision = useMemo(() => tasks.reduce((total, task) => total + task.revision, 0), [tasks]);
  const rangeStart = addDays(today, -2);
  const rangeEnd = addDays(today, 2);
  const dates = useMemo(() => DATE_OFFSETS.map((offset) => addDays(today, offset)), [today]);

  useEffect(() => {
    if (!dates.includes(selectedDate)) setSelectedDate(today);
  }, [dates, selectedDate, today]);

  useEffect(() => {
    if (!newlyCreatedId) return;
    setDrawerOpen(true);
  }, [newlyCreatedId]);

  useEffect(() => {
    let cancelled = false;
    listBlocksRange(addDays(rangeStart, -1), addDays(rangeEnd, 1))
      .then((result) => { if (!cancelled) setBlocks(result); })
      .catch(() => { if (!cancelled) setBlocks([]); });
    return () => { cancelled = true; };
  }, [rangeStart, rangeEnd, reloadToken, tasksRevision, today]);

  function togglePanel(next?: boolean) {
    setDrawerOpen((prev) => {
      const value = next ?? !prev;
      try {
        window.localStorage.setItem(PANEL_STORAGE_KEY, String(value));
      } catch { /* ignore storage restrictions */ }
      return value;
    });
  }

  const activeTasks = tasks.filter((task) => !task.converted_at && !task.archived_at);
  const isToday = selectedDate === today;
  const isFuture = selectedDate > today;
  const isPast = selectedDate < today;

  const beijingBlocks = useMemo(() => blocks.filter((block) => tasks.some((task) => task.id === block.task_id && !task.archived_at && !task.converted_at)).map(beijingScheduleBlock), [blocks, tasks]);
  const dayEntries = useMemo(() => placeBlocks(isFuture ? beijingBlocks : blocks, selectedDate), [blocks, beijingBlocks, isFuture, selectedDate]);
  const plannedTimes = useMemo(() => {
    const map = new Map<string, string[]>();
    for (const entry of dayEntries) {
      const label = scheduleTimeLabel(entry.block, selectedDate, entry.start, entry.end);
      const list = map.get(entry.block.task_id) ?? [];
      list.push(label);
      map.set(entry.block.task_id, list);
    }
    return map;
  }, [dayEntries, selectedDate]);

  const dateBlockCounts = useMemo(() => {
    const counts = new Map<string, number>();
    for (const date of dates) {
      const taskIds = new Set(placeBlocks(date > today ? beijingBlocks : blocks, date).map((entry) => entry.block.task_id));
      counts.set(date, taskIds.size);
    }
    return counts;
  }, [blocks, beijingBlocks, dates, today]);

  const plannedIds = new Set(dayEntries.map((entry) => entry.block.task_id));
  const cards = isToday
    ? activeTasks.filter((task) => task.pool === 'today')
    : activeTasks.filter((task) => plannedIds.has(task.id));
  const drawerCount = activeTasks.filter((task) => task.pool === 'todo' || task.pool === 'must').length;

  async function planForDate(task: Task, date: string) {
    if (planningId) return;
    if (date < today) {
      setActionError('历史日期为只读视图，不能拖入新安排。');
      return;
    }
    const existingForDate = placeBlocks(date > today ? beijingBlocks : blocks, date);
    if (existingForDate.some((entry) => entry.block.task_id === task.id)) {
      setActionError(content.boardPlanDuplicate);
      setPlanToast(null);
      setFullDayFallback(null);
      return;
    }
    const freeSlot = freeGaps(existingForDate, PLAN_WINDOW_START, PLAN_WINDOW_END)
      .find(([start, end]) => end - start >= PLAN_SLOT_MINUTES);
    if (!freeSlot) {
      setPlanToast(null);
      setFullDayFallback({ task, date });
      setActionError('这一天 09:00–23:00 已排满，请点选时间手动调整');
      return;
    }

    const startMinute = freeSlot[0];
    const endMinute = startMinute + PLAN_SLOT_MINUTES;
    const startLabel = clockLabel(startMinute);
    const endLabel = clockLabel(endMinute);

    setActionError('');
    setFullDayFallback(null);
    setPlanToast(null);
    setPlanningId(task.id);
    try {
      const created = await createBlock(task.id, beijingWallToLocal(`${date}T${startLabel}`), beijingWallToLocal(`${date}T${endLabel}`), newKey());
      setReloadToken((value) => value + 1);
      onScheduleChanged();
      setPlanToast({
        text: `已排到 ${startLabel}–${endLabel}`,
        block: created,
        date,
      });
    } catch (reason) {
      setActionError(`${content.boardPlanFailed}${errorDetails(reason).message}`);
    } finally {
      setPlanningId('');
    }
  }

  async function removeFromDate(task: Task, date: string) {
    if (planningId || date < today) return;
    setActionError('');
    setFullDayFallback(null);
    setPlanToast(null);
    if (date === today) {
      if (task.pool !== 'todo') void moveTask(task, 'todo');
      return;
    }
    setPlanningId(task.id);
    try {
      const zone = await scheduleTimeZone();
      await removeTaskBlocksFromBeijingDay(task.id, date, zone);
      setReloadToken((value) => value + 1);
      onScheduleChanged();
    } catch (reason) {
      setActionError(`${content.boardPlanFailed}${errorDetails(reason).message}`);
    } finally {
      setPlanningId('');
    }
  }

  function handleQuickSchedule(task: Task, target: 'tomorrow' | 'dayAfter' | 'pick') {
    if (target === 'tomorrow') {
      void planForDate(task, addDays(today, 1));
      return;
    }
    if (target === 'dayAfter') {
      void planForDate(task, addDays(today, 2));
      return;
    }
    setScheduleEditor({
      block: null,
      date: selectedDate >= today ? selectedDate : addDays(today, 1),
      taskId: task.id,
    });
  }

  function openCardMenu(task: Task, x: number, y: number) {
    const isScheduledOnSelected = !isToday && plannedIds.has(task.id);
    openTaskMenu(task, x, y, {
      plannedDate: isScheduledOnSelected ? selectedDate : undefined,
      onRemovePlannedDate: isFuture && isScheduledOnSelected ? () => { void removeFromDate(task, selectedDate); } : undefined,
      onQuickSchedule: handleQuickSchedule,
    });
  }

  function handleDrop(task: Task, target: DropTarget) {
    if (target.kind === 'pool') {
      if (task.pool !== target.pool) void moveTask(task, target.pool);
      return;
    }
    if (target.kind === 'weekday' || target.kind === 'drawer') return;
    if (target.date < today) {
      setActionError('历史日期为只读视图，不能拖入新安排。');
      return;
    }
    if (target.date === today) {
      if (task.pool !== 'today') void moveTask(task, 'today');
      return;
    }
    void planForDate(task, target.date);
  }

  const drag = useTaskDrag({ disabled: locked || loading || !!loadError, onDrop: handleDrop });

  function editTask(task: Task) {
    if (drag.shouldSuppressClick()) return;
    onEditTask(task);
  }

  function drawerProps(poolId: PoolId) {
    const pool = content.pools.find((item) => item.id === poolId)!;
    const items = tasks.filter((item) => item.pool === poolId);
    return {
      pool, poolId, items,
      primary: false,
      active: drag.target === dropValue({ kind: 'pool', pool: poolId }),
      dragging: drag.dragging,
    };
  }

  const surfaceHeading = isToday
    ? content.pools[1].title
    : isFuture
      ? `${selectedDate.slice(5).replace('-', '/')} · 计划 ${cards.length} 项`
      : `${selectedDate.slice(5).replace('-', '/')} · 历史计划（只读）`;

  const surfaceSubtitle = isToday
    ? content.boardSubtitle
    : isFuture
      ? '北京时间排期 · 移出仅裁除所选日 00:00–24:00；拖入自动找 ≥09:00 首空档'
      : '只读历史计划 · 展示该日曾安排的时段';

  return (
    <section aria-label={content.boardTitle} data-page-board className="today-board">
      <div className="today-board-top">
        <div className="date-strip" role="group" aria-label={content.boardDateStripLabel}>
          {dates.map((date, index) => {
            const parts = dateParts(date);
            const active = date === selectedDate;
            const offset = DATE_OFFSETS[index];
            const pastChip = offset < 0;
            const futureChip = offset > 0;
            const count = dateBlockCounts.get(date) ?? 0;
            return (
              <button key={date} type="button" data-board-date={date} aria-pressed={active}
                onClick={() => {
                  setSelectedDate(date);
                  setActionError('');
                  setFullDayFallback(null);
                  setPlanToast(null);
                }}
                className={`date-chip ${active ? 'is-active' : ''} ${pastChip ? 'is-past' : ''} ${offset === 0 ? 'is-today-mode' : ''}`}>
                <span className="date-chip-label">{DATE_LABELS[index]}</span>
                <span className="date-chip-day">{parts.day}</span>
                <span className="date-chip-weekday">{parts.weekday}</span>
                {futureChip && count > 0 && (
                  <span className="date-chip-badge" aria-hidden="true">{count}</span>
                )}
                {pastChip && (
                  <span className="date-chip-history" aria-hidden="true">
                    <Icon name="history" size={11} />
                  </span>
                )}
              </button>
            );
          })}
        </div>
        <button type="button" data-board-drawer-toggle aria-expanded={drawerOpen}
          onClick={() => togglePanel()}
          className="drawer-toggle">
          <Icon name={drawerOpen ? 'chevronRight' : 'chevronLeft'} size={16} />
          <span>{drawerOpen ? content.boardDrawerClose : content.boardDrawerOpen}</span>
          <span className="drawer-count">{drawerCount}</span>
        </button>
      </div>

      {clipboardSnapshot && (
        <div role="status" className="mb-2.5 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-sun bg-sun-soft/75 px-3 py-2 text-xs text-on-sun">
          <div className="flex min-w-0 items-center gap-2">
            <Icon name="clipboard" size={14} className="shrink-0" />
            <span className="truncate font-semibold">
              已复制「{clipboardSnapshot.title}」· 鼠标移到目标池按 Ctrl+V，或点池头「粘贴到此池」
            </span>
          </div>
          <button type="button" onClick={clearClipboard}
            className="shrink-0 rounded-lg border border-sun-hover bg-surface px-2.5 py-1 text-xs font-semibold text-on-sun transition hover:bg-sun-soft">
            取消 (Esc)
          </button>
        </div>
      )}

      <div role="status" aria-live="polite" className="mb-2 min-h-6 text-sm leading-6">
        {actionError ? (
          <div role="alert" className="flex flex-wrap items-center gap-2 text-error">
            <span>{actionError}</span>
            {fullDayFallback && (
              <button type="button"
                onClick={() => setScheduleEditor({ block: null, date: fullDayFallback.date, taskId: fullDayFallback.task.id })}
                className="rounded-lg border border-sun bg-sun-soft px-2 py-0.5 text-xs font-semibold text-on-sun hover:bg-sun">
                选时间安排
              </button>
            )}
          </div>
        ) : planToast ? (
          <div className="flex flex-wrap items-center gap-2 text-success">
            <span>{planToast.text}</span>
            <button type="button"
              onClick={() => setScheduleEditor({ block: planToast.block, date: planToast.date })}
              className="rounded-lg border border-sun bg-sun-soft px-2 py-0.5 text-xs font-semibold text-on-sun hover:bg-sun">
              修改
            </button>
          </div>
        ) : boardMessage ? (
          boardMessage.tone === 'error'
            ? <p role="alert" className="text-error">{boardMessage.text}{boardMessage.hint && <span className="ml-2 font-normal text-muted">{boardMessage.hint}</span>}</p>
            : <p className="text-success">{boardMessage.text}</p>
        ) : savingProgress ? <p className="text-muted">{content.progressPending}</p> : planningId ? <p className="text-muted">{content.boardPlanPending}</p> : drag.dragging ? <p className="text-muted">{content.draggingHint}</p> : null}
      </div>

      {loading ? <p className="py-12 text-center text-sm text-muted">{content.loading}</p> : loadError ? (
        <div role="alert" className="space-y-3 rounded-2xl border border-line bg-surface p-6 text-sm text-error shadow-[var(--shadow-s1)]">
          <p>{content.loadError}{loadError}</p>
          <button type="button" onClick={retryRead} disabled={locked} className="font-semibold underline">{content.retryLoad}</button>
        </div>
      ) : (
        <div className="today-board-layout">
          <div
            className={`board-surface ${!isPast && drag.target === dropValue({ kind: 'day', date: selectedDate }) ? 'is-drop-target' : ''} ${isToday && clipboardSnapshot ? 'is-paste-ready' : ''}`}
            data-pool={isToday ? 'today' : undefined}
            data-drop={!isPast ? dropValue({ kind: 'day', date: selectedDate }) : undefined}
            data-board-date-active={selectedDate}>
            <div className="board-surface-head">
              <div className="min-w-0">
                <div className="flex items-center gap-2">
                  {isToday && <span className="block h-1.5 w-6 shrink-0 rounded-full bg-pool-today" aria-hidden="true" />}
                  <h2 className="text-base font-semibold text-ink">{surfaceHeading}</h2>
                  <span className="rounded-full bg-sun-soft px-2 py-0.5 text-xs font-semibold tabular-nums text-on-sun">
                    {cards.length}{content.countUnit}
                  </span>
                </div>
                <p className="mt-0.5 text-xs text-muted">{surfaceSubtitle}</p>
              </div>
              {isToday && clipboardSnapshot && (
                <button type="button" onClick={() => { void pasteIntoPool('today'); }} disabled={locked}
                  className="rounded-lg border border-sun bg-sun-soft px-2.5 py-1 text-xs font-semibold text-on-sun transition hover:bg-sun disabled:opacity-50">
                  粘贴到此池
                </button>
              )}
            </div>

            {cards.length === 0 ? (
              <div className="board-empty">
                <span aria-hidden="true"><Icon name="sparkle" size={20} /></span>
                <p className="mt-3 text-sm font-semibold text-ink">
                  {isToday ? content.pools[1].emptyTitle : content.boardEmptyTitle}
                </p>
                <p className="mt-1 text-xs text-muted">
                  {isPast ? '这一天没有记录过排期块' : isToday ? content.pools[1].emptyHint : content.boardEmptyHint}
                </p>
              </div>
            ) : (
              <ul className="today-cards" aria-label={`${content.boardTitle}任务`}>
                {cards.map((task) => {
                  const tone = toneOf(task.id);
                  const progress = progressOf(task);
                  const deadline = deadlineOf(task.id);
                  const overdue = deadline !== '' && isDeadlineOverdue(deadline, today);
                  const scheduleLabels = plannedTimes.get(task.id) ?? [];
                  const scheduleText = scheduleLabels.join(' · ');
                  const cardSelected = selected?.id === task.id;
                  return (
                    <li key={task.id} data-task-card={task.id} data-task-id={task.id}
                      onContextMenu={(event) => { event.preventDefault(); openCardMenu(task, event.clientX, event.clientY); }}
                      className={`today-card group ${cardSelected ? 'ring-2 ring-sun' : ''}`}
                      style={{ background: tone.bg, borderColor: tone.edge }}>
                      <button type="button" className="today-card-main"
                        onPointerDown={(event: ReactPointerEvent<HTMLButtonElement>) => drag.begin(event, task)}
                        onPointerMove={(event: ReactPointerEvent<HTMLButtonElement>) => drag.move(event)}
                        onPointerUp={(event: ReactPointerEvent<HTMLButtonElement>) => drag.end(event)}
                        onPointerCancel={() => drag.cancel()}
                        onClick={() => editTask(task)}
                        disabled={locked}
                        aria-pressed={cardSelected}
                        title={content.dragHint}>
                        <span className="today-mascot" aria-hidden="true">
                          <CatMascot progress={progress} tone={tone.index} />
                        </span>
                        <span className="today-card-title">
                          <span>{task.title}</span>
                        </span>
                      </button>

                      <div className="today-card-top" style={{ order: -1 }}>
                        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                          <span className={`rounded-md px-1.5 py-0.5 text-[10px] font-semibold ${
                            isToday ? 'bg-sun-soft text-on-sun' : isPast ? 'bg-sunken text-muted' : 'bg-surface/85 text-secondary border border-line'
                          }`}>
                            {isToday ? '今日' : isPast ? '历史' : '已排期'}
                          </span>
                          {deadline !== '' && (
                            <span data-deadline={deadline} data-deadline-state={overdue ? 'overdue' : 'upcoming'}
                              className={`today-deadline ${overdue ? 'is-overdue' : ''}`}>
                              <span>{content.deadlineBadgePrefix}{deadlineDayLabel(deadline)}</span>
                              {overdue && (
                                <>
                                  <span aria-hidden="true" className="opacity-60">·</span>
                                  <span data-deadline-overdue="true">{content.deadlineOverdue}</span>
                                </>
                              )}
                            </span>
                          )}
                        </div>
                      </div>

                      {task.description && (
                        <p className="today-card-desc">{task.description}</p>
                      )}

                      {scheduleText !== '' && (
                        <span className="today-planned" title={scheduleText}>
                          <Icon name="calendar" size={12} className="shrink-0" />
                          <span className="today-planned-text">{scheduleText}</span>
                        </span>
                      )}

                      <div className="today-card-foot">
                        <ProgressBar value={progress} label={`${content.progressLabel}：${task.title}`}
                          disabled={locked || loading || !!loadError}
                          onPreview={(value) => previewProgress(task, value)}
                          onCommit={(value) => { void commitProgress(task, value); }}
                          onCancel={cancelProgressPreview} />
                        <span className="today-progress-value">{progress}%</span>
                      </div>

                      <button type="button"
                        aria-label={`操作菜单：${task.title}`}
                        disabled={locked}
                        onPointerDown={(event) => event.stopPropagation()}
                        onClick={(event) => {
                          event.stopPropagation();
                          const rect = event.currentTarget.getBoundingClientRect();
                          openCardMenu(task, rect.right, rect.bottom);
                        }}
                        className="card-more-btn">
                        <Icon name="more" size={15} />
                      </button>
                    </li>
                  );
                })}
              </ul>
            )}
          </div>

          <aside className={`pool-panel ${drawerOpen ? 'is-open' : ''}`} aria-label={content.boardDrawerTitle} inert={!drawerOpen}>
            <div className="pool-panel-body" aria-hidden={!drawerOpen}>
              <button type="button" className="drawer-close" aria-label={content.boardDrawerClose}
                onClick={() => togglePanel(false)}>
                <Icon name="close" size={16} />
              </button>
              <div className="pool-drawer-head">
                <h2>{content.boardDrawerTitle}</h2>
                <p>{content.boardDrawerHint}</p>
              </div>
              {(['must', 'todo'] as PoolId[]).map((poolId) => {
                const props = drawerProps(poolId);
                return (
                  <div key={poolId} data-drop={dropValue({ kind: 'pool', pool: poolId })}
                    className={`drawer-pool ${props.active ? 'is-drop-target' : ''}`}>
                    <PoolColumn {...props} selectedId={selected?.id ?? null} movingId={moving}
                      newlyCreatedId={newlyCreatedId}
                      hasClipboard={clipboardSnapshot !== null}
                      cardDisabled={locked} progressDisabled={locked || loading || !!loadError}
                      progressOf={progressOf} deadlineOf={deadlineOf} today={today}
                      onHover={() => {}} onLeave={() => {}}
                      onPasteHere={() => { void pasteIntoPool(poolId); }}
                      onCardActivate={editTask}
                      onCardContextMenu={openCardMenu}
                      onCardPointerDown={drag.begin} onCardPointerMove={drag.move}
                      onCardPointerUp={drag.end} onCardPointerCancel={drag.cancel}
                      onProgressPreview={previewProgress}
                      onProgressCommit={(task, value) => { void commitProgress(task, value); }}
                      onProgressCancel={cancelProgressPreview} />
                  </div>
                );
              })}
            </div>
          </aside>
        </div>
      )}

      {scheduleEditor && (
        <ScheduleEditor
          tasks={activeTasks}
          block={scheduleEditor.block}
          draft={scheduleEditor.date > today ? {
            date: beijingWallToLocal(`${scheduleEditor.date}T09:00`).slice(0, 10),
            start: beijingWallToLocal(`${scheduleEditor.date}T09:00`).slice(11, 16),
            end: beijingWallToLocal(`${scheduleEditor.date}T10:00`).slice(11, 16),
            taskId: scheduleEditor.taskId,
          } : { date: scheduleEditor.date, taskId: scheduleEditor.taskId }}
          onClose={() => setScheduleEditor(null)}
          onSaved={() => {
            setReloadToken((value) => value + 1);
            setPlanToast(null);
            setFullDayFallback(null);
            setActionError('');
            onScheduleChanged();
          }}
          onDeleted={() => {
            setReloadToken((value) => value + 1);
            setPlanToast(null);
            onScheduleChanged();
          }}
        />
      )}

      <DragGhost dragging={drag.dragging} pointer={drag.pointer} label={content.dragGhostPrefix} />
    </section>
  );
}
