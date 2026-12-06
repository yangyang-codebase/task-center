import { useEffect, useRef, useState } from 'react';
import { exportReview, getReview, openReviewExportsFolder } from '../../shared/api';
import { beijingDate, formatDuration } from '../study-timer/clock';
import { useStudyTimer } from '../study-timer/StudyTimer';

type Report = Awaited<ReturnType<typeof getReview>>;
type Period = 'day' | 'week';

function duration(ms: number) {
  return formatDuration(Math.floor(ms / 1000));
}

function LearningChart({ days }: { days: Report['learning']['days'] }) {
  const targetMs = 8 * 60 * 60 * 1000;
  const maxMs = Math.max(targetMs, ...days.map((day) => day.totalMs));
  const width = 700;
  const height = 190;
  const top = 18;
  const bottom = 36;
  const left = 58;
  const plotHeight = height - top - bottom;
  const step = (width - left - 12) / days.length;
  const targetY = top + plotHeight * (1 - targetMs / maxMs);
  return (
    <figure aria-label="本周七天学习分布" className="mt-3 overflow-x-auto">
      <svg viewBox={`0 0 ${width} ${height}`} role="img" aria-label="本周七天学习时长柱状图，虚线为每日8小时目标"
        className="block min-w-[360px] w-full" style={{ maxHeight: 220 }}>
        <line x1={left} y1={top + plotHeight} x2={width - 10} y2={top + plotHeight} stroke="var(--color-line)" />
        <text x={left - 8} y={top + plotHeight + 4} textAnchor="end" fill="var(--color-muted)" fontSize={11}>0 小时</text>
        <line x1={left} y1={targetY} x2={width - 10} y2={targetY} stroke="var(--color-secondary)" strokeDasharray="5 4" />
        <text x={left - 8} y={targetY + 4} textAnchor="end" fill="var(--color-secondary)" fontSize={11}>8 小时</text>
        {days.map((day, index) => {
          const barHeight = plotHeight * day.totalMs / maxMs;
          const centerX = left + index * step + step / 2;
          return (
            <g key={day.date}>
              <title>{day.date}：{duration(day.totalMs)}{day.goalMet ? '，已达成8小时目标' : ''}</title>
              <rect x={centerX - Math.min(30, step * 0.3)} y={top + plotHeight - barHeight}
                width={Math.min(60, step * 0.6)} height={Math.max(0, barHeight)} rx={4}
                fill={day.goalMet ? 'var(--color-sun)' : 'var(--color-sun-soft)'} stroke="var(--color-sun)" />
              <text x={centerX} y={top + plotHeight + 20} textAnchor="middle" fill="var(--color-secondary)" fontSize={11}>{day.date.slice(5)}</text>
            </g>
          );
        })}
      </svg>
      <figcaption className="text-xs text-muted">北京时间周一至周日；悬停查看精确时长。虚线为每日 8 小时目标。</figcaption>
    </figure>
  );
}

function TaskList({ tasks, completed }: { tasks: Report['completedTasks']; completed?: boolean }) {
  if (!tasks.length) return <p className="mt-2 text-sm text-muted">本期没有已记录的{completed ? '完成事件' : '活跃任务推进'}。</p>;
  return (
    <ul className="mt-2 divide-y divide-line">
      {tasks.map((task) => (
        <li key={task.taskId} className="flex items-baseline justify-between gap-3 py-2 text-sm">
          <span className="min-w-0 break-words text-ink">{task.title}</span>
          <span className="shrink-0 font-semibold tabular-nums text-secondary">{task.previousProgress}% → {task.newProgress}%</span>
        </li>
      ))}
    </ul>
  );
}

export function ReviewPage({ visible, disabled }: { visible: boolean; disabled: boolean }) {
  const { date: today, revision: studyRevision } = useStudyTimer();
  const [selectedDate, setSelectedDate] = useState<string | null>(null);
  const date = selectedDate ?? today;
  const [period, setPeriod] = useState<Period>('day');
  const [result, setResult] = useState<{ key: string; report: Report } | null>(null);
  const [loading, setLoading] = useState(false);
  const [revision, setRevision] = useState(0);
  const [error, setError] = useState('');
  const [message, setMessage] = useState('');
  const [action, setAction] = useState<'copy' | 'export' | 'open' | null>(null);
  const operation = useRef<object | null>(null);
  const [exportedPath, setExportedPath] = useState('');
  const key = `${date}:${period}:${revision}:${studyRevision}:${visible}:${disabled}`;
  const currentKey = useRef(key);
  currentKey.current = key;
  const report = result?.key === key ? result.report : null;
  const exporting = action !== null;

  useEffect(() => {
    operation.current = null;
    setAction(null);
    setMessage('');
    setExportedPath('');
    setError('');
    setResult(null);
    if (!visible || disabled) { setLoading(false); return; }
    let current = true;
    setLoading(true);
    void getReview(date, period).then((value) => {
      if (current) setResult({ key, report: value });
    }, (reason: unknown) => {
      if (current) setError(reason && typeof reason === 'object' && 'message' in reason ? String(reason.message) : '无法读取复盘，请检查日期后重试。');
    }).finally(() => { if (current) setLoading(false); });
    return () => { current = false; };
  }, [visible, disabled, date, period, revision, studyRevision, key]);

  function chooseDate(value: string) {
    if (!/^\d{4}-\d{2}-\d{2}$/.test(value) || value > today || value < '0001-01-01') return;
    setSelectedDate(value === today ? null : value);
    setMessage('');
    setExportedPath('');
  }

  function shiftDate(direction: -1 | 1) {
    const offset = (period === 'week' ? 7 : 1) * direction;
    const changed = beijingDate(Date.parse(`${date}T00:00:00+08:00`) + offset * 86_400_000);
    chooseDate(changed > today ? today : changed < '0001-01-01' ? '0001-01-01' : changed);
  }

  async function runAction(next: 'copy' | 'export' | 'open') {
    if (disabled || !visible || !report || operation.current) return;
    const token = {};
    operation.current = token;
    const requestedKey = key;
    const current = () => operation.current === token && currentKey.current === requestedKey;
    setAction(next);
    setError('');
    setMessage('');
    try {
      if (next === 'copy') {
        await navigator.clipboard.writeText(report.markdown);
        if (current()) setMessage('Markdown 已复制，可直接粘贴归档。');
      } else if (next === 'export') {
        const path = await exportReview(report.date, report.period);
        if (current()) {
          setExportedPath(path);
          setMessage('Markdown 已导出到本机。');
        }
      } else {
        await openReviewExportsFolder();
        if (current()) setMessage('已请求打开导出目录。');
      }
    } catch (reason) {
      if (current()) {
        const fallback = next === 'copy' ? '复制未成功，请重试或导出文件保存。' : next === 'export' ? '导出未成功，请稍后重试。' : '暂时无法打开目录，请按下方完整路径手动查看。';
        const detail = reason && typeof reason === 'object' && 'message' in reason ? ` ${String(reason.message)}` : '';
        setError(fallback + detail);
      }
    } finally {
      if (operation.current === token) { operation.current = null; setAction(null); }
    }
  }

  const panel = 'rounded-2xl border border-line bg-surface p-4 sm:p-5';
  return (
    <div data-review-page className="mx-auto grid max-w-[1040px] gap-3">
      <section className={panel} aria-labelledby="review-title">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <h2 id="review-title" className="text-lg font-semibold text-ink">学习与任务复盘</h2>
            <p className="mt-1 text-xs text-secondary">北京时间 · 只读汇总学习执行和任务推进。</p>
          </div>
          <div className="flex flex-wrap gap-2" role="group" aria-label="复盘视图">
            <button type="button" aria-pressed={period === 'day'} disabled={disabled || exporting}
              onClick={() => { setPeriod('day'); setMessage(''); setExportedPath(''); }}
              className={`rounded-lg border px-3 py-1.5 text-sm font-semibold ${period === 'day' ? 'border-sun bg-sun-soft text-on-sun' : 'border-line text-secondary'}`}>每日复盘</button>
            <button type="button" aria-pressed={period === 'week'} disabled={disabled || exporting}
              onClick={() => { setPeriod('week'); setMessage(''); setExportedPath(''); }}
              className={`rounded-lg border px-3 py-1.5 text-sm font-semibold ${period === 'week' ? 'border-sun bg-sun-soft text-on-sun' : 'border-line text-secondary'}`}>每周周报</button>
          </div>
        </div>
        <div className="mt-3 flex flex-wrap items-center gap-2 text-sm">
          <label className="flex items-center gap-2 text-secondary">北京日期
            <input type="date" aria-label="复盘北京日期" value={date} min="0001-01-01" max={today} disabled={disabled || exporting}
              onChange={(event) => chooseDate(event.target.value)} className="rounded-lg border border-line bg-canvas px-2 py-1.5 text-ink" />
          </label>
          <button type="button" disabled={disabled || exporting || date === '0001-01-01'} onClick={() => shiftDate(-1)}
            className="rounded-lg border border-line px-3 py-1.5 font-semibold text-secondary hover:bg-sunken">{period === 'day' ? '前一天' : '上一周'}</button>
          <button type="button" disabled={disabled || exporting || date === today || (period === 'week' && !!report && today <= report.endDate)} onClick={() => shiftDate(1)}
            className="rounded-lg border border-line px-3 py-1.5 font-semibold text-secondary hover:bg-sunken">{period === 'day' ? '后一天' : '下一周'}</button>
          <button type="button" disabled={disabled || exporting} onClick={() => chooseDate(today)}
            className="rounded-lg border border-line px-3 py-1.5 font-semibold text-secondary hover:bg-sunken">回到今天</button>
          <button type="button" disabled={disabled || loading || exporting} onClick={() => setRevision((value) => value + 1)}
            className="rounded-lg border border-line px-3 py-1.5 font-semibold text-secondary hover:bg-sunken">刷新</button>
          <span data-review-range className="ml-auto text-xs text-muted">{report && (report.startDate === report.endDate ? report.startDate : `${report.startDate} 至 ${report.endDate}（周一至周日）`)}</span>
        </div>
      </section>

      {loading && <p role="status" className="px-2 py-3 text-sm text-muted">正在汇总复盘…</p>}
      {error && <p role="alert" className="rounded-xl bg-[#FDECEE] px-3 py-2 text-sm text-error">{error} {!report && <button type="button" className="ml-2 underline" disabled={disabled || loading} onClick={() => setRevision((value) => value + 1)}>重新读取</button>}</p>}
      {report && <>
        <section className={panel} aria-labelledby="review-learning-title">
          <h3 id="review-learning-title" className="text-sm font-semibold text-ink">学习执行</h3>
          <div className="mt-3 grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-5">
            {[
              [period === 'day' ? '当日学习' : '本周学习', duration(report.learning.totalMs)],
              ['日均时长', duration(report.learning.averageMs)],
              ['8h 达标天数', `${report.learning.goalDays} 天`],
              ['有效专注', `${report.learning.sessionCount} 次`],
              ['单次最长', duration(report.learning.longestMs)],
            ].map(([label, value]) => <div key={label} className="rounded-xl bg-canvas px-3 py-2"><p className="text-xs text-muted">{label}</p><p className="mt-1 text-lg font-semibold tabular-nums text-ink">{value}</p></div>)}
          </div>
          {period === 'day' ? <div className="mt-3"><progress max={100} value={Math.min(100, report.learning.totalMs / (8 * 60 * 60 * 1000) * 100)} className="study-progress w-full" aria-label="当日8小时学习目标" /><p className="mt-1 text-xs text-secondary">8 小时目标：{(report.learning.totalMs / (8 * 60 * 60 * 1000) * 100).toFixed(1)}%</p></div> : <LearningChart days={report.learning.days} />}
        </section>
        <div className="grid gap-3 md:grid-cols-2">
          <section className={panel} aria-labelledby="review-completed-title"><h3 id="review-completed-title" className="text-sm font-semibold text-ink">{period === 'day' ? '当日' : '本周'}完成 · {report.completedTasks.length} 项</h3><TaskList tasks={report.completedTasks} completed /></section>
          <section className={panel} aria-labelledby="review-progress-title"><h3 id="review-progress-title" className="text-sm font-semibold text-ink">活跃任务推进 · {report.progressedTasks.length} 项</h3><TaskList tasks={report.progressedTasks} /></section>
        </div>
        {report.isToday && <section className={panel} aria-labelledby="review-warning-title">
          <h3 id="review-warning-title" className="text-sm font-semibold text-ink">跨日回流预警</h3>
          <p className="mt-1 text-xs leading-relaxed text-secondary">若今晚未完成且未补排明日及以后时段，以下任务明日跨日结算时将自动回流至待办。本区域只读试算，不会执行结算。</p>
          {report.returnWarnings.length ? <ul className="mt-2 divide-y divide-line">{report.returnWarnings.map((task) => <li key={task.taskId} className="flex justify-between gap-3 py-2 text-sm"><span>{task.title}</span><span className="text-secondary">{task.progress}%</span></li>)}</ul> : <p className="mt-2 text-sm text-muted">当前没有符合回流条件的任务。</p>}
        </section>}
        <section className={panel} aria-label="复盘导出">
          <div className="flex flex-wrap gap-2">
            <button type="button" className="btn-sun px-3 py-1.5 text-sm" disabled={disabled || exporting} onClick={() => { void runAction('copy'); }}>{action === 'copy' ? '正在复制…' : '复制 Markdown'}</button>
            <button type="button" className="rounded-lg border border-line px-3 py-1.5 text-sm font-semibold text-secondary hover:bg-sunken" disabled={disabled || exporting} onClick={() => { void runAction('export'); }}>{action === 'export' ? '正在导出…' : '导出 .md 文件'}</button>
            {exportedPath && <button type="button" className="rounded-lg border border-line px-3 py-1.5 text-sm font-semibold text-secondary hover:bg-sunken" disabled={disabled || exporting} onClick={() => { void runAction('open'); }}>打开导出目录</button>}
          </div>
          {message && <p role="status" className="mt-2 text-sm text-success">{message}</p>}
          {exportedPath && <p data-review-export-path className="mt-2 break-all text-xs text-secondary">已保存：{exportedPath}</p>}
          <p className="mt-3 text-xs leading-relaxed text-muted">学习时长仅包含正计时。任务推进基于已记录的进度变化；旧版本未记录的变化无法补回。单次最长显示本期内的有效部分。</p>
        </section>
      </>}
    </div>
  );
}
