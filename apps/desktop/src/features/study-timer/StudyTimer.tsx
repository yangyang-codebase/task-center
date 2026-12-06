import { createContext, useContext, useEffect, useEffectEvent, useRef, useState, type ReactNode } from 'react';
import {
  activeStudyStopwatch, clearActiveStudyStopwatch, heartbeatActiveStudyStopwatch,
  notifyStudyComplete, settleActiveStudyStopwatch, startActiveStudyStopwatch, stopActiveStudyStopwatch,
} from '../../shared/api';
import type { ActiveStudyStopwatch } from '../../shared/api';
import type { RestoreReport } from '../../shared/types';
import { beijingDate, formatDuration } from './clock';
import { createStudySound } from './sound';

const MUTE_KEY = 'task-center:study-timer-muted';
const HEARTBEAT_MS = 30_000;
type Stopwatch = { id: string; startedAtMs: number };
type Countdown = { startedAtMs: number; targetSeconds: number };

function messageOf(reason: unknown, fallback: string) {
  return reason && typeof reason === 'object' && 'message' in reason ? String(reason.message) : fallback;
}

function remainingSeconds(timer: Countdown, now: number) {
  return Math.max(0, Math.ceil((timer.targetSeconds * 1_000 - Math.max(0, now - timer.startedAtMs)) / 1_000));
}

function useTimerState(enabled: boolean, restoring: boolean, restoreReport: RestoreReport | null) {
  const stopwatchRef = useRef<Stopwatch | null>(null);
  const countdownRef = useRef<Countdown | null>(null);
  const unsaved = useRef<{ sessionId: string; endedAtMs: number } | null>(null);
  const dataGeneration = useRef(0);
  const lastRestore = useRef<RestoreReport | null>(null);
  const savingRef = useRef(false);
  const operationRef = useRef(false);
  const heartbeatRef = useRef(false);
  const lastHeartbeatRef = useRef(0);
  const lastHeartbeatAttemptRef = useRef(0);
  const readSerial = useRef(0);
  const [stopwatch, setStopwatch] = useState<Stopwatch | null>(null);
  const [countdown, setCountdown] = useState<Countdown | null>(null);
  const [stopwatchSeconds, setStopwatchSeconds] = useState(0);
  const [countdownSeconds, setCountdownSeconds] = useState<number | null>(null);
  const [date, setDate] = useState(() => beijingDate(Date.now()));
  const [completionMinutes, setCompletionMinutes] = useState<number | null>(null);
  const [recovery, setRecovery] = useState<ActiveStudyStopwatch | null>(null);
  const [recoveryLoading, setRecoveryLoading] = useState(enabled);
  const [stopwatchBusy, setStopwatchBusy] = useState(false);
  const [timerError, setTimerError] = useState('');
  const [heartbeatError, setHeartbeatError] = useState('');
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState(false);
  const [revision, setRevision] = useState(0);
  const [muted, setMuted] = useState(() => {
    try { return localStorage.getItem(MUTE_KEY) === '1'; } catch { return false; }
  });
  const [sound] = useState(createStudySound);

  function refreshRecords() { setRevision((previous) => previous + 1); }

  function showRunningStopwatch(timer: Stopwatch, heartbeat: number) {
    stopwatchRef.current = timer;
    lastHeartbeatRef.current = heartbeat;
    lastHeartbeatAttemptRef.current = heartbeat;
    setStopwatch(timer);
    setStopwatchSeconds(Math.floor(Math.max(0, Date.now() - timer.startedAtMs) / 1_000));
  }

  function clearRunningStopwatch() {
    stopwatchRef.current = null;
    setStopwatch(null);
    setStopwatchSeconds(0);
    setHeartbeatError('');
  }

  async function readRecovery() {
    if (!enabled || restoring || operationRef.current) return;
    const serial = ++readSerial.current;
    setRecoveryLoading(true);
    setTimerError('');
    try {
      const active = await activeStudyStopwatch();
      if (serial !== readSerial.current) return;
      const running = stopwatchRef.current;
      if (active && running?.id === active.sessionId && running.startedAtMs === active.startedAtMs) {
        lastHeartbeatRef.current = active.lastHeartbeatMs;
        setRecovery(null);
      } else {
        clearRunningStopwatch();
        setRecovery(active);
      }
    } catch (reason) {
      if (serial === readSerial.current) setTimerError(messageOf(reason, '无法读取正计时断点，请重新读取后再开始。'));
    } finally {
      if (serial === readSerial.current) setRecoveryLoading(false);
    }
  }

  async function savePending() {
    const session = unsaved.current;
    if (!session || savingRef.current || restoring) return;
    savingRef.current = true;
    const generation = dataGeneration.current;
    setSaving(true);
    setSaveError(false);
    try {
      // Save the session and remove its active row in one backend transaction.
      await stopActiveStudyStopwatch(session.sessionId, session.endedAtMs);
      if (generation !== dataGeneration.current) return;
      if (unsaved.current === session) unsaved.current = null;
      refreshRecords();
    } catch {
      if (generation === dataGeneration.current) setSaveError(true);
    } finally {
      if (generation === dataGeneration.current) {
        savingRef.current = false;
        setSaving(false);
      }
    }
  }

  function completeCountdown(timer: Countdown) {
    countdownRef.current = null;
    setCountdown(null);
    setCountdownSeconds(0);
    setCompletionMinutes(timer.targetSeconds / 60);
    if (!muted) sound.play(3);
    void notifyStudyComplete(timer.targetSeconds).catch(() => {});
  }

  function updateClock() {
    const now = Date.now();
    setDate(beijingDate(now));
    const runningStopwatch = stopwatchRef.current;
    if (runningStopwatch) setStopwatchSeconds(Math.floor(Math.max(0, now - runningStopwatch.startedAtMs) / 1_000));
    const runningCountdown = countdownRef.current;
    if (!runningCountdown) return;
    const remaining = remainingSeconds(runningCountdown, now);
    if (remaining === 0) completeCountdown(runningCountdown);
    else setCountdownSeconds(remaining);
  }

  async function heartbeat() {
    const timer = stopwatchRef.current;
    const now = Date.now();
    if (!timer || restoring || operationRef.current || savingRef.current || heartbeatRef.current
      || now - lastHeartbeatRef.current < HEARTBEAT_MS || now - lastHeartbeatAttemptRef.current < HEARTBEAT_MS) return;
    heartbeatRef.current = true;
    const generation = dataGeneration.current;
    lastHeartbeatAttemptRef.current = now;
    try {
      const active = await heartbeatActiveStudyStopwatch(timer.id, now);
      if (generation === dataGeneration.current && stopwatchRef.current?.id === timer.id) {
        lastHeartbeatRef.current = active.lastHeartbeatMs;
        setHeartbeatError('');
      }
    } catch (reason) {
      if (generation === dataGeneration.current && stopwatchRef.current?.id === timer.id) setHeartbeatError(messageOf(reason, '最近一次断点保存失败，计时继续；请重试保存断点。'));
    } finally { if (generation === dataGeneration.current) heartbeatRef.current = false; }
  }

  const tick = useEffectEvent(updateClock);
  const heartbeatTick = useEffectEvent(heartbeat);
  useEffect(() => {
    if (!enabled) return;
    const update = () => { tick(); void heartbeatTick(); };
    update();
    const interval = window.setInterval(update, 250);
    window.addEventListener('focus', update);
    window.addEventListener('task-center:window-shown', update);
    document.addEventListener('visibilitychange', update);
    return () => {
      window.clearInterval(interval);
      window.removeEventListener('focus', update);
      window.removeEventListener('task-center:window-shown', update);
      document.removeEventListener('visibilitychange', update);
    };
  }, [enabled]);

  const afterRestore = useEffectEvent(() => {
    // A successful restore replaces the database. Pending writes and running
    // stopwatch state from the previous database must never cross that boundary.
    if (restoreReport && restoreReport !== lastRestore.current) {
      lastRestore.current = restoreReport;
      dataGeneration.current += 1;
      readSerial.current += 1;
      unsaved.current = null;
      savingRef.current = false;
      operationRef.current = false;
      heartbeatRef.current = false;
      setSaving(false);
      setSaveError(false);
      setStopwatchBusy(false);
      clearRunningStopwatch();
      setRecovery(null);
    }
    refreshRecords();
    if (unsaved.current) { void savePending(); return; }
    void readRecovery();
  });
  useEffect(() => {
    if (enabled && !restoring) afterRestore();
    return () => { readSerial.current += 1; };
  }, [enabled, restoring, restoreReport]);
  useEffect(() => () => sound.dispose(), [sound]);

  async function startStopwatch() {
    if (!enabled || restoring || stopwatchRef.current || unsaved.current || recovery || recoveryLoading || timerError || operationRef.current) return;
    operationRef.current = true;
    const generation = dataGeneration.current;
    setStopwatchBusy(true);
    setTimerError('');
    const timer = { id: crypto.randomUUID(), startedAtMs: Date.now() };
    try {
      const active = await startActiveStudyStopwatch(timer.id, timer.startedAtMs, timer.startedAtMs);
      if (generation !== dataGeneration.current) return;
      showRunningStopwatch({ id: active.sessionId, startedAtMs: active.startedAtMs }, active.lastHeartbeatMs);
    } catch (reason) {
      if (generation === dataGeneration.current) setTimerError(messageOf(reason, '无法保存正计时起点，本次尚未开始。请重新读取断点。'));
    } finally {
      if (generation === dataGeneration.current) {
        operationRef.current = false;
        setStopwatchBusy(false);
      }
    }
  }

  async function abandonStopwatch() {
    const timer = stopwatchRef.current;
    if (!timer || restoring || operationRef.current) return;
    operationRef.current = true;
    const generation = dataGeneration.current;
    setStopwatchBusy(true);
    setTimerError('');
    try {
      await clearActiveStudyStopwatch(timer.id);
      if (generation !== dataGeneration.current) return;
      clearRunningStopwatch();
    } catch (reason) { if (generation === dataGeneration.current) setTimerError(messageOf(reason, '未能放弃本次正计时，请重试。')); }
    finally { if (generation === dataGeneration.current) { operationRef.current = false; setStopwatchBusy(false); } }
  }

  function stopStopwatch() {
    const timer = stopwatchRef.current;
    if (!timer || restoring || operationRef.current || savingRef.current || unsaved.current) return;
    const endedAtMs = Date.now();
    clearRunningStopwatch();
    unsaved.current = { sessionId: timer.id, endedAtMs };
    void savePending();
  }

  async function resolveRecovery(action: 'continue' | 'settle' | 'discard') {
    if (!recovery || restoring || operationRef.current) return;
    operationRef.current = true;
    const generation = dataGeneration.current;
    setStopwatchBusy(true);
    setTimerError('');
    try {
      if (action === 'continue') {
        const active = await heartbeatActiveStudyStopwatch(recovery.sessionId, Date.now());
        if (generation !== dataGeneration.current) return;
        showRunningStopwatch({ id: active.sessionId, startedAtMs: active.startedAtMs }, active.lastHeartbeatMs);
      } else if (action === 'settle') {
        await settleActiveStudyStopwatch(recovery.sessionId);
        if (generation !== dataGeneration.current) return;
        refreshRecords();
      } else await clearActiveStudyStopwatch(recovery.sessionId);
      if (generation !== dataGeneration.current) return;
      setRecovery(null);
    } catch (reason) { if (generation === dataGeneration.current) setTimerError(messageOf(reason, '断点处理未成功，原记录仍保留，请重试。')); }
    finally { if (generation === dataGeneration.current) { operationRef.current = false; setStopwatchBusy(false); } }
  }

  function startCountdown(targetSeconds: number) {
    if (!enabled || restoring || countdownRef.current || completionMinutes !== null) return;
    if (!Number.isInteger(targetSeconds) || targetSeconds < 60 || targetSeconds > 28_800 || targetSeconds % 60 !== 0) return;
    if (!muted) sound.prepare();
    const timer = { startedAtMs: Date.now(), targetSeconds };
    countdownRef.current = timer;
    setCountdownSeconds(targetSeconds);
    setCountdown(timer);
  }

  function stopCountdown() {
    const timer = countdownRef.current;
    if (!timer) return;
    if (remainingSeconds(timer, Date.now()) === 0) { completeCountdown(timer); return; }
    countdownRef.current = null;
    setCountdown(null);
    setCountdownSeconds(null);
  }

  function resetCountdown() {
    countdownRef.current = null;
    setCountdown(null);
    setCountdownSeconds(null);
  }

  function dismissCompletion() { sound.stop(); setCompletionMinutes(null); setCountdownSeconds(null); }
  function toggleMute() {
    const next = !muted;
    if (next) sound.stop(); else sound.prepare();
    setMuted(next);
    try { localStorage.setItem(MUTE_KEY, next ? '1' : '0'); } catch { /* preference only */ }
  }

  return {
    stopwatch, countdown, stopwatchSeconds, countdownSeconds, date, revision, refreshRecords,
    saving, saveError, retrySave: savePending, startStopwatch, stopStopwatch, abandonStopwatch,
    recovery, recoveryLoading, stopwatchBusy, timerError, heartbeatError, retryRecovery: readRecovery,
    retryHeartbeat: () => { lastHeartbeatRef.current = 0; lastHeartbeatAttemptRef.current = 0; void heartbeat(); }, resolveRecovery,
    startCountdown, stopCountdown, resetCountdown, completionMinutes, dismissCompletion, muted, toggleMute,
    previewSound: () => { if (!muted) sound.play(1); },
  };
}

const StudyTimerContext = createContext<ReturnType<typeof useTimerState> | null>(null);
export function useStudyTimer() {
  const timer = useContext(StudyTimerContext);
  if (!timer) throw new Error('StudyTimerProvider is missing');
  return timer;
}

export function StudyTimerProvider({ enabled, restoring, restoreReport, children }: { enabled: boolean; restoring: boolean; restoreReport: RestoreReport | null; children: ReactNode }) {
  const timer = useTimerState(enabled, restoring, restoreReport);
  return (
    <StudyTimerContext.Provider value={timer}>
      {children}
      {timer.completionMinutes !== null && <StudyCompletion minutes={timer.completionMinutes} />}
    </StudyTimerContext.Provider>
  );
}

export function StudyTimerNavStatus() {
  const { stopwatch, countdown, stopwatchSeconds, countdownSeconds, recovery, saving, saveError } = useStudyTimer();
  if (!stopwatch && !countdown && !recovery && !saving && !saveError) return null;
  return (
    <span className="sidebar-label ml-auto shrink-0 text-right text-[10px] font-medium leading-tight tabular-nums">
      {stopwatch && <span className="block" title="正计时运行中">正 {formatDuration(stopwatchSeconds)}</span>}
      {countdown && <span className="block" title="倒计时运行中">倒 {formatDuration(countdownSeconds ?? 0)}</span>}
      {recovery && <span className="block">待恢复</span>}
      {saving && <span className="block" title="学习记录保存中">保存中</span>}
      {saveError && <span className="text-error" title="学习记录待保存">待保存</span>}
    </span>
  );
}

function StudyCompletion({ minutes }: { minutes: number }) {
  const { dismissCompletion } = useStudyTimer();
  const dialogRef = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const dialog = dialogRef.current;
    dialog?.showModal();
    return () => { dialog?.close(); };
  }, []);
  return (
    <dialog ref={dialogRef} role="dialog" className="study-completion" aria-labelledby="study-completion-title"
      onCancel={(event) => { event.preventDefault(); dismissCompletion(); }}>
      <span aria-hidden="true" className="mb-3 inline-grid size-10 place-items-center rounded-full bg-sun-soft text-xl font-bold text-on-sun">✓</span>
      <h2 id="study-completion-title" className="text-xl font-semibold">本轮 {minutes} 分钟专注周期已到</h2>
      <p role="status" className="mt-2 text-sm leading-relaxed text-secondary">建议起身休息 10–15 分钟。</p>
      <div className="mt-6 flex justify-end"><button type="button" className="btn-sun px-4 py-2 text-sm" onClick={dismissCompletion}>知道了</button></div>
    </dialog>
  );
}
