import { useEffect, useState } from 'react';
import { getNotificationStatus, testSystemNotification } from '../../shared/api';

type Status = Awaited<ReturnType<typeof getNotificationStatus>>;

function beijingTimestamp(ms: number) {
  return new Date(ms + 8 * 60 * 60 * 1000).toISOString().slice(0, 19).replace('T', ' ');
}

const stateLabels = {
  confirmed: '已确认显示',
  explicit_failure: '发送失败',
  unconfirmed: '未确认',
} as const;

const kindLabels = {
  deadline: '截止提醒',
  study_break: '专注休息提醒',
  self_test: '通知自检',
} as const;

/** Delivery diagnostics are separate from the in-app reminder acknowledgement. */
export function NotificationStatusSection({ disabled = false, visible = true }: {
  disabled?: boolean;
  visible?: boolean;
}) {
  const [status, setStatus] = useState<Status | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [revision, setRevision] = useState(0);

  useEffect(() => {
    if (disabled || !visible) return;
    let current = true;
    let reading = false;
    const read = async () => {
      if (reading) return;
      reading = true;
      try {
        const value = await getNotificationStatus();
        if (current) { setStatus(value); setError(''); }
      } catch {
        if (current) setError('暂时无法读取通知状态，请刷新重试。');
      } finally { reading = false; }
    };
    void read();
    // NIN_BALLOONSHOW is asynchronous; refresh after Windows responds.
    const interval = window.setInterval(() => { void read(); }, 3000);
    return () => { current = false; window.clearInterval(interval); };
  }, [disabled, visible, revision]);

  async function sendTest() {
    if (disabled || busy) return;
    setBusy(true);
    setError('');
    try {
      setStatus(await testSystemNotification());
      setRevision((previous) => previous + 1);
    } catch {
      setError('自检请求未能完成，请刷新查看最近状态后重试。');
    } finally { setBusy(false); }
  }

  const label = status?.state ? stateLabels[status.state] : '尚未发送';
  const color = status?.state === 'confirmed'
    ? 'bg-ok-soft text-success'
    : status?.state === 'explicit_failure'
      ? 'bg-[#FDECEE] text-error'
      : 'bg-sunken text-secondary';

  return (
    <section id="settings-notification-status" aria-labelledby="notification-status-title"
      className="mt-5 scroll-mt-14 rounded-[20px] border border-line bg-surface p-4 shadow-[var(--shadow-s1)] sm:p-5">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h2 id="notification-status-title" className="text-lg font-semibold text-ink">系统通知状态</h2>
          <p className="mt-0.5 text-sm text-secondary">显示本次程序运行中最近一次发送尝试；应用内提醒始终独立展示。</p>
        </div>
        <span data-notification-state={status?.state ?? 'none'} role="status"
          className={`shrink-0 rounded-full px-2.5 py-1 text-xs font-semibold ${color}`}>{label}</span>
      </div>

      <div className="mt-3 rounded-xl border border-line bg-canvas px-3.5 py-3 text-sm leading-6 text-secondary">
        {status?.kind && <p><span className="font-semibold text-ink">最近尝试：</span>{kindLabels[status.kind]}</p>}
        {status?.attemptedAtMs !== null && status?.attemptedAtMs !== undefined && (
          <p><span className="font-semibold text-ink">发送时间：</span>{beijingTimestamp(status.attemptedAtMs)}（北京时间）</p>
        )}
        {status?.updatedAtMs !== null && status?.updatedAtMs !== undefined && status.updatedAtMs !== status.attemptedAtMs && (
          <p><span className="font-semibold text-ink">结果时间：</span>{beijingTimestamp(status.updatedAtMs)}（北京时间）</p>
        )}
        <p data-notification-reason className="break-words">{status?.reason ?? '还没有系统通知发送记录。可发送一条自检通知。'}</p>
        {status?.state === 'unconfirmed' && <p className="mt-1 text-xs text-muted">“未确认”表示系统尚未返回显示结果，不能据此断定通知已显示或已失败。</p>}
        {status?.state === 'explicit_failure' && <p className="mt-1 text-xs text-muted">请检查 Windows 的通知权限、免打扰状态和任务栏设置，然后重新发送自检通知。</p>}
      </div>

      <div className="mt-3 flex flex-wrap gap-2">
        <button type="button" className="btn-sun px-3 py-1.5 text-xs" disabled={disabled || busy} onClick={() => { void sendTest(); }}>
          {busy ? '正在发送…' : '发送自检通知'}
        </button>
        <button type="button" disabled={disabled || busy} onClick={() => setRevision((previous) => previous + 1)}
          className="rounded-lg border border-line px-3 py-1.5 text-xs font-semibold text-secondary hover:bg-sunken disabled:opacity-50">刷新状态</button>
      </div>
      {error && <p role="alert" className="mt-2 text-xs text-error">{error}</p>}
    </section>
  );
}
