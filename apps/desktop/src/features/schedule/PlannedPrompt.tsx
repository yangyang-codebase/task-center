import { useState } from 'react';
import { content } from '../../content';
import { Icon } from '../../shared/Icons';
import type { PlannedPrompt as PlannedPromptItem } from '../../shared/types';

type PlannedPromptProps = {
  items: readonly PlannedPromptItem[];
  error: string;
  disabled: boolean;
  busyTaskId: string;
  onResolve: (item: PlannedPromptItem, outcome: 'move' | 'skip') => void;
  onRetry: () => void;
};

/** The task stays in todo until its own move button is explicitly selected. */
export function PlannedPrompt({ items, error, disabled, busyTaskId, onResolve, onRetry }: PlannedPromptProps) {
  const [expanded, setExpanded] = useState(true);
  if (!items.length && !error) return null;

  return (
    <section aria-label={content.plannedPromptTitle} data-planned-prompts
      className="rounded-xl border border-sun/60 bg-sun-soft/35 px-3 py-2 shadow-[var(--shadow-s1)]">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <h2 className="text-xs font-semibold text-on-sun">{content.plannedPromptTitle}</h2>
          {items.length > 0 && (
            <span className="rounded-full bg-sun-soft px-2 py-0.5 text-[11px] font-semibold tabular-nums text-on-sun">
              {items.length}{content.countUnit}
            </span>
          )}
          {items.length > 0 && (
            <p className="hidden text-xs text-secondary sm:inline">{content.plannedPromptHint}</p>
          )}
        </div>
        {items.length > 2 && (
          <button type="button" aria-expanded={expanded} onClick={() => setExpanded((value) => !value)}
            className="inline-flex items-center gap-1 rounded-lg px-2 py-0.5 text-xs font-semibold text-on-sun transition hover:bg-sun-soft">
            <span>{expanded ? '收起' : '展开'}</span>
            <Icon name={expanded ? 'chevronUp' : 'chevronDown'} size={13} />
          </button>
        )}
      </div>

      {items.length > 0 && expanded && (
        <ul className="mt-1.5 space-y-1.5">
          {items.map((item) => (
            <li key={item.task_id} data-planned-prompt={item.task_id}
              className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line bg-surface px-2.5 py-1.5">
              <div className="min-w-0 text-xs sm:text-sm">
                <span className="break-words font-semibold text-ink">{item.title}</span>
                <span className="ml-2 text-xs tabular-nums text-muted">
                  {content.plannedPromptCountPrefix}{item.block_count}{content.plannedPromptCountSuffix}
                </span>
              </div>
              <div className="flex shrink-0 gap-1.5">
                <button type="button" disabled={disabled || !!busyTaskId} onClick={() => onResolve(item, 'move')}
                  aria-label={`${content.plannedPromptMove}：${item.title}`}
                  className="btn-sun px-2.5 py-1 text-xs">
                  {content.plannedPromptMove}
                </button>
                <button type="button" disabled={disabled || !!busyTaskId} onClick={() => onResolve(item, 'skip')}
                  aria-label={`${content.plannedPromptSkip}：${item.title}`}
                  className="rounded-lg border border-border-strong bg-surface px-2.5 py-1 text-xs font-semibold text-secondary transition hover:bg-sunken hover:text-ink focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-50">
                  {content.plannedPromptSkip}
                </button>
              </div>
            </li>
          ))}
        </ul>
      )}
      {error && (
        <div role="alert" className="mt-1.5 text-xs text-error">
          <span>{error}</span>{' '}
          <button type="button" onClick={onRetry} disabled={disabled} className="font-semibold underline disabled:opacity-50">
            {content.plannedPromptRetry}
          </button>
        </div>
      )}
    </section>
  );
}
