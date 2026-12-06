import { useState } from 'react';
import { content } from '../../content';
import { Icon } from '../../shared/Icons';
import type { BoardMessage } from '../../shared/types';

export type StartupSectionProps = {
  /** Read back from the Startup folder, not a stored preference. */
  enabled: boolean;
  /** The exact `.cmd` file the switch creates or deletes. */
  path: string;
  /** Backend explanation when the file exists but is unreadable or points elsewhere. */
  error: string;
  busy: boolean;
  message: BoardMessage | null;
  disabled: boolean;
  onToggle: (enabled: boolean) => void;
};

/**
 * EP58「开机提醒」设置区：键值状态摘要 + 开关控制 + 折叠技术说明（保留 #startup-hint 在 DOM）。
 */
export function StartupSection({
  enabled, path, error, busy, message, disabled, onToggle,
}: StartupSectionProps) {
  const [showHint, setShowHint] = useState(false);

  return (
    <section id="settings-startup" aria-label={content.startupTitle}
      className="mt-5 scroll-mt-14 rounded-[20px] border border-line bg-surface p-4 shadow-[var(--shadow-s1)] sm:p-5">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex min-w-0 items-start gap-3">
          <span className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-sun-soft text-on-sun" aria-hidden="true"><Icon name="clock" size={18} /></span>
          <div className="min-w-0">
            <h2 className="text-lg font-semibold text-ink">{content.startupTitle}</h2>
            <p className="mt-0.5 text-sm text-secondary">{content.startupSubtitle}</p>
          </div>
        </div>
        <span className={`shrink-0 rounded-full px-2.5 py-1 text-xs font-semibold ${
          enabled ? 'bg-ok-soft text-success' : 'bg-sunken text-muted'
        }`}>
          开机自启：{enabled ? '已开启' : '未开启'}
        </span>
      </div>

      <div role="status" aria-live="polite" className="mt-2.5 min-h-5 text-xs leading-5">
        {busy ? (
          <p className="text-muted">{content.startupStateBusy}</p>
        ) : message && message.tone === 'error' ? (
          <p role="alert" className="break-words text-error">{message.text}</p>
        ) : message ? (
          <p className="text-success">{message.text}</p>
        ) : (
          <p className={enabled ? 'text-success' : 'text-muted'}>
            {enabled ? content.startupStateEnabled : content.startupStateDisabled}
          </p>
        )}
      </div>

      <div className="mt-2 flex items-center justify-between gap-3 rounded-xl border border-line bg-sidebar px-3.5 py-2.5">
        <div className="flex min-w-0 items-center gap-3">
          <input id="startup-toggle" type="checkbox" checked={enabled} disabled={disabled || busy}
            aria-describedby="startup-hint" onChange={(event) => onToggle(event.target.checked)}
            className="size-4 shrink-0 accent-sun focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-50" />
          <label htmlFor="startup-toggle" className="text-sm font-semibold text-ink">{content.startupToggleLabel}</label>
        </div>
        <button type="button" onClick={() => setShowHint((value) => !value)}
          aria-expanded={showHint} aria-label="查看开机启动技术说明" title="查看技术说明"
          className="inline-flex shrink-0 items-center gap-1 rounded-lg px-2 py-1 text-xs font-semibold text-muted transition hover:bg-sunken hover:text-ink">
          <Icon name="info" size={14} /><span>说明</span>
        </button>
      </div>

      <div id="startup-hint"
        className={showHint ? 'mt-2 space-y-1 rounded-xl border border-line bg-canvas px-3 py-2 text-xs leading-5 text-secondary' : 'sr-only'}>
        <p>{content.startupHint}</p>
        <p className="break-all text-muted">
          <span className="font-semibold">{content.startupPathLabel}：</span>
          {path || content.startupPathMissing}
        </p>
      </div>

      {error && <p role="alert" className="mt-2 break-words rounded-xl bg-[#FDECEE] px-3 py-2 text-xs leading-5 text-error">{content.startupErrorTitle}{error}</p>}
    </section>
  );
}
