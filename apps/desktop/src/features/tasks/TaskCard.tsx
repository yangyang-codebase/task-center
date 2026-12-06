import { useEffect, useRef, type PointerEvent as ReactPointerEvent } from 'react';
import { content } from '../../content';
import { Icon } from '../../shared/Icons';
import { toneOf } from '../../shared/tones';
import type { Task } from '../../shared/types';
import { ProgressBar } from '../progress/ProgressBar';
import { deadlineDayLabel, isDeadlineOverdue } from './deadline';

export type TaskCardProps = {
  task: Task;
  /** F11b: local `YYYY-MM-DD`, or `''` when the task has no deadline. */
  deadline: string;
  /** The local today used for the overdue check, so a long-open window stays right. */
  today: string;
  primary: boolean;
  selected: boolean;
  dragging: boolean;
  moving: boolean;
  highlighted?: boolean;
  disabled: boolean;
  progressDisabled: boolean;
  progress: number;
  onActivate: (task: Task) => void;
  onContextMenu: (task: Task, x: number, y: number) => void;
  onPointerDown: (event: ReactPointerEvent<HTMLButtonElement>, task: Task) => void;
  onPointerMove: (event: ReactPointerEvent<HTMLButtonElement>, task: Task) => void;
  onPointerUp: (event: ReactPointerEvent<HTMLButtonElement>, task: Task) => void;
  onPointerCancel: () => void;
  onProgressPreview: (task: Task, value: number) => void;
  onProgressCommit: (task: Task, value: number) => void;
  onProgressCancel: () => void;
};

/** 一张任务卡：上半区负责拖拽与选中，下半区内联进度条；状态和保存由外壳决定。 */
export function TaskCard({
  task, deadline, today, primary, selected, dragging, moving, highlighted = false, disabled, progressDisabled, progress,
  onActivate, onContextMenu, onPointerDown, onPointerMove, onPointerUp, onPointerCancel,
  onProgressPreview, onProgressCommit, onProgressCancel,
}: TaskCardProps) {
  const overdue = deadline !== '' && isDeadlineOverdue(deadline, today);
  const tone = toneOf(task.id);
  const cardRef = useRef<HTMLLIElement>(null);

  useEffect(() => {
    if (highlighted) {
      cardRef.current?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
    }
  }, [highlighted]);

  return (
    <li ref={cardRef} data-task-id={task.id}>
      <div
        onContextMenu={(event) => {
          event.preventDefault();
          onContextMenu(task, event.clientX, event.clientY);
        }}
        style={!dragging && !selected ? { backgroundColor: tone.bg, borderColor: tone.edge } : undefined}
        className={`group relative rounded-2xl border transition ${
          dragging ? 'border-sun bg-sun-soft opacity-50 ring-2 ring-sun'
            : selected ? 'border-sun bg-sun-soft ring-1 ring-sun' : 'hover:border-sun-hover'
        } ${highlighted ? 'is-newly-created' : ''}`}>
        <button
          type="button"
          onPointerDown={(event) => onPointerDown(event, task)}
          onPointerMove={(event) => onPointerMove(event, task)}
          onPointerUp={(event) => onPointerUp(event, task)}
          onPointerCancel={onPointerCancel}
          onLostPointerCapture={onPointerCancel}
          onClick={() => onActivate(task)}
          disabled={disabled}
          aria-pressed={selected}
          title={content.dragHint}
          className={`w-full cursor-grab touch-none select-none rounded-t-2xl pr-9 text-left transition focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus active:cursor-grabbing disabled:cursor-default disabled:opacity-60 ${primary ? 'px-4 pt-4 sm:px-5 sm:pt-5' : 'px-3 pt-3 sm:px-3.5 sm:pb-1 sm:pt-3.5'}`}>
          <span className="flex min-w-0 items-start gap-2">
            <span className="mt-0.5 shrink-0 text-muted" aria-hidden="true"><Icon name="grip" size={14} /></span>
            <span className="break-words text-sm font-semibold text-ink">{task.title}</span>
          </span>
        </button>

        {task.description && (
          <p className={`mt-1 line-clamp-2 whitespace-pre-wrap break-words text-xs leading-5 text-secondary ${primary ? 'px-4 sm:px-5' : 'px-3 sm:px-3.5'}`}>
            {task.description}
          </p>
        )}
        {moving && (
          <p className={`mt-1 text-xs font-semibold text-on-sun ${primary ? 'px-4 sm:px-5' : 'px-3 sm:px-3.5'}`}>
            {content.movePending}
          </p>
        )}

        {deadline !== '' && (
          <div className={`mt-1.5 flex min-w-0 ${primary ? 'px-4 sm:px-5' : 'px-3 sm:px-3.5'}`}>
            <span data-deadline={deadline} data-deadline-state={overdue ? 'overdue' : 'upcoming'}
              title={`${content.deadlineLabel}：${deadline}`}
              className={`inline-flex items-center gap-1 rounded-lg border px-2 py-0.5 text-[11px] font-semibold tabular-nums ${
                overdue ? 'border-error/40 bg-[#FDECEE] text-error' : 'border-line bg-surface/80 text-secondary'
              }`}>
              <span>{content.deadlineBadgePrefix}{deadlineDayLabel(deadline)}</span>
              {overdue && (
                <>
                  <span aria-hidden="true" className="opacity-60">·</span>
                  <span data-deadline-overdue="true">{content.deadlineOverdue}</span>
                </>
              )}
            </span>
          </div>
        )}

        <div className={`flex items-center gap-2 ${primary ? 'px-4 pb-3.5 sm:px-5 sm:pb-4' : 'px-3 pb-2.5 sm:px-3.5 sm:pb-3'} ${task.description ? 'mt-1.5' : 'mt-2'}`}>
          <ProgressBar value={progress} label={`${content.progressLabel}：${task.title}`} disabled={progressDisabled}
            onPreview={(value) => onProgressPreview(task, value)}
            onCommit={(value) => onProgressCommit(task, value)}
            onCancel={onProgressCancel} />
          <span className={`w-[4.5ch] shrink-0 text-right font-semibold tabular-nums text-secondary ${primary ? 'text-sm' : 'text-xs'}`}>{progress}%</span>
        </div>

        <button
          type="button"
          aria-label={`操作菜单：${task.title}`}
          disabled={disabled}
          onPointerDown={(event) => event.stopPropagation()}
          onClick={(event) => {
            event.stopPropagation();
            const rect = event.currentTarget.getBoundingClientRect();
            onContextMenu(task, rect.right, rect.bottom);
          }}
          className="card-more-btn">
          <Icon name="more" size={15} />
        </button>
      </div>
    </li>
  );
}
