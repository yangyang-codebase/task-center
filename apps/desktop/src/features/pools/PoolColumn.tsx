import type { PointerEvent as ReactPointerEvent } from 'react';
import { content } from '../../content';
import { Icon } from '../../shared/Icons';
import type { PoolContent, PoolId, Task } from '../../shared/types';
import { TaskCard } from '../tasks/TaskCard';

const poolAccent: Record<PoolId, string> = {
  todo: 'bg-pool-todo',
  today: 'bg-pool-today',
  must: 'bg-pool-must',
};

export type PoolColumnProps = {
  pool: PoolContent;
  poolId: PoolId;
  primary: boolean;
  items: Task[];
  active: boolean;
  dragging: Task | null;
  selectedId: string | null;
  movingId: string;
  newlyCreatedId?: string;
  hasClipboard?: boolean;
  cardDisabled: boolean;
  progressDisabled: boolean;
  progressOf: (task: Task) => number;
  /** F11b: the task's deadline date, or `''`; `today` decides the overdue style. */
  deadlineOf: (taskId: string) => string;
  today: string;
  onHover: (poolId: PoolId) => void;
  onLeave: (poolId: PoolId) => void;
  onPasteHere?: () => void;
  onCardActivate: (task: Task) => void;
  onCardContextMenu: (task: Task, x: number, y: number) => void;
  onCardPointerDown: (event: ReactPointerEvent<HTMLButtonElement>, task: Task) => void;
  onCardPointerMove: (event: ReactPointerEvent<HTMLButtonElement>, task: Task) => void;
  onCardPointerUp: (event: ReactPointerEvent<HTMLButtonElement>, task: Task) => void;
  onCardPointerCancel: () => void;
  onProgressPreview: (task: Task, value: number) => void;
  onProgressCommit: (task: Task, value: number) => void;
  onProgressCancel: () => void;
};

/** 一个任务池：池头、空状态、卡片列表和拖拽落点提示。 */
export function PoolColumn({
  pool, poolId, primary, items, active, dragging, selectedId, movingId, newlyCreatedId = '', hasClipboard = false,
  cardDisabled, progressDisabled, progressOf, deadlineOf, today,
  onHover, onLeave, onPasteHere, onCardActivate, onCardContextMenu, onCardPointerDown, onCardPointerMove,
  onCardPointerUp, onCardPointerCancel, onProgressPreview, onProgressCommit, onProgressCancel,
}: PoolColumnProps) {
  return (
    <section aria-label={`${pool.title}池`} data-pool={poolId}
      onPointerEnter={() => onHover(poolId)}
      onPointerLeave={() => onLeave(poolId)}
      className={`min-w-0 rounded-2xl border bg-surface p-3 shadow-[var(--shadow-s1)] transition sm:p-3.5 ${
        active ? 'border-sun ring-2 ring-sun-soft'
          : dragging && dragging.pool !== poolId ? 'border-dashed border-sun-hover'
          : hasClipboard ? 'is-paste-ready'
          : primary ? 'border-sun/60' : 'border-line'
      }`}>
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <span className={`block h-1.5 shrink-0 rounded-full ${primary ? 'w-7' : 'w-5'} ${poolAccent[poolId]}`} aria-hidden="true" />
            <h2 className={`truncate font-semibold text-ink ${primary ? 'text-base sm:text-lg' : 'text-sm sm:text-base'}`}>{pool.title}</h2>
          </div>
          <p className="mt-0.5 text-[11px] leading-4 text-muted">{pool.hint}</p>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {hasClipboard && onPasteHere && (
            <button type="button" onClick={onPasteHere} disabled={cardDisabled}
              className="rounded-lg border border-sun bg-sun-soft px-2 py-0.5 text-[11px] font-semibold text-on-sun transition hover:bg-sun disabled:opacity-50">
              粘贴到此池
            </button>
          )}
          <span className={`shrink-0 rounded-full bg-sun-soft px-2 py-0.5 font-semibold tabular-nums text-on-sun ${primary ? 'text-xs' : 'text-[11px]'}`}>
            {items.length}{content.countUnit}
          </span>
        </div>
      </div>

      <div className="mt-3 space-y-2.5">
        {items.length === 0 ? (
          <div className={`rounded-xl border border-dashed text-center transition ${primary ? 'px-3 py-6' : 'px-3 py-5'} ${active ? 'border-sun bg-sun-soft' : 'border-line bg-canvas'}`}>
            <span className="mx-auto flex size-9 items-center justify-center rounded-xl bg-sun-soft text-on-sun" aria-hidden="true">
              <Icon name="sparkle" size={18} />
            </span>
            <p className="mt-2.5 text-sm font-semibold text-ink">{pool.emptyTitle}</p>
            <p className="mt-1 text-xs text-muted">{active ? content.dropNow : pool.emptyHint}</p>
          </div>
        ) : (
          <ul className="space-y-2.5" aria-label={`${pool.title}任务`}>
            {items.map((task) => (
              <TaskCard key={task.id} task={task} primary={primary}
                deadline={deadlineOf(task.id)} today={today}
                selected={selectedId === task.id}
                dragging={dragging?.id === task.id}
                moving={movingId === task.id}
                highlighted={newlyCreatedId === task.id}
                disabled={cardDisabled}
                progressDisabled={progressDisabled}
                progress={progressOf(task)}
                onActivate={onCardActivate}
                onContextMenu={onCardContextMenu}
                onPointerDown={onCardPointerDown}
                onPointerMove={onCardPointerMove}
                onPointerUp={onCardPointerUp}
                onPointerCancel={onCardPointerCancel}
                onProgressPreview={onProgressPreview}
                onProgressCommit={onProgressCommit}
                onProgressCancel={onProgressCancel} />
            ))}
          </ul>
        )}
        {dragging && dragging.pool !== poolId && items.length > 0 && (
          <div className={`rounded-xl border-2 border-dashed text-center font-semibold transition ${primary ? 'px-4 py-4 text-sm' : 'px-3 py-3 text-xs'} ${active ? 'border-sun bg-sun-soft text-on-sun' : 'border-border-strong text-muted'}`}>
            {active ? content.dropNow : content.dropHint}
          </div>
        )}
      </div>
    </section>
  );
}
