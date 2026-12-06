import { content } from '../../content';
import { Icon } from '../../shared/Icons';
import type { Task } from '../../shared/types';
import { formatMoment } from './time';
import { PlanHistory } from '../schedule/PlanHistory';

export type ConvertedRecordsProps = {
  records: Task[];
  loading: boolean;
  error: string;
  onRetry: () => void;
};

/**
 * 只读转换记录：只展示原任务标题、转换时进度与转换时间。
 * 这里刻意没有进度条、编辑、恢复或删除入口；记录不能从界面写回。
 */
export function ConvertedRecords({ records, loading, error, onRetry }: ConvertedRecordsProps) {
  return (
    <section aria-label={content.convertedTitle} className="min-w-0">
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 className="text-base font-semibold text-ink">{content.convertedTitle}</h2>
          <p className="mt-1 text-xs leading-5 text-muted">{content.convertedSubtitle}</p>
        </div>
        <span className="shrink-0 rounded-full bg-sun-soft px-2.5 py-1 text-xs font-semibold tabular-nums text-on-sun">
          {records.length}{content.inspirationCountUnit}
        </span>
      </div>

      <div role="status" aria-live="polite" className="min-h-5 text-sm leading-6">
        {error && (
          <p role="alert" className="text-error">
            {content.convertedLoadError}{error}
            <button type="button" onClick={onRetry} className="ml-2 font-semibold underline">{content.inspirationRetry}</button>
          </p>
        )}
      </div>

      {loading && records.length === 0 ? (
        <p className="py-6 text-center text-sm text-muted">{content.convertedLoading}</p>
      ) : records.length === 0 ? (
        <div className="px-4 py-8 text-center">
          <span className="mx-auto flex size-9 items-center justify-center rounded-xl bg-sunken text-muted" aria-hidden="true">
            <Icon name="sparkle" size={18} />
          </span>
          <p className="mt-2 text-sm font-semibold text-secondary">{content.convertedEmptyTitle}</p>
          <p className="mt-1 text-xs text-muted">{content.convertedEmptyHint}</p>
        </div>
      ) : (
        <ul className="mt-2 max-h-80 space-y-2 overflow-y-auto pr-1">
          {records.map((record) => (
            <li key={record.id} className="rounded-xl border border-line bg-sidebar p-3">
              <div className="flex items-start justify-between gap-2">
                <p className="min-w-0 break-words text-sm font-semibold text-ink">{record.title}</p>
                <span className="shrink-0 rounded-full border border-line bg-surface px-2 py-0.5 text-[11px] font-semibold text-muted">
                  {content.convertedReadonlyBadge}
                </span>
              </div>
              <p className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs tabular-nums text-muted">
                <span>{content.convertedProgressPrefix}{record.progress}%</span>
                <span>{content.convertedTimePrefix}{formatMoment(record.converted_at ?? '')}</span>
              </p>
              <PlanHistory taskId={record.id} />
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
