import { useEffect, useRef, useState, type FormEvent } from 'react';
import { deleteStudySession, editStudySession, manualStudySession, studyDay, studyTrend, type StudyDay, type StudyTrend } from '../../shared/api';
import { DAILY_GOAL_MS, DEFAULT_MINUTES, MAX_MINUTES, beijingDateTimeInput, beijingMoment, beijingTime, formatDuration, parseBeijingDateTime } from './clock';
import { useStudyTimer } from './StudyTimer';
import './study-timer.css';

const presets = [25, 45, 60, 90];
type StudyRecord = StudyDay['sessions'][number];

export function StudyTimerPage({ visible, disabled }: { visible: boolean; disabled: boolean }) {
  const timer = useStudyTimer();
  const [minutesText, setMinutes] = useState(String(DEFAULT_MINUTES));
  const [day, setDay] = useState<{ todayDate: string; date: string; today: StudyDay; detail: StudyDay } | null>(null);
  const [selectedDate, setSelectedDate] = useState<string | null>(null);
  const [period, setPeriod] = useState<7 | 30>(7);
  const [trendResult, setTrendResult] = useState<{ date: string; period: 7 | 30; value: StudyTrend } | null>(null);
  const [trendLoading, setTrendLoading] = useState(false);
  const [trendError, setTrendError] = useState('');
  const [editor, setEditor] = useState<{ record: StudyRecord | null; date: string } | null>(null);
  const [loading, setLoading] = useState(false);
  const [readError, setReadError] = useState(false);
  const [deleteError, setDeleteError] = useState(false);
  const [deleting, setDeleting] = useState<string | null>(null);
  const detailDate = selectedDate ?? timer.date;

  useEffect(() => {
    if (!visible || disabled) return;
    let current = true;
    setLoading(true);
    setReadError(false);
    const todayRequest = studyDay(timer.date);
    void Promise.all([todayRequest, detailDate === timer.date ? todayRequest : studyDay(detailDate)]).then(([today, detail]) => {
      if (current) setDay({ todayDate: timer.date, date: detailDate, today, detail });
    }, () => {
      if (current) setReadError(true);
    }).finally(() => { if (current) setLoading(false); });
    return () => { current = false; };
  }, [visible, disabled, detailDate, timer.date, timer.revision]);

  useEffect(() => {
    if (!visible || disabled) return;
    let current = true;
    setTrendLoading(true);
    setTrendError('');
    void studyTrend(timer.date, period).then((value) => {
      if (current) setTrendResult({ date: timer.date, period, value });
    }, (reason: unknown) => {
      if (current) setTrendError(reason && typeof reason === 'object' && 'message' in reason ? String(reason.message) : '无法读取学习趋势。');
    }).finally(() => { if (current) setTrendLoading(false); });
    return () => { current = false; };
  }, [visible, disabled, period, timer.date, timer.revision]);

  const today = day?.todayDate === timer.date ? day.today : null;
  const details = day?.date === detailDate ? day.detail : null;
  const trend = trendResult?.date === timer.date && trendResult.period === period ? trendResult.value : null;
  const validMinutes = /^\d+$/.test(minutesText) && Number(minutesText) >= 1 && Number(minutesText) <= MAX_MINUTES;
  const minutes = validMinutes ? Number(minutesText) : 0;
  const stopwatchActive = timer.stopwatch !== null;
  const countdownActive = timer.countdown !== null;
  const goalRatio = (today?.totalMs ?? 0) / DAILY_GOAL_MS;
  const progress = Math.floor(goalRatio * 1_000) / 10;
  const countdownDisplay = timer.countdownSeconds ?? minutes * 60;

  function changeMinutes(value: string) {
    setMinutes(value);
    timer.resetCountdown();
  }

  async function remove(id: string) {
    if (deleting || disabled) return;
    setDeleting(id);
    setDeleteError(false);
    try {
      await deleteStudySession(id);
      timer.refreshRecords();
    } catch {
      setDeleteError(true);
    } finally {
      setDeleting(null);
    }
  }

  return (
    <div className="study-page">
      <section className="study-panel study-today" aria-labelledby="study-today-title">
        <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
          <h2 id="study-today-title" className="text-sm font-semibold">今日学习时长</h2>
          <p className="text-xs text-muted">北京时间 · {timer.date}</p>
        </div>
        <div className="mt-1 flex flex-wrap items-baseline justify-between gap-x-3">
          <strong data-study-total className="text-2xl font-semibold tabular-nums">
            {today ? formatDuration(Math.floor(today.totalMs / 1000)) : '—'}
          </strong>
          <span className="text-xs font-semibold text-secondary">
            {today && goalRatio >= 1 ? '已达成今日 8h 目标' : '今日目标 8 小时'}{today && ` · ${progress}%`}
          </span>
        </div>
        <progress className="study-progress mt-2" max={100} value={Math.min(100, progress)} aria-label="今日 8 小时目标进度" />
      </section>

      {timer.recovery && (
        <section className="study-panel study-recovery" data-study-recovery aria-labelledby="study-recovery-title">
          <h2 id="study-recovery-title" className="text-sm font-semibold">发现尚未结束的正计时</h2>
          <p className="mt-1 text-xs leading-5 text-secondary">断点已保存在本机。请选择继续、按上次活跃时间结算，或放弃；倒计时闹钟可独立使用。</p>
          <dl className="study-recovery-details">
            <div><dt>开始时间（北京）</dt><dd>{beijingMoment(timer.recovery.startedAtMs)}</dd></div>
            <div><dt>上次活跃（北京）</dt><dd>{beijingMoment(timer.recovery.lastHeartbeatMs)}</dd></div>
            <div><dt>截至上次活跃已计时</dt><dd>{formatDuration((timer.recovery.lastHeartbeatMs - timer.recovery.startedAtMs) / 1_000)}</dd></div>
          </dl>
          <div className="mt-3 flex flex-wrap gap-2">
            <button type="button" className="btn-sun px-3 py-1.5 text-xs" disabled={disabled || timer.stopwatchBusy}
              onClick={() => { void timer.resolveRecovery('continue'); }}>继续计时</button>
            <button type="button" className="study-option" disabled={disabled || timer.stopwatchBusy}
              onClick={() => { void timer.resolveRecovery('settle'); }}>按上次活跃时间结算</button>
            <button type="button" className="study-option" disabled={disabled || timer.stopwatchBusy}
              onClick={() => { void timer.resolveRecovery('discard'); }}>放弃本次</button>
          </div>
        </section>
      )}
      {timer.timerError && <div role="alert" className="study-panel text-sm text-error">
        {timer.timerError} <button type="button" className="underline" disabled={disabled || timer.stopwatchBusy || timer.recoveryLoading}
          onClick={() => { void timer.retryRecovery(); }}>重新读取断点</button>
      </div>}

      <div className="study-timers">
        <section className="study-panel study-controls" data-study-stopwatch aria-labelledby="study-stopwatch-title">
          <div className="study-control-heading">
            <h2 id="study-stopwatch-title" className="text-base font-semibold">正计时 · 学习记账</h2>
            <p className="mt-1 text-xs text-secondary">终止后计入今日学习时长；可与倒计时同时运行。</p>
          </div>
          <div className="study-dial">
            <output data-study-stopwatch-clock className="study-clock" aria-live="off" aria-label="正计时已用时间">
              {formatDuration(timer.stopwatchSeconds)}
            </output>
            <button type="button" className="study-main-button" data-running={stopwatchActive}
              aria-label={stopwatchActive ? '终止正计时' : '开始正计时'}
              disabled={disabled || timer.saving || timer.saveError || timer.stopwatchBusy || timer.recoveryLoading || !!timer.recovery || (!stopwatchActive && !!timer.timerError)}
              onClick={() => { if (stopwatchActive) timer.stopStopwatch(); else void timer.startStopwatch(); }}>
              <span className="study-button-face" aria-hidden="true">
                <svg viewBox="0 0 24 24" width="30" height="30" fill="currentColor">
                  {stopwatchActive ? <rect x="5" y="5" width="14" height="14" rx="2" /> : <path d="M8 4.8v14.4L20 12 8 4.8Z" />}
                </svg>
                {stopwatchActive ? '终止计时' : '开始计时'}
              </span>
            </button>
            {stopwatchActive && <button type="button" className="study-option" disabled={disabled || timer.stopwatchBusy}
              onClick={() => { void timer.abandonStopwatch(); }}>放弃本次</button>}
          </div>
          <div className="study-stopwatch-actions" aria-live="polite">
            {timer.saving && <p role="status" className="text-xs text-muted">正在保存本次记录…</p>}
            {timer.recoveryLoading && <p role="status" className="text-xs text-muted">正在读取正计时断点…</p>}
            {timer.stopwatchBusy && <p role="status" className="text-xs text-muted">正在保存正计时状态…</p>}
            {timer.saveError && <p role="alert" className="text-xs text-red-700">本次记录暂未保存。 <button type="button" className="underline" disabled={disabled} onClick={() => { void timer.retrySave(); }}>重试保存</button></p>}
            {timer.heartbeatError && <p role="alert" className="text-xs text-error">{timer.heartbeatError} <button type="button" className="underline" disabled={disabled}
              onClick={timer.retryHeartbeat}>重试保存断点</button></p>}
            {stopwatchActive && !timer.heartbeatError && <p className="text-xs text-muted">正计时断点每 30 秒保存一次。</p>}
          </div>
        </section>

        <section className="study-panel study-controls" data-study-countdown aria-labelledby="study-countdown-title">
          <div className="study-control-heading">
            <h2 id="study-countdown-title" className="text-base font-semibold">倒计时闹钟</h2>
            <p className="mt-1 text-xs text-secondary">仅作休息提醒，不计入学习时长、不写入记录。</p>
          </div>
          <output data-study-countdown-clock className="study-clock" aria-live="off" aria-label="倒计时剩余时间">
            {formatDuration(countdownDisplay)}
          </output>
          <div className="study-duration-options" role="group" aria-label="倒计时时长">
            {presets.map((preset) => (
              <button key={preset} type="button" className="study-option" aria-pressed={validMinutes && minutes === preset}
                disabled={disabled || countdownActive} onClick={() => changeMinutes(String(preset))}>
                {preset} 分钟{preset === DEFAULT_MINUTES ? '（推荐）' : ''}
              </button>
            ))}
            <label className="study-minute-input">
              <input type="number" min={1} max={MAX_MINUTES} step={1} inputMode="numeric"
                aria-label="倒计时分钟数" aria-invalid={!validMinutes}
                aria-describedby={validMinutes ? undefined : 'study-minutes-error'} disabled={disabled || countdownActive}
                value={minutesText} onChange={(event) => changeMinutes(event.target.value)} />
              分钟
            </label>
          </div>
          {!validMinutes && <p id="study-minutes-error" className="text-xs text-red-700">请输入 1–480 的整数分钟。</p>}
          <div className="study-duration-options">
            <button type="button" className="btn-sun px-3 py-1.5 text-xs" disabled={disabled || (!countdownActive && !validMinutes)}
              onClick={countdownActive ? timer.stopCountdown : () => timer.startCountdown(minutes * 60)}>
              {countdownActive ? '停止倒计时' : '开始倒计时'}
            </button>
            <button type="button" className="study-option"
              disabled={disabled || (!countdownActive && timer.countdownSeconds === null)} onClick={timer.resetCountdown}>
              重置倒计时
            </button>
          </div>
          <div className="flex flex-wrap items-center justify-center gap-x-3 gap-y-2 text-xs text-secondary">
            <label className="flex cursor-pointer items-center gap-1.5">
              <input className="accent-sun" type="checkbox" checked={timer.muted} disabled={disabled} onChange={timer.toggleMute} />
              静音
            </label>
            <button type="button" className="study-option" disabled={disabled || timer.muted} onClick={timer.previewSound}>试听提示音</button>
          </div>
        </section>
      </div>

      <section className="study-panel" data-study-trend aria-labelledby="study-trend-title">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h2 id="study-trend-title" className="text-sm font-semibold">学习趋势</h2>
            <p className="mt-1 text-xs text-muted">仅统计正计时；点击柱形查看当天明细。日期均为北京时间。</p>
          </div>
          <div className="flex gap-1.5" role="group" aria-label="学习趋势周期">
            {([7, 30] as const).map((count) => <button key={count} type="button" className="study-option"
              aria-pressed={period === count} disabled={disabled} onClick={() => setPeriod(count)}>近 {count} 天</button>)}
          </div>
        </div>
        {trendError && <p role="alert" className="mt-2 text-xs text-error">{trendError} <button type="button" className="underline" onClick={timer.refreshRecords}>重新读取</button></p>}
        {trendLoading && <p role="status" className="mt-2 text-xs text-muted">正在更新学习趋势…</p>}
        {trend && <>
          <dl className="study-metrics">
            <div><dt>周期累计</dt><dd>{formatDuration(trend.totalMs / 1_000)}</dd></div>
            <div><dt>日均学习</dt><dd>{formatDuration(trend.averageMs / 1_000)}</dd></div>
            <div><dt>8 小时达标</dt><dd>{trend.goalDays} <span>天</span></dd></div>
            <div><dt>当前连续达标</dt><dd>{trend.currentStreak} <span>天</span></dd></div>
          </dl>
          <StudyTrendChart trend={trend} selectedDate={detailDate} onSelect={(date) => setSelectedDate(date === timer.date ? null : date)} />
        </>}
      </section>

      <section className="study-panel" aria-labelledby="study-records-title">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h2 id="study-records-title" className="text-sm font-semibold">{detailDate === timer.date ? '今日' : detailDate}明细（仅正计时）</h2>
            <p className="mt-1 text-xs text-muted">北京时间 · {detailDate}{details && ` · 当日累计 ${formatDuration(details.totalMs / 1_000)}`}</p>
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            <label className="sr-only" htmlFor="study-detail-date">学习明细日期（北京）</label>
            <input id="study-detail-date" type="date" className="study-date-input" value={detailDate} max={timer.date} disabled={disabled}
              onChange={(event) => { if (event.target.value) setSelectedDate(event.target.value === timer.date ? null : event.target.value); }} />
            {detailDate !== timer.date && <button type="button" className="study-option" onClick={() => setSelectedDate(null)}>回到今天</button>}
            <button type="button" className="btn-sun px-3 py-1.5 text-xs" disabled={disabled} onClick={() => setEditor({ record: null, date: detailDate })}>补录学习记录</button>
          </div>
        </div>
        {readError && <p role="alert" className="mt-2 text-sm text-red-700">无法读取今日记录。 <button type="button" className="underline" onClick={timer.refreshRecords}>重新读取</button></p>}
        {deleteError && <p role="alert" className="mt-2 text-sm text-red-700">删除未成功，请重试。</p>}
        {!details && loading && <p role="status" className="mt-2 text-sm text-muted">正在读取学习记录…</p>}
        {details && !details.sessions.length && <p className="mt-2 text-sm text-muted">这一天还没有正计时学习记录。</p>}
        {details && details.sessions.length > 0 && (
          <ul className="mt-2 divide-y divide-line" aria-label="所选日期正计时记录">
            {details.sessions.map((entry) => (
              <li key={entry.id} className="flex flex-wrap items-center gap-x-3 gap-y-2 py-2 text-sm">
                <span className="tabular-nums text-secondary">
                  {beijingTime(entry.startedAtMs, detailDate)} 至 {beijingTime(entry.endedAtMs, detailDate)}
                </span>
                <span className="study-source-label">{entry.source === 'manual' ? '手动补录' : entry.source === 'edited' ? '已修正' : '正计时'}</span>
                <span className="ml-auto flex flex-wrap items-center gap-x-2 text-xs font-semibold tabular-nums">
                  <span>本次 {formatDuration(entry.durationSeconds)}</span>
                  {entry.dayMs < entry.durationSeconds * 1_000 && (
                    <span className="font-medium text-secondary">当日计入 {formatDuration(Math.floor(entry.dayMs / 1_000))}</span>
                  )}
                </span>
                <button type="button" className="study-option text-xs" disabled={disabled || deleting !== null}
                  onClick={() => setEditor({ record: entry, date: detailDate })}>编辑</button>
                <button type="button" className="study-option text-xs" disabled={disabled || deleting !== null}
                  onClick={() => { void remove(entry.id); }}>删除记录</button>
                {entry.note && <p className="w-full whitespace-pre-wrap break-words text-xs text-secondary">{entry.note}</p>}
              </li>
            ))}
          </ul>
        )}
      </section>
      {editor && <StudyRecordEditor record={editor.record} date={editor.date} onClose={() => setEditor(null)}
        onSaved={() => { setEditor(null); timer.refreshRecords(); }} />}
    </div>
  );
}

export function StudyTrendChart({ trend, selectedDate, onSelect }: {
  trend: StudyTrend;
  selectedDate: string;
  onSelect: (date: string) => void;
}) {
  const width = 760;
  const height = 222;
  const left = 42;
  const right = 18;
  const top = 18;
  const baseline = 180;
  const ceilingHours = Math.max(10, Math.ceil(Math.max(...trend.days.map((day) => day.totalMs), DAILY_GOAL_MS) / 3_600_000));
  const maximum = ceilingHours * 3_600_000;
  const plotHeight = baseline - top;
  const step = (width - left - right) / Math.max(1, trend.days.length);
  const barWidth = Math.max(6, Math.min(42, step * 0.62));
  const goalY = baseline - (DAILY_GOAL_MS / maximum) * plotHeight;
  const ticks = [0, 4, 8, ceilingHours].filter((value, index, values) => values.indexOf(value) === index);

  return (
    <div className="study-chart-wrap">
      <svg viewBox={`0 0 ${width} ${height}`} className="study-trend-chart" role="group" aria-label="每日学习时长柱状图，虚线为 8 小时目标">
        {ticks.map((hours) => <g key={hours}>
          <line x1={left} x2={width - right} y1={baseline - hours * 3_600_000 / maximum * plotHeight}
            y2={baseline - hours * 3_600_000 / maximum * plotHeight} className="study-chart-grid" />
          <text x={left - 8} y={baseline - hours * 3_600_000 / maximum * plotHeight + 4} textAnchor="end" className="study-chart-tick">{hours}h</text>
        </g>)}
        <line x1={left} x2={width - right} y1={goalY} y2={goalY} className="study-chart-goal" />
        <text x={width - right} y={goalY - 6} textAnchor="end" className="study-chart-goal-label">8 小时目标</text>
        {trend.days.map((day, index) => {
          const barHeight = Math.max(day.totalMs > 0 ? 2 : 0, day.totalMs / maximum * plotHeight);
          const center = left + step * (index + 0.5);
          const selected = day.date === selectedDate;
          const label = `${day.date}，${formatDuration(day.totalMs / 1_000)}${day.goalMet ? '，已达标' : ''}`;
          const showDate = trend.days.length <= 7 || index % 5 === 0 || index === trend.days.length - 1 || selected;
          return <g key={day.date} role="button" tabIndex={0} aria-label={label} aria-pressed={selected}
            className={`study-chart-day ${selected ? 'is-selected' : ''}`} onClick={() => onSelect(day.date)}
            onKeyDown={(event) => { if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); onSelect(day.date); } }}>
            <title>{label}</title>
            <rect x={center - step / 2 + 1} y={top} width={Math.max(1, step - 2)} height={baseline - top + 25} rx={5} className="study-chart-hit" />
            <rect x={center - barWidth / 2} y={baseline - barHeight} width={barWidth} height={barHeight} rx={3}
              className={day.goalMet ? 'study-chart-bar is-goal' : 'study-chart-bar'} />
            {day.totalMs === 0 && <line x1={center - barWidth / 2} x2={center + barWidth / 2} y1={baseline} y2={baseline} className="study-chart-empty" />}
            {showDate && <text x={center} y={baseline + 20} textAnchor="middle" className="study-chart-tick">{day.date.slice(5).replace('-', '/')}</text>}
          </g>;
        })}
      </svg>
      <p className="text-xs text-muted">实线柱形显示当日时长，达标日期高亮。键盘可用 Tab 和回车选择日期。</p>
    </div>
  );
}

function StudyRecordEditor({ record, date, onClose, onSaved }: {
  record: StudyRecord | null;
  date: string;
  onClose: () => void;
  onSaved: () => void;
}) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const today = beijingMoment(Date.now()).slice(0, 10);
  const initialEnd = record ? beijingDateTimeInput(record.endedAtMs) : date === today ? beijingDateTimeInput(Date.now()) : `${date}T10:00:00`;
  const initialStart = record ? beijingDateTimeInput(record.startedAtMs) : date === today ? beijingDateTimeInput(Date.now() - 3_600_000) : `${date}T09:00:00`;
  const [start, setStart] = useState(initialStart);
  const [end, setEnd] = useState(initialEnd);
  const [note, setNote] = useState(record?.note ?? '');
  const [id] = useState(() => record?.id ?? crypto.randomUUID());
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');
  const startMs = record && start === initialStart ? record.startedAtMs : parseBeijingDateTime(start);
  const endMs = record && end === initialEnd ? record.endedAtMs : parseBeijingDateTime(end);
  const duration = startMs !== null && endMs !== null && endMs > startMs ? endMs - startMs : null;

  useEffect(() => {
    const dialog = dialogRef.current;
    dialog?.showModal();
    return () => { dialog?.close(); };
  }, []);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (saving) return;
    if (startMs === null || endMs === null || endMs - startMs < 1_000) {
      setError('请填写有效的北京时间，结束时间须比开始时间至少晚 1 秒。');
      return;
    }
    if (endMs > Date.now()) { setError('学习记录的结束时间不能晚于现在。'); return; }
    setError('');
    setSaving(true);
    const input = { id, startedAtMs: startMs, endedAtMs: endMs, note: note.trim() || null };
    try {
      if (record) await editStudySession(input);
      else await manualStudySession(input);
      onSaved();
    } catch (reason) {
      setError(reason && typeof reason === 'object' && 'message' in reason ? String(reason.message) : '记录未保存，请检查是否与已有记录重叠。');
    } finally { setSaving(false); }
  }

  return (
    <dialog ref={dialogRef} className="study-record-dialog" aria-labelledby="study-record-editor-title"
      onCancel={(event) => { event.preventDefault(); if (!saving) onClose(); }}>
      <form onSubmit={(event) => { void submit(event); }}>
        <h2 id="study-record-editor-title" className="text-lg font-semibold">{record ? '修正学习记录' : '补录学习记录'}</h2>
        <p className="mt-1 text-xs leading-5 text-secondary">均按北京时间填写。跨午夜时，请将结束日期设为次日；跨日时长会自动归入各自日期。</p>
        <div className="study-record-fields">
          <label>开始时间（北京）<input autoFocus type="datetime-local" step={1} required value={start} disabled={saving}
            onChange={(event) => setStart(event.target.value)} /></label>
          <label>结束时间（北京）<input type="datetime-local" step={1} required value={end} disabled={saving}
            onChange={(event) => setEnd(event.target.value)} /></label>
          <label className="study-record-note">备注（可选）<textarea rows={3} maxLength={1000} value={note} disabled={saving}
            onChange={(event) => setNote(event.target.value)} /></label>
        </div>
        <p className="mt-2 text-xs text-secondary">{duration === null ? '请填写起止时间。' : `本次时长 ${formatDuration(duration / 1_000)}`} · 不允许与已有学习记录重叠。</p>
        {error && <p role="alert" className="mt-2 text-sm text-error">{error}</p>}
        <div className="mt-5 flex justify-end gap-2">
          <button type="button" className="study-option" disabled={saving} onClick={onClose}>取消</button>
          <button type="submit" className="btn-sun px-4 py-2 text-sm" disabled={saving}>{saving ? '正在保存…' : '保存记录'}</button>
        </div>
      </form>
    </dialog>
  );
}
