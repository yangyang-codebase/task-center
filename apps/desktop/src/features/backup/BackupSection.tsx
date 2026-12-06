import { content } from '../../content';
import { Icon } from '../../shared/Icons';
import type {
  BackupBusy, BackupInspection, BackupSummary, BoardMessage, RestoreReport,
} from '../../shared/types';

export type BackupSectionProps = {
  path: string;
  restorePath: string;
  pathNotice: string;
  busy: BackupBusy;
  message: BoardMessage | null;
  summary: BackupSummary | null;
  inspection: BackupInspection | null;
  pending: BackupInspection | null;
  report: RestoreReport | null;
  disabled: boolean;
  onPathChange: (value: string) => void;
  onRestorePathChange: (value: string) => void;
  onBackup: () => void;
  onInspect: () => void;
  onBeginRestore: () => void;
  onConfirmRestore: () => void;
  onCancelRestore: () => void;
};

const inputClass = 'mt-1.5 w-full min-w-0 rounded-xl border border-line bg-canvas px-3.5 py-2.5 text-sm text-ink outline-none transition focus:border-focus focus:bg-surface focus:ring-2 focus:ring-sun-soft disabled:opacity-60';
const primaryButtonClass = 'btn-sun px-4 py-2 text-sm';
const secondaryButtonClass = 'rounded-xl border border-border-strong bg-surface px-3 py-2 text-sm font-semibold text-ink transition hover:border-sun-hover hover:bg-sun-soft focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-50';
const warningButtonClass = 'rounded-xl border border-warning/60 bg-surface px-3 py-2 text-sm font-semibold text-warning transition hover:bg-[#FFF4D1]/50 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-warning disabled:cursor-not-allowed disabled:opacity-50';
const confirmButtonClass = 'rounded-xl bg-warning px-4 py-2 text-sm font-semibold text-white transition hover:opacity-90 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-warning disabled:cursor-not-allowed disabled:opacity-50';

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const kilobytes = bytes / 1024;
  if (kilobytes < 1024) return `${kilobytes.toFixed(1)} KB`;
  return `${(kilobytes / 1024).toFixed(1)} MB`;
}

function Stat({ label, value }: { label: string; value: string | number }) {
  return (
    <div className="min-w-0 rounded-xl border border-line bg-surface px-2.5 py-1.5">
      <dt className="truncate text-xs text-muted">{label}</dt>
      <dd className="text-base font-semibold tabular-nums text-ink">{value}</dd>
    </div>
  );
}

/**
 * 「数据备份」设置区：备份到文件、查看备份信息、从备份恢复（二次确认）。
 */
export function BackupSection({
  path, restorePath, pathNotice, busy, message, summary, inspection, pending, report, disabled,
  onPathChange, onRestorePathChange, onBackup, onInspect, onBeginRestore, onConfirmRestore, onCancelRestore,
}: BackupSectionProps) {
  return (
    <section id="settings-backup" aria-label={content.backupTitle}
      className="scroll-mt-14 rounded-[20px] border border-line bg-surface p-4 shadow-[var(--shadow-s1)] sm:p-5">
      <div className="flex items-start justify-between gap-3">
        <div className="flex min-w-0 items-start gap-3">
          <span className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-sun-soft text-on-sun" aria-hidden="true"><Icon name="backup" size={18} /></span>
          <div className="min-w-0">
            <h2 className="text-lg font-semibold text-ink">{content.backupTitle}</h2>
            <p className="mt-0.5 text-sm text-secondary">{content.backupSubtitle}</p>
          </div>
        </div>
        <details className="shrink-0 text-right text-xs text-muted">
          <summary className="inline-flex cursor-pointer items-center gap-1 rounded-lg px-2 py-1 font-semibold hover:bg-sunken hover:text-ink">
            <Icon name="info" size={14} /><span>说明</span>
          </summary>
          <p className="mt-1.5 max-w-xs rounded-xl border border-line bg-sidebar p-2.5 text-left leading-5 text-secondary shadow-[var(--shadow-s1)]">
            {content.backupBlockHint} {content.restoreSubtitle}
          </p>
        </details>
      </div>

      <div role="status" aria-live="polite" className="mt-2 min-h-5 text-sm leading-6">
        {message && (message.tone === 'error' ? (
          <p role="alert" className="break-words text-error">{message.text}{message.hint && <span className="ml-2 font-normal text-muted">{message.hint}</span>}</p>
        ) : (
          <p className="text-success">{message.text}</p>
        ))}
      </div>

      <div className="mt-2 grid min-w-0 gap-5 min-[900px]:grid-cols-[minmax(0,1fr)_minmax(0,1.2fr)]">
        <div className="min-w-0">
          <h3 className="text-sm font-semibold text-ink">{content.backupBlockTitle}</h3>

          <label htmlFor="backup-path" className="mt-2.5 block text-xs font-semibold text-secondary">{content.backupPathLabel}</label>
          <input id="backup-path" type="text" value={path} disabled={disabled} spellCheck={false} autoComplete="off"
            placeholder={content.backupPathPlaceholder}
            aria-describedby={pathNotice ? 'backup-path-hint backup-path-notice' : 'backup-path-hint'}
            onChange={(event) => onPathChange(event.target.value)} className={inputClass} />
          <p id="backup-path-hint" className="mt-1 text-xs leading-5 text-muted">{content.backupPathHint}</p>
          {pathNotice && <p id="backup-path-notice" role="note" className="mt-1 break-words text-xs leading-5 text-muted">{pathNotice}</p>}

          <button type="button" onClick={onBackup} disabled={disabled} className={`mt-3 ${primaryButtonClass}`}>
            {busy === 'backup' ? content.backupPending : content.backupAction}
          </button>

          {summary && (
            <div aria-label={content.backupSummaryLabel} className="mt-3 min-w-0 rounded-xl border border-line bg-sidebar p-3 text-xs">
              <p className="text-sm font-semibold text-ink">{content.backupSummaryLabel}</p>
              <p className="mt-1 break-all text-secondary"><span className="text-muted">{content.backupSummaryPath}：</span>{summary.path}</p>
              <p className="mt-1 tabular-nums text-muted">{content.backupSummarySize}：{formatBytes(summary.bytes)} · {content.backupSummaryVersion}：{summary.schema_version}</p>
            </div>
          )}
        </div>

        <div className="min-w-0 border-t border-line pt-4 min-[900px]:border-l min-[900px]:border-t-0 min-[900px]:pl-5 min-[900px]:pt-0">
          <h3 className="text-sm font-semibold text-ink">{content.restoreTitle}</h3>

          <label htmlFor="restore-path" className="mt-2.5 block text-xs font-semibold text-secondary">{content.restorePathLabel}</label>
          <input id="restore-path" type="text" value={restorePath} disabled={disabled} spellCheck={false} autoComplete="off"
            placeholder={content.restorePathPlaceholder} aria-describedby="restore-path-hint"
            onChange={(event) => onRestorePathChange(event.target.value)} className={inputClass} />
          <p id="restore-path-hint" className="mt-1 text-xs leading-5 text-muted">{content.restorePathHint}</p>

          <div className="mt-3 flex flex-wrap gap-2">
            <button type="button" onClick={onInspect} disabled={disabled} className={secondaryButtonClass}>
              {busy === 'inspect' ? content.inspectPending : content.inspectAction}
            </button>
            <button type="button" onClick={onBeginRestore} disabled={disabled} className={warningButtonClass}>
              {busy === 'restoreCheck' ? content.restoreChecking : content.restoreFromBackupAction}
            </button>
          </div>

          {inspection && (
            <div aria-label={content.inspectTitle} className="mt-3 min-w-0 rounded-xl border border-line bg-sidebar p-3">
              <p className="text-sm font-semibold text-ink">{content.inspectTitle}</p>
              <p className="mt-1 break-all text-xs text-muted">{inspection.path}</p>
              <dl className="mt-2 grid grid-cols-2 gap-2 sm:grid-cols-4">
                <Stat label={content.inspectVersion} value={inspection.schema_version} />
                <Stat label={content.inspectTasks} value={inspection.tasks} />
                <Stat label={content.inspectArchived} value={inspection.archived} />
                <Stat label={content.inspectNotes} value={inspection.notes} />
              </dl>
              <p className="mt-2 text-xs tabular-nums leading-5 text-muted">
                {content.inspectHistory}：{inspection.history} · {content.inspectSize}：{formatBytes(inspection.bytes)} · {content.inspectIntegrity}：{inspection.quick_check}
              </p>
            </div>
          )}

          {pending && (
            <div role="group" aria-label={content.restoreConfirmTitle} className="mt-3 min-w-0 rounded-xl border border-warning/50 bg-[#FFFDF6] p-3">
              <p className="text-sm font-semibold text-warning">{content.restoreConfirmTitle}</p>
              <p className="mt-1 text-xs leading-5 text-secondary">{content.restoreConfirmWarning}</p>
              <dl className="mt-2 grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 text-xs">
                <dt className="text-muted">{content.restoreConfirmSource}</dt>
                <dd className="break-all text-ink">{pending.path}</dd>
                <dt className="text-muted">{content.inspectVersion}</dt>
                <dd className="tabular-nums">{pending.schema_version}</dd>
                <dt className="text-muted">{content.inspectTasks}</dt>
                <dd className="tabular-nums">{pending.tasks}</dd>
                <dt className="text-muted">{content.inspectArchived}</dt>
                <dd className="tabular-nums">{pending.archived}</dd>
                <dt className="text-muted">{content.inspectNotes}</dt>
                <dd className="tabular-nums">{pending.notes}</dd>
              </dl>
              <div className="mt-3 flex flex-wrap gap-2">
                <button type="button" onClick={onConfirmRestore} disabled={disabled} className={confirmButtonClass}>
                  {busy === 'restore' ? content.restorePending : content.restoreConfirmAction}
                </button>
                <button type="button" onClick={onCancelRestore} disabled={disabled} className={secondaryButtonClass}>
                  {content.restoreCancelAction}
                </button>
              </div>
            </div>
          )}

          {report && (
            <div aria-label={content.restoreReportTitle} className="mt-3 min-w-0 rounded-xl border border-success/40 bg-ok-soft/45 p-3 text-xs">
              <p className="text-sm font-semibold text-success">{content.restoreReportTitle}</p>
              <p className="mt-1 break-all text-secondary"><span className="text-muted">{content.restorePathUsedLabel}：</span>{report.path}</p>
              <dl className="mt-2 grid grid-cols-3 gap-2">
                <Stat label={content.restoreReportTasks} value={report.tasks} />
                <Stat label={content.restoreReportArchived} value={report.archived} />
                <Stat label={content.restoreReportNotes} value={report.notes} />
              </dl>
              <p className="mt-2 break-all text-secondary"><span className="text-muted">{content.restoreSafetyLabel}：</span>{report.safety_copy_path}</p>
            </div>
          )}
        </div>
      </div>
    </section>
  );
}
