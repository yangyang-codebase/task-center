import { useEffect, useMemo, useRef, useState } from 'react';
import { content } from '../../content';
import { Icon } from '../../shared/Icons';
import { toneOf } from '../../shared/tones';
import { POOL_IDS, poolTitle, type BoardMessage, type PoolId, type Task } from '../../shared/types';
import { ProgressBar } from '../progress/ProgressBar';
import { PlanHistory } from '../schedule/PlanHistory';

function archivedTime(value: string | null): string {
  if (!value) return '';
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString('zh-CN', {
    year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit',
  });
}

export type ArchivePanelProps = {
  inline?: boolean;
  trash?: boolean;
  tab?: 'archive' | 'trash';
  archivedCount?: number;
  trashedCount?: number;
  onTabChange?: (tab: 'archive' | 'trash') => void;
  tasks: Task[];
  loading: boolean;
  error: string;
  notice: BoardMessage | null;
  busy: boolean;
  progressDisabled: boolean;
  progressOf: (task: Task) => number;
  onClose: () => void;
  onRetry: () => void;
  onRestore: (task: Task) => void;
  onProgressPreview: (task: Task, value: number) => void;
  onProgressCommit: (task: Task, value: number) => void;
  onProgressCancel: () => void;
};

/** 归档与回收双 Tab 页：归档支持调进度与恢复，回收站严格只读恢复（无永久删除）。 */
export function ArchivePanel({
  inline = false, trash = false, tab = trash ? 'trash' : 'archive', archivedCount, trashedCount, onTabChange,
  tasks, loading, error, notice, busy, progressDisabled, progressOf,
  onClose, onRetry, onRestore, onProgressPreview, onProgressCommit, onProgressCancel,
}: ArchivePanelProps) {
  const closeRef = useRef<HTMLButtonElement>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  const [poolFilter, setPoolFilter] = useState<'all' | PoolId>('all');
  const [sortOrder, setSortOrder] = useState<'desc' | 'asc'>('desc');
  const [search, setSearch] = useState('');

  // 打开时把焦点带进对话框，Esc 关闭；关闭后还给打开它的按钮。
  useEffect(() => {
    if (inline) return;
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    closeRef.current?.focus();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        onCloseRef.current();
      }
    };
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('keydown', onKeyDown);
      previous?.focus();
    };
  }, [inline]);

  const visibleTasks = useMemo(() => {
    const query = search.trim().toLocaleLowerCase();
    const filtered = tasks.filter((task) => (poolFilter === 'all' || task.pool === poolFilter)
      && (!query || `${task.title}\n${task.description}`.toLocaleLowerCase().includes(query)));
    return [...filtered].sort((left, right) => {
      const a = left.archived_at ?? '';
      const b = right.archived_at ?? '';
      return sortOrder === 'desc' ? b.localeCompare(a) : a.localeCompare(b);
    });
  }, [tasks, poolFilter, sortOrder, search]);

  return (
    <div className={inline ? 'max-w-[820px]' : 'fixed inset-0 z-40 flex items-start justify-center overflow-y-auto bg-ink/30 p-3 sm:p-6'}
      // 遮罩用 click 关闭；mousedown 阻止默认焦点行为，避免关闭后焦点甩到 body。
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) event.preventDefault();
      }}
      onClick={(event) => {
        if (!inline && event.target === event.currentTarget) onClose();
      }}>
      <section role={inline ? undefined : 'dialog'} aria-modal={inline ? undefined : true} aria-label={trash ? content.trashTitle : content.archiveTitle}
        onPointerDown={(event) => event.stopPropagation()}
        className={inline ? 'w-full rounded-[20px] border border-line bg-surface shadow-[var(--shadow-s1)]' : 'my-4 w-full max-w-2xl rounded-2xl border border-line bg-surface shadow-[var(--shadow-s3)]'}>
        <header className="space-y-3 border-b border-line p-4 sm:p-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            {inline && onTabChange ? (
              <div role="tablist" aria-label="整理分类" className="inline-flex rounded-xl bg-sunken p-1">
                <button type="button" role="tab" aria-selected={tab === 'archive'}
                  onClick={() => onTabChange('archive')}
                  className={`rounded-lg px-3 py-1.5 text-sm font-semibold transition ${
                    tab === 'archive' ? 'bg-sun-soft text-on-sun shadow-[var(--shadow-s1)]' : 'text-secondary hover:text-ink'
                  }`}>
                  {content.archiveEntry} <span className="ml-1 tabular-nums text-xs opacity-80">{archivedCount ?? (tab === 'archive' ? tasks.length : 0)}</span>
                </button>
                <button type="button" role="tab" aria-selected={tab === 'trash'}
                  onClick={() => onTabChange('trash')}
                  className={`rounded-lg px-3 py-1.5 text-sm font-semibold transition ${
                    tab === 'trash' ? 'bg-sun-soft text-on-sun shadow-[var(--shadow-s1)]' : 'text-secondary hover:text-ink'
                  }`}>
                  {content.trashTitle} <span className="ml-1 tabular-nums text-xs opacity-80">{trashedCount ?? (tab === 'trash' ? tasks.length : 0)}</span>
                </button>
              </div>
            ) : (
              <div className="min-w-0 flex-1">
                <h2 className="mb-1 text-xl font-semibold text-ink">{trash ? content.trashTitle : content.archiveTitle}</h2>
              </div>
            )}
            {!inline && (
              <button ref={closeRef} type="button" onClick={onClose} aria-label={content.archiveClose}
                className="shrink-0 rounded-xl border border-line p-1.5 text-muted transition hover:border-sun-hover hover:text-ink focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus">
                <Icon name="close" size={16} />
              </button>
            )}
          </div>

          <p className="text-sm leading-6 text-secondary">{trash ? content.trashSubtitle : content.archiveSubtitle}</p>

          {inline && (
            <label className="block text-xs font-medium text-secondary">
              {trash ? '搜索回收站' : '搜索归档'}
              <input type="search" value={search} onChange={(event) => setSearch(event.target.value)}
                placeholder="搜索标题或描述"
                className="mt-1 w-full rounded-xl border border-line bg-canvas px-3 py-2 text-sm text-ink focus:border-focus" />
            </label>
          )}

          {inline && (
            <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
              <div role="group" aria-label="按来源池筛选" className="flex flex-wrap items-center gap-1.5">
                {(['all', ...POOL_IDS] as const).map((pool) => {
                  const active = poolFilter === pool;
                  return (
                    <button key={pool} type="button" aria-pressed={active}
                      onClick={() => setPoolFilter(pool)}
                      className={`rounded-lg border px-2.5 py-1 text-xs font-semibold transition ${
                        active ? 'border-sun bg-sun-soft text-on-sun' : 'border-line bg-canvas text-secondary hover:border-border-strong hover:text-ink'
                      }`}>
                      {pool === 'all' ? '全部' : poolTitle(pool)}
                    </button>
                  );
                })}
              </div>
              <div role="group" aria-label="按时间排序" className="flex items-center gap-1 rounded-lg border border-line bg-canvas p-0.5 text-xs">
                <button type="button" aria-pressed={sortOrder === 'desc'} onClick={() => setSortOrder('desc')}
                  className={`rounded-md px-2 py-0.5 font-semibold transition ${sortOrder === 'desc' ? 'bg-surface text-ink shadow-[var(--shadow-s1)]' : 'text-muted hover:text-ink'}`}>
                  最新优先
                </button>
                <button type="button" aria-pressed={sortOrder === 'asc'} onClick={() => setSortOrder('asc')}
                  className={`rounded-md px-2 py-0.5 font-semibold transition ${sortOrder === 'asc' ? 'bg-surface text-ink shadow-[var(--shadow-s1)]' : 'text-muted hover:text-ink'}`}>
                  最早优先
                </button>
              </div>
            </div>
          )}
        </header>

        <div role="status" aria-live="polite" className="min-h-5 px-4 pt-3 text-sm leading-6 sm:px-5">
          {error ? <p role="alert" className="text-error">{error}</p>
            : notice ? <p className="text-success">{notice.text}</p>
            : loading ? <p className="text-muted">{trash ? content.trashLoading : content.archiveLoading}</p>
            : null}
        </div>

        <div className="p-4 pt-2 sm:p-5 sm:pt-2">
          {loading && tasks.length === 0 ? (
            <p className="py-10 text-center text-sm text-muted">{trash ? content.trashLoading : content.archiveLoading}</p>
          ) : error && tasks.length === 0 ? (
            <div role="alert" className="space-y-3 rounded-2xl border border-line bg-canvas p-5 text-sm text-error">
              <p>{content.archiveErrorPrefix}{error}</p>
              <button type="button" onClick={onRetry} disabled={busy} className="font-semibold underline disabled:opacity-50">
                {content.archiveRetry}
              </button>
            </div>
          ) : tasks.length === 0 ? (
            <div className="px-4 py-10 text-center">
              <span className="mx-auto flex size-10 items-center justify-center rounded-xl bg-sun-soft text-on-sun" aria-hidden="true"><Icon name="sparkle" size={18} /></span>
              <p className="mt-3 font-semibold text-ink">{trash ? content.trashEmptyTitle : content.archiveEmptyTitle}</p>
              <p className="mt-1 text-xs text-muted">{trash ? content.trashEmptyHint : content.archiveEmptyHint}</p>
            </div>
          ) : visibleTasks.length === 0 ? (
            <p className="py-8 text-center text-sm text-muted">当前筛选条件下没有任务</p>
          ) : (
            <ul className="space-y-2.5">
              {visibleTasks.map((task) => {
                const tone = toneOf(task.id);
                return (
                  <li key={task.id} className="rounded-2xl border p-3.5 shadow-[var(--shadow-s1)]"
                    style={{ backgroundColor: tone.bg, borderColor: tone.edge }}>
                    <div className="flex items-start justify-between gap-3">
                      <div className="min-w-0">
                        <p className="break-words font-semibold text-ink">{task.title}</p>
                        <p className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs tabular-nums text-secondary">
                          <span className="rounded-lg border border-line bg-surface/85 px-2 py-0.5 font-semibold text-ink">
                            {content.archivePoolPrefix}{poolTitle(task.pool)}
                          </span>
                          <span className={task.progress === 100 ? 'font-semibold text-success' : ''}>
                            {task.progress === 100 ? content.archiveCompleted : `${task.progress}%`}
                          </span>
                          <span className="text-muted">{trash ? content.trashTimePrefix : content.archiveTimePrefix}{archivedTime(task.archived_at)}</span>
                        </p>
                        {task.description && (
                          <p className="mt-1.5 line-clamp-2 whitespace-pre-wrap break-words text-xs leading-5 text-secondary">
                            {task.description}
                          </p>
                        )}
                      </div>
                      <button type="button" onClick={() => onRestore(task)} disabled={busy || loading}
                        aria-label={`${content.restoreAction}「${task.title}」到待办`}
                        className="shrink-0 rounded-xl border border-border-strong bg-surface px-3 py-1.5 text-sm font-semibold text-ink transition hover:border-sun-hover hover:bg-sun-soft focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-50">
                        {content.restoreAction}
                      </button>
                    </div>
                    {!trash && (
                      <div className="mt-2.5 flex items-center gap-3">
                        <ProgressBar value={progressOf(task)} label={`${content.progressLabel}：${task.title}`}
                          disabled={progressDisabled}
                          onPreview={(value) => onProgressPreview(task, value)}
                          onCommit={(value) => onProgressCommit(task, value)}
                          onCancel={onProgressCancel} />
                        <span className="w-[4.5ch] shrink-0 text-right text-xs font-semibold tabular-nums text-secondary">
                          {progressOf(task)}%
                        </span>
                      </div>
                    )}
                    {!trash && <PlanHistory taskId={task.id} disabled={busy || loading} />}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </section>
    </div>
  );
}
