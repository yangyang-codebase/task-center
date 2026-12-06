import { useEffect, useState } from 'react';
import { listBlocks } from '../../shared/api';
import type { ScheduleBlock } from '../../shared/types';

/** A lazy, read-only list of plans retained for an archived/converted task. */
export function PlanHistory({ taskId, disabled = false }: { taskId: string; disabled?: boolean }) {
  const [open, setOpen] = useState(false);
  const [blocks, setBlocks] = useState<ScheduleBlock[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  const [reload, setReload] = useState(0);

  useEffect(() => {
    if (!open) return;
    let active = true;
    setLoading(true);
    setError('');
    void listBlocks(taskId).then((value) => {
      if (active) setBlocks(value);
    }, () => {
      if (active) setError('无法读取保留的排期。');
    }).finally(() => {
      if (active) setLoading(false);
    });
    return () => { active = false; };
  }, [open, taskId, reload]);

  return (
    <div className="mt-2 border-t border-line/70 pt-2">
      <button type="button" aria-expanded={open} disabled={disabled}
        onClick={() => setOpen((value) => !value)}
        className="text-xs font-semibold text-secondary underline decoration-dotted underline-offset-2 hover:text-ink disabled:opacity-50">
        {open ? '收起原排期' : '查看原排期'}
      </button>
      {open && (
        <div className="mt-2 text-xs">
          {loading && <p role="status" className="text-muted">正在读取原排期…</p>}
          {error && <p role="alert" className="text-error">{error} <button type="button" className="underline" onClick={() => { setBlocks(null); setReload((value) => value + 1); }}>重试</button></p>}
          {blocks && blocks.length === 0 && <p className="text-muted">没有保留的排期。</p>}
          {blocks && blocks.length > 0 && (
            <ul className="space-y-1.5" aria-label="保留的原排期">
              {blocks.map((block) => (
                <li key={block.id} className="rounded-lg bg-surface/80 px-2.5 py-1.5 text-secondary">
                  <span className="tabular-nums">{block.start_at} 至 {block.end_at}</span>
                  {block.elapsed_minutes !== null && <span className="ml-2 text-muted">{block.elapsed_minutes} 分钟</span>}
                  {block.time_issue && <span className="ml-2 text-warning">时间需确认</span>}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}
