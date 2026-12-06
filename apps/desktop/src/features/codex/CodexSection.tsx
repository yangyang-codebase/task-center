import { useEffect, useRef, useState } from 'react';
import { content } from '../../content';
import { codexProgressEvents, codexStatus, errorDetails, resetCodexConnection, setCodexGrant } from '../../shared/api';
import { Icon } from '../../shared/Icons';
import type { CodexProgressEvent, CodexStatus, Task } from '../../shared/types';

type Props = { tasks: Task[]; disabled: boolean };

export function CodexSection({ tasks, disabled }: Props) {
  const [status, setStatus] = useState<CodexStatus | null>(null);
  const [events, setEvents] = useState<CodexProgressEvent[]>([]);
  const [taskId, setTaskId] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [resetConfirming, setResetConfirming] = useState(false);
  const [copied, setCopied] = useState(false);
  const [copyHint, setCopyHint] = useState('');
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const codeRef = useRef<HTMLElement>(null);

  useEffect(() => () => {
    if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
  }, []);

  useEffect(() => {
    if (disabled) return;
    let active = true;
    let sequence = 0;
    const refresh = async () => {
      const current = ++sequence;
      try {
        const [nextStatus, nextEvents] = await Promise.all([codexStatus(), codexProgressEvents()]);
        if (!active || current !== sequence) return;
        setStatus(nextStatus);
        setEvents(nextEvents);
        setError('');
      } catch (reason) {
        if (active && current === sequence) setError(errorDetails(reason).message);
      }
    };
    void refresh();
    const poll = window.setInterval(() => { void refresh(); }, 60_000);
    window.addEventListener('task-center:codex-progress', refresh);
    window.addEventListener('task-center:codex-grants', refresh);
    return () => {
      active = false;
      window.clearInterval(poll);
      window.removeEventListener('task-center:codex-progress', refresh);
      window.removeEventListener('task-center:codex-grants', refresh);
    };
  }, [disabled]);

  useEffect(() => {
    setTaskId((previous) => tasks.some((task) => task.id === previous) ? previous : (tasks[0]?.id ?? ''));
  }, [tasks]);

  const granted = status?.grants.includes(taskId) ?? false;
  const titles = new Map(tasks.map((task) => [task.id, task.title]));
  const quote = (value: string) => `'${value.replaceAll("'", "''")}'`;
  const command = status
    ? `codex mcp add task-center -- ${quote(status.bridge_path)} --data-dir ${quote(status.data_directory)}`
    : '';

  async function copyCommand() {
    if (!command) return;
    let ok = false;
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(command);
        ok = true;
      }
    } catch {
      ok = false;
    }
    if (!ok) {
      const el = document.createElement('textarea');
      el.value = command;
      el.style.position = 'fixed';
      el.style.opacity = '0';
      document.body.appendChild(el);
      el.select();
      try { ok = document.execCommand('copy'); } catch { ok = false; }
      document.body.removeChild(el);
      if (!ok && codeRef.current) {
        const range = document.createRange();
        range.selectNodeContents(codeRef.current);
        const sel = window.getSelection();
        sel?.removeAllRanges();
        sel?.addRange(range);
      }
    }
    setCopied(ok);
    setCopyHint(ok ? '命令已复制' : '已选中命令，请按 Ctrl+C 复制');
    if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
    copyTimerRef.current = setTimeout(() => { setCopied(false); setCopyHint(''); }, 2000);
  }

  async function toggleGrant() {
    if (!taskId || busy || disabled) return;
    setBusy(true);
    setError('');
    try {
      await setCodexGrant(taskId, !granted);
      window.dispatchEvent(new Event('task-center:codex-grants'));
    } catch (reason) {
      setError(errorDetails(reason).message);
    } finally {
      setBusy(false);
    }
  }

  async function resetConnection() {
    if (busy || disabled) return;
    setBusy(true);
    setError('');
    try {
      await resetCodexConnection();
      setResetConfirming(false);
      window.dispatchEvent(new Event('task-center:codex-grants'));
    } catch (reason) {
      setError(errorDetails(reason).message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <section id="settings-codex" aria-label={content.codexTitle}
      className="mt-5 scroll-mt-14 rounded-[20px] border border-line bg-surface p-4 shadow-[var(--shadow-s1)] sm:p-5">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 className="text-lg font-semibold text-ink">{content.codexTitle}</h2>
          <p className="mt-0.5 text-sm text-secondary">{content.codexSubtitle}</p>
        </div>
        <span role="status" className={`shrink-0 rounded-full px-2.5 py-1 text-xs font-semibold ${
          status?.running ? 'bg-ok-soft text-success' : 'bg-sunken text-muted'
        }`}>
          {busy ? content.codexBusy : status?.running ? '连接已运行' : '连接未启动'}
        </span>
      </div>

      <p className="mt-1.5 text-xs text-muted">
        {status?.running ? content.codexRunning : content.codexStopped}
      </p>

      {(error || status?.error) && (
        <div className="mt-2.5 rounded-xl bg-[#FDECEE] px-3 py-2 text-sm">
          <p role="alert" className="text-error">{content.codexFailed}{error || status?.error}</p>
          {!resetConfirming ? (
            <button type="button" disabled={disabled || busy} onClick={() => setResetConfirming(true)}
              className="mt-2 rounded-xl border border-line bg-surface px-3 py-1.5 text-xs font-semibold text-ink disabled:opacity-50">
              {content.codexReset}
            </button>
          ) : (
            <div role="group" aria-label={content.codexResetTitle} className="mt-2">
              <p className="font-semibold text-ink">{content.codexResetTitle}</p>
              <p className="mt-1 text-xs text-secondary">{content.codexResetWarning}</p>
              <div className="mt-2 flex flex-wrap gap-2">
                <button type="button" disabled={disabled || busy} onClick={() => { void resetConnection(); }}
                  className="rounded-xl border border-error/40 bg-surface px-3 py-1.5 text-xs font-semibold text-error disabled:opacity-50">{content.codexResetConfirm}</button>
                <button type="button" disabled={disabled || busy} onClick={() => setResetConfirming(false)}
                  className="rounded-xl border border-line bg-surface px-3 py-1.5 text-xs font-semibold text-secondary disabled:opacity-50">{content.codexResetCancel}</button>
              </div>
            </div>
          )}
        </div>
      )}

      {tasks.length === 0 ? <p className="mt-3 text-sm text-muted">{content.codexEmpty}</p> : (
        <div className="mt-3 flex flex-wrap items-end gap-2">
          <label htmlFor="codex-task" className="min-w-48 flex-1 text-xs font-semibold text-secondary">
            {content.codexTaskLabel}
            <select id="codex-task" value={taskId} disabled={disabled || busy}
              onChange={(event) => setTaskId(event.target.value)}
              className="mt-1 block w-full rounded-xl border border-line bg-canvas px-3 py-2 text-sm font-normal text-ink outline-none focus:border-focus focus:bg-surface focus:ring-2 focus:ring-sun-soft">
              {tasks.map((task) => (
                <option key={task.id} value={task.id}>
                  {task.title}{task.archived_at ? '（归档）' : ''} · {task.id.slice(-4)}
                </option>
              ))}
            </select>
          </label>
          <button type="button" disabled={disabled || busy || !status || !taskId}
            onClick={() => { void toggleGrant(); }}
            className={granted
              ? 'rounded-xl border border-border-strong bg-surface px-3.5 py-2 text-sm font-semibold text-ink transition hover:border-error/45 hover:bg-[#FDECEE] hover:text-error disabled:opacity-50'
              : 'btn-sun px-3.5 py-2 text-sm'}>
            {granted ? content.codexRevoke : content.codexGrant}
          </button>
          <p className="w-full text-xs text-muted">{granted ? content.codexGranted : content.codexNotGranted}</p>
        </div>
      )}

      {status && !status.bridge_available && <p className="mt-3 text-sm text-warning">{content.codexBridgeMissing}</p>}
      {status?.bridge_available && (
        <details className="mt-3 text-sm">
          <summary className="cursor-pointer font-semibold text-ink">{content.codexSetup}</summary>
          <div className="mt-2 flex flex-wrap items-start gap-2 rounded-xl border border-line bg-canvas p-3">
            <code ref={codeRef} className="min-w-0 flex-1 select-all break-all text-xs leading-5 text-ink">{command}</code>
            <button type="button" onClick={() => { void copyCommand(); }}
              className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-border-strong bg-surface px-2.5 py-1 text-xs font-semibold text-ink transition hover:border-sun-hover hover:bg-sun-soft">
              <Icon name={copied ? 'check' : 'copy'} size={13} />
              <span>{copied ? '已复制' : '一键复制命令'}</span>
            </button>
          </div>
          <p role="status" aria-live="polite" className="mt-1 text-xs text-secondary">{copyHint}</p>
        </details>
      )}

      <details className="mt-2.5 text-sm">
        <summary className="cursor-pointer font-semibold text-ink">{content.codexHistory}</summary>
        {events.length === 0 ? <p className="mt-2 text-xs text-muted">{content.codexHistoryEmpty}</p> : (
          <ul className="mt-2 space-y-1 text-xs tabular-nums text-secondary">
            {events.map((event, index) => (
              <li key={`${event.task_id}-${event.changed_at}-${index}`}>
                {titles.get(event.task_id) ?? event.task_id.slice(-4)} · {new Date(event.changed_at).toLocaleString()} · {event.previous_progress}% → {event.new_progress}%
              </li>
            ))}
          </ul>
        )}
      </details>

      <p className="mt-2.5 text-xs leading-5 text-muted">{content.codexRestoreHint}</p>
    </section>
  );
}
