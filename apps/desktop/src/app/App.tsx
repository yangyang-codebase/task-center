import { content } from '../content';
import { POOL_IDS, poolTitle, type PoolId } from '../shared/types';
import { ArchivePanel } from '../features/archive/ArchivePanel';
import { BackupSection } from '../features/backup/BackupSection';
import { CodexSection } from '../features/codex/CodexSection';
import { DeadlineBanner } from '../features/deadlines/DeadlineBanner';
import { InspirationSection } from '../features/inspiration/InspirationSection';
import { TodayBoard } from '../features/board/TodayBoard';
import { DayTimeline } from '../features/schedule/DayTimeline';
import { PlannedPrompt } from '../features/schedule/PlannedPrompt';
import { WeekTimeline } from '../features/schedule/WeekTimeline';
import { QuitSection } from '../features/shutdown/QuitSection';
import { StartupSection } from '../features/startup/StartupSection';
import { NotificationStatusSection } from '../features/startup/NotificationStatus';
import { StudyTimerNavStatus, StudyTimerProvider } from '../features/study-timer/StudyTimer';
import { StudyTimerPage } from '../features/study-timer/StudyTimerPage';
import { ReviewPage } from '../features/review/ReviewPage';
import { TaskForm } from '../features/tasks/TaskForm';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { Icon } from '../shared/Icons';
import { programDiagnostics, scheduleTimeZone, type ProgramDiagnostics } from '../shared/api';
import { useTaskBoard } from './state';

type PageId = typeof content.navigation[number]['id'];

const NAV_GROUPS: readonly { label: string; ids: readonly PageId[] }[] = [
  { label: '计划', ids: ['board', 'day', 'week', 'study-timer', 'review'] },
  { label: '收集', ids: ['inspiration'] },
  { label: '整理', ids: ['archive'] },
];

const SETTINGS_ANCHORS: readonly { id: string; label: string }[] = [
  { id: 'settings-backup', label: '数据备份' },
  { id: 'settings-startup', label: '开机与提醒' },
  { id: 'settings-codex', label: 'Codex 连接' },
  { id: 'settings-quit', label: '应用退出' },
];

/** 固定导航与独立页面；任务数据和后台生命周期由 useTaskBoard 统一维护。 */
export function App() {
  const [page, setPage] = useState<PageId>('board');
  const [archiveTab, setArchiveTab] = useState<'archive' | 'trash'>('archive');
  const [editorOpen, setEditorOpen] = useState(false);
  const editorRef = useRef<HTMLDialogElement>(null);
  const pageRef = useRef<HTMLDivElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const [menuPos, setMenuPos] = useState<{ left: number; top: number } | null>(null);
  const [scheduleRevision, setScheduleRevision] = useState(0);
  const [trayWarning, setTrayWarning] = useState(false);
  const [programInfo, setProgramInfo] = useState<ProgramDiagnostics | null>(null);
  const [programInfoError, setProgramInfoError] = useState('');
  const [programInfoNotice, setProgramInfoNotice] = useState('');
  const board = useTaskBoard();
  const {
    desktop,
    tasks, loading, loadError, selected, title, description, busy, pending, stale, notice, error,
    dragging, dragOver, dragPointer, moving, boardMessage, savingProgress, pasting, clipboardSnapshot, menu, locked, dirty,
    deadlineDate, deadlineOf, today,
    dueReminders, reminderMode, plannedPrompts, plannedPromptError, plannedPromptBusy,
    archived, archiveLoaded, archiveOpen, archiveLoading, archiveError, archiveNotice,
    trashed, trashLoading, trashError, loadTrash, trashTask,
    notes, notesLoading, notesError, noteTitle, noteBody, inspirationBusy, convertingNoteId, deletingNoteId, inspirationMessage,
    converted, convertedLoading, convertedError,
    backupPath, backupPathNotice, restorePath, backupBusy, backupMessage, backupSummary,
    backupInspection, restorePending, restoreReport,
    startup, startupBusy, startupMessage,
    quitConfirming, quitBusy, quitError,
    changeTitle, changeDescription, changeDeadline, changeReminderMode, clearDeadline, switchEditor, handleCardClick,
    recordReminderShown, toggleStartup, resolvePlannedPrompt, retryPlannedPrompts,
    openTaskMenu, submit, checkPending,
    loadLatest, retryRead, copyTaskSnapshot, pasteIntoPool, moveTask, beginDrag, updateDrag, endDrag, cancelDrag, enterPool,
    leavePool, progressOf, previewProgress, cancelProgressPreview, commitProgress, closeMenu,
    archiveTask, restoreArchivedTask, openArchive, closeArchive, retryArchive,
    createNote, deleteNote, convertNote, convertTaskToNote, changeNoteTitle, changeNoteBody, retryNotes, retryConverted,
    changeBackupPath, changeRestorePath, backupToFile, inspectBackupFile, beginRestore, confirmRestore, cancelRestore,
    beginQuit, cancelQuit, confirmQuit,
  } = board;

  useEffect(() => {
    if (!desktop) return;
    let active = true;
    void programDiagnostics().then((value) => {
      if (active) {
        setProgramInfo(value);
        setProgramInfoError('');
      }
    }, () => {
      if (active) setProgramInfoError('无法读取当前程序信息。');
    });
    return () => { active = false; };
  }, [desktop]);

  async function copyProgramPath(path: string, label: string) {
    try {
      if (!navigator.clipboard?.writeText) throw new Error('Clipboard unavailable');
      await navigator.clipboard.writeText(path);
      setProgramInfoNotice(`${label}已复制。`);
    } catch {
      setProgramInfoNotice('复制失败，请选中路径后手动复制。');
    }
  }

  function openNewTask() {
    if (locked || loading || !!loadError) return;
    if (board.switchEditor(null)) setEditorOpen(true);
  }

  useEffect(() => {
    if (!desktop) return;
    function onKeyDown(event: KeyboardEvent) {
      if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey) return;
      if (event.key.toLowerCase() !== 'n') return;
      const target = event.target;
      if (target instanceof HTMLElement && (target.isContentEditable || target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.tagName === 'SELECT')) return;
      if (locked || loading || !!loadError || editorOpen || quitConfirming) return;
      if (document.querySelector('[role="dialog"]')) return;
      event.preventDefault();
      if (board.switchEditor(null)) setEditorOpen(true);
    }
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [desktop, locked, loading, loadError, editorOpen, quitConfirming]);

  useLayoutEffect(() => {
    if (!menu) {
      setMenuPos(null);
      return;
    }
    const el = menuRef.current;
    const width = el?.offsetWidth || 224;
    const height = el?.offsetHeight || 340;
    const left = Math.max(8, Math.min(menu.x, window.innerWidth - width - 8));
    const top = Math.max(8, Math.min(menu.y, window.innerHeight - height - 8));
    setMenuPos({ left, top });
  }, [menu, clipboardSnapshot]);

  useEffect(() => {
    const dialog = editorRef.current;
    if (editorOpen && !quitConfirming) {
      dialog?.showModal();
      document.getElementById('task-title')?.focus();
    } else {
      dialog?.close();
    }
  }, [editorOpen, quitConfirming]);

  useEffect(() => {
    if (editorOpen && !busy && !pending && !dirty && (notice === content.createSuccess || notice === content.editSuccess)) {
      setEditorOpen(false);
    }
  }, [editorOpen, busy, pending, dirty, notice]);

  function closeEditor() {
    if (locked || !switchEditor(selected)) return;
    setEditorOpen(false);
  }

  function navigate(next: PageId) {
    closeMenu();
    cancelDrag();
    cancelProgressPreview();
    window.dispatchEvent(new Event('task-center:cancel-drag'));
    if (next === 'archive') {
      setArchiveTab('archive');
      openArchive();
      void loadTrash();
    } else if (archiveOpen) {
      closeArchive();
    }
    setPage(next);
    pageRef.current?.scrollTo(0, 0);
  }

  useEffect(() => {
    const unavailable = () => setTrayWarning(true);
    const available = () => setTrayWarning(false);
    window.addEventListener('task-center:tray-unavailable', unavailable);
    window.addEventListener('task-center:tray-available', available);
    return () => {
      window.removeEventListener('task-center:tray-unavailable', unavailable);
      window.removeEventListener('task-center:tray-available', available);
    };
  }, []);

  useEffect(() => {
    if (!desktop) return;
    let active = true;
    let running = false;
    let previous: string | null | undefined;
    const check = async () => {
      if (running) return;
      running = true;
      let current: string | null = null;
      try { current = await scheduleTimeZone(); } catch { /* refresh views if the system zone became unavailable */ }
      running = false;
      if (!active) return;
      if (previous !== undefined && current !== previous) {
        setScheduleRevision((value) => value + 1);
        window.dispatchEvent(new Event('task-center:schedule-zone-changed'));
      }
      previous = current;
    };
    const onVisible = () => { if (document.visibilityState === 'visible') void check(); };
    const onShown = () => { void check(); };
    void check();
    const timer = window.setInterval(onShown, 60_000);
    window.addEventListener('focus', onShown);
    window.addEventListener('task-center:window-shown', onShown);
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      active = false;
      window.clearInterval(timer);
      window.removeEventListener('focus', onShown);
      window.removeEventListener('task-center:window-shown', onShown);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [desktop]);

  return (
    <StudyTimerProvider enabled={desktop} restoring={backupBusy === 'restore'} restoreReport={restoreReport}>
    <main className="app-shell text-ink">
      <aside className="app-sidebar">
        <div className="sidebar-brand">
          <span className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-sun text-on-sun" aria-hidden="true"><Icon name="board" size={18} /></span>
          <div className="sidebar-label"><p className="text-sm font-semibold">{content.appName}</p><p className="mt-0.5 text-[11px] text-muted">{content.appSubtitle}</p></div>
        </div>
        <nav aria-label={content.navigationLabel} className="flex flex-1 flex-col">
          <div className="space-y-3">
            {NAV_GROUPS.map((group) => (
              <div key={group.label} className="sidebar-group">
                <p className="sidebar-group-label">{group.label}</p>
                <div className="space-y-1">
                  {group.ids.map((id) => {
                    const item = content.navigation.find((nav) => nav.id === id)!;
                    return (
                      <div key={item.id} className="flex items-center gap-1">
                      <button type="button" data-nav={item.id} aria-label={item.label} aria-current={page === item.id ? 'page' : undefined}
                        onClick={() => navigate(item.id)} disabled={locked || !!dragging}
                        className={`sidebar-link ${page === item.id ? 'is-active' : ''}`}>
                        <Icon name={item.icon} size={18} /><span className="sidebar-label">{item.label}</span>
                        {item.id === 'board' && <span className="sidebar-label ml-auto text-xs tabular-nums opacity-70">{tasks.length}</span>}
                        {item.id === 'study-timer' && <StudyTimerNavStatus />}
                        {item.id === 'archive' && archiveLoaded && <span className="sidebar-label ml-auto text-xs tabular-nums opacity-70">{archived.length}</span>}
                      </button>
                      {item.id === 'archive' && (
                        <button type="button" data-nav="trash" aria-label={content.trashTitle} title={content.trashTitle}
                          aria-current={page === 'archive' && archiveTab === 'trash' ? 'page' : undefined}
                          disabled={locked || !!dragging}
                          onClick={() => { navigate('archive'); setArchiveTab('trash'); }}
                          className="sidebar-trash-shortcut shrink-0 rounded-lg p-2 text-secondary hover:bg-sun-soft hover:text-on-sun">
                          <Icon name="trash" size={16} />
                        </button>
                      )}
                      </div>
                    );
                  })}
                </div>
              </div>
            ))}
          </div>
          {(() => {
            const settingsItem = content.navigation.find((nav) => nav.id === 'settings')!;
            return (
              <div className="mt-auto border-t border-line pt-3">
                <button type="button" data-nav={settingsItem.id} aria-label={settingsItem.label} aria-current={page === settingsItem.id ? 'page' : undefined}
                  onClick={() => navigate(settingsItem.id)} disabled={locked || !!dragging}
                  className={`sidebar-link ${page === settingsItem.id ? 'is-active' : ''}`}>
                  <Icon name={settingsItem.icon} size={18} /><span className="sidebar-label">{settingsItem.label}</span>
                </button>
              </div>
            );
          })()}
        </nav>
        <p className="sidebar-label mt-3 px-2.5 text-[11px] text-muted"><span className="mr-2 inline-block size-1.5 rounded-full bg-success" />{content.localStorageHint}</p>
      </aside>
      <div className="workspace">
        <header className="workspace-header">
          <div className="flex min-w-0 items-center gap-3">
            <h1 className="truncate text-[20px] font-semibold leading-tight text-ink">
              {content.navigation.find((item) => item.id === page)?.label}
            </h1>
            {(page === 'day' || page === 'week') && (
              <div role="group" aria-label="日程视图切换" className="inline-flex shrink-0 rounded-xl bg-sunken p-0.5">
                <button type="button" aria-pressed={page === 'day'}
                  onClick={() => navigate('day')} disabled={locked || !!dragging}
                  className={`rounded-lg px-2.5 py-1 text-xs font-semibold transition ${
                    page === 'day' ? 'bg-sun-soft text-on-sun shadow-[var(--shadow-s1)]' : 'text-secondary hover:text-ink'
                  }`}>
                  今日
                </button>
                <button type="button" aria-pressed={page === 'week'}
                  onClick={() => navigate('week')} disabled={locked || !!dragging}
                  className={`rounded-lg px-2.5 py-1 text-xs font-semibold transition ${
                    page === 'week' ? 'bg-sun-soft text-on-sun shadow-[var(--shadow-s1)]' : 'text-secondary hover:text-ink'
                  }`}>
                  本周
                </button>
              </div>
            )}
          </div>
          <div className="flex items-center gap-3">
            {page !== 'study-timer' && page !== 'review' && <span className="text-xs font-medium tabular-nums text-muted">{today.replaceAll('-', ' / ')}</span>}
            <button type="button" onClick={openNewTask} disabled={locked || loading || !!loadError}
              title="新建任务 (Ctrl+N)"
              className="btn-sun px-3 py-1.5 text-xs sm:text-sm">
              <Icon name="plus" size={15} />
              <span>{content.newAction}</span>
            </button>
          </div>
        </header>
        <div ref={pageRef} className="workspace-content">
        <div className="mx-auto max-w-[1440px]">

        {trayWarning && (
          <div role="status" className="fixed bottom-4 right-4 z-40 flex max-w-md items-center gap-3 rounded-2xl border border-warning/40 bg-surface px-3 py-2 text-sm text-warning shadow-[var(--shadow-s2)]">
            <p className="flex-1">{content.trayUnavailable}</p>
            <button type="button" onClick={() => setTrayWarning(false)}
              className="shrink-0 rounded-xl border border-line px-2 py-1 text-xs font-semibold focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus">
              {content.trayUnavailableDismiss}
            </button>
          </div>
        )}

        {/* F11c: below the page header and above the task pools; it reads the
            already-loaded deadlines and never fetches or steals focus. */}
        <div className="top-notices-strip mb-3 space-y-2 empty:hidden">
          <DeadlineBanner tasks={tasks} deadlineOf={deadlineOf} today={today}
            reminders={dueReminders} onReminderShown={recordReminderShown} />

          <PlannedPrompt items={plannedPrompts} error={plannedPromptError} disabled={locked || loading || !!loadError}
            busyTaskId={plannedPromptBusy} onResolve={(item, outcome) => { void resolvePlannedPrompt(item, outcome); }}
            onRetry={retryPlannedPrompts} />
        </div>

        <div hidden={page !== 'board'} data-page="board">
        <TodayBoard board={board}
          onEditTask={(task) => { if (board.handleCardClick(task)) setEditorOpen(true); }}
          onScheduleChanged={() => setScheduleRevision((value) => value + 1)} />
        </div>

        <div hidden={page !== 'day'} data-page="day">
        <DayTimeline tasks={tasks} today={today} revision={scheduleRevision + tasks.reduce((total, task) => total + task.revision, 0)}
          onChanged={() => setScheduleRevision((value) => value + 1)} />
        </div>

        <div hidden={page !== 'week'} data-page="week">
        <WeekTimeline tasks={tasks} today={today} revision={scheduleRevision + tasks.reduce((total, task) => total + task.revision, 0)}
          onChanged={() => setScheduleRevision((value) => value + 1)} />
        </div>

        <div hidden={page !== 'inspiration'} data-page="inspiration">
        <InspirationSection notes={notes} notesLoading={notesLoading} notesError={notesError}
          noteTitle={noteTitle} noteBody={noteBody} busy={inspirationBusy}
          convertingNoteId={convertingNoteId} deletingNoteId={deletingNoteId} disabled={locked || !!loadError} message={inspirationMessage}
          converted={converted} convertedLoading={convertedLoading} convertedError={convertedError}
          onNoteTitleChange={changeNoteTitle} onNoteBodyChange={changeNoteBody}
          onCreateNote={() => { void createNote(); }}
          onConvertNote={(note) => { void convertNote(note); }}
          onDeleteNote={(note) => { void deleteNote(note); }}
          onRetryNotes={retryNotes} onRetryConverted={retryConverted} />
        </div>

        <div hidden={page !== 'study-timer'} data-page="study-timer">
          <StudyTimerPage visible={page === 'study-timer'} disabled={!desktop || locked} />
        </div>

        <div hidden={page !== 'review'} data-page="review">
          <ReviewPage visible={page === 'review'} disabled={!desktop || locked} />
        </div>

        <dialog ref={editorRef} className="task-editor-dialog" aria-label={selected ? content.editTaskTitle : content.createTitle}
          onCancel={(event) => { event.preventDefault(); closeEditor(); }}>
        <button type="button" onClick={closeEditor} disabled={locked} aria-label={content.editorClose}
          className="absolute right-4 top-4 z-10 flex size-8 items-center justify-center rounded-lg text-muted hover:bg-sunken focus-visible:outline-2 focus-visible:outline-focus disabled:opacity-50">
          <Icon name="close" size={18} />
        </button>
        <TaskForm selected={selected} title={title} description={description} deadline={deadlineDate} reminderMode={reminderMode}
          busy={busy} pending={pending !== null} stale={stale} dirty={dirty} locked={locked} loading={loading} loadError={!!loadError}
          error={error} notice={notice}
          onTitleChange={changeTitle} onDescriptionChange={changeDescription}
          onDeadlineChange={changeDeadline} onClearDeadline={() => { void clearDeadline(); }}
          onReminderModeChange={changeReminderMode} onCancel={closeEditor} onSubmit={submit}
          onCheckPending={checkPending} onLoadLatest={loadLatest} />
        </dialog>

        <div hidden={page !== 'settings'} data-page="settings" className="settings-page">
        <div className="sticky top-0 z-10 mb-4 flex flex-wrap items-center justify-between gap-2 rounded-2xl border border-line bg-canvas/95 px-3 py-2 backdrop-blur">
          <p className="text-xs text-secondary">{content.settingsSubtitle}</p>
          <div className="flex flex-wrap items-center gap-1.5">
            {SETTINGS_ANCHORS.map((anchor) => (
              <button key={anchor.id} type="button"
                onClick={() => document.getElementById(anchor.id)?.scrollIntoView({ behavior: 'smooth', block: 'start' })}
                className="rounded-lg border border-line bg-surface px-2.5 py-1 text-xs font-semibold text-secondary transition hover:border-sun-hover hover:bg-sun-soft hover:text-ink">
                {anchor.label}
              </button>
            ))}
          </div>
        </div>
        <section aria-labelledby="program-diagnostics-title"
          className="mb-3 rounded-[20px] border border-line bg-surface p-4 shadow-[var(--shadow-s1)] sm:p-5">
          <div className="flex flex-wrap items-start justify-between gap-2">
            <div>
              <h2 id="program-diagnostics-title" className="text-base font-semibold text-ink">当前程序与数据目录</h2>
              <p className="mt-0.5 text-xs text-secondary">只读诊断信息，用于确认当前打开的是哪一份程序。</p>
            </div>
            {programInfo && <span className="rounded-full bg-sun-soft px-2.5 py-1 text-xs font-semibold text-on-sun">
              {programInfo.runMode === 'portable' ? '便携模式' : programInfo.runMode === 'isolated-test' ? '隔离测试模式' : '标准安装模式'}
            </span>}
          </div>
          {programInfoError && <p role="alert" className="mt-2 text-sm text-error">{programInfoError}</p>}
          {programInfo && (
            <dl className="mt-3 grid gap-2 text-xs sm:grid-cols-2">
              {([
                ['当前程序', programInfo.executablePath],
                ['当前数据库', programInfo.databasePath],
              ] as const).map(([label, value]) => (
                <div key={label} className="min-w-0 rounded-xl border border-line bg-canvas p-2.5">
                  <dt className="font-semibold text-secondary">{label}</dt>
                  <dd className="mt-1 break-all font-mono leading-5 text-ink">{value}</dd>
                  <button type="button" className="mt-2 rounded-lg border border-line bg-surface px-2.5 py-1 font-semibold text-secondary hover:bg-sun-soft hover:text-on-sun"
                    onClick={() => { void copyProgramPath(value, label); }}>复制路径</button>
                </div>
              ))}
              <div className="text-secondary">数据库版本：{programInfo.schemaVersion}</div>
              <div className="text-secondary">程序版本：{programInfo.appVersion} · 构建标识：{programInfo.buildEpochSeconds || '未知'}</div>
            </dl>
          )}
          {programInfoNotice && <p role="status" className="mt-2 text-xs text-secondary">{programInfoNotice}</p>}
        </section>
        <BackupSection path={backupPath} restorePath={restorePath} pathNotice={backupPathNotice}
          busy={backupBusy} message={backupMessage} summary={backupSummary} inspection={backupInspection}
          pending={restorePending} report={restoreReport} disabled={locked || !desktop}
          onPathChange={changeBackupPath} onRestorePathChange={changeRestorePath}
          onBackup={() => { void backupToFile(); }} onInspect={() => { void inspectBackupFile(); }}
          onBeginRestore={() => { void beginRestore(); }} onConfirmRestore={() => { void confirmRestore(); }}
          onCancelRestore={cancelRestore} />

        <StartupSection enabled={startup.enabled} path={startup.path} error={startup.error ?? ''}
          busy={startupBusy} message={startupMessage} disabled={!desktop || startupBusy}
          onToggle={(enabled) => { void toggleStartup(enabled); }} />
        <NotificationStatusSection disabled={!desktop || locked} visible={page === 'settings'} />

        <CodexSection tasks={[...tasks, ...archived]} disabled={!desktop || locked} />
        </div>

        <div hidden={page !== 'settings' && !quitConfirming} className="settings-page">
        <QuitSection disabled={!desktop || locked} confirming={quitConfirming} busy={quitBusy} error={quitError}
          onBegin={beginQuit} onConfirm={() => { void confirmQuit(); }} onCancel={cancelQuit} />
        </div>
        {page === 'archive' && (
          <div data-page={archiveTab === 'trash' ? 'trash' : 'archive'}>
          <ArchivePanel inline
            tab={archiveTab}
            archivedCount={archived.length}
            trashedCount={trashed.length}
            onTabChange={(nextTab) => {
              setArchiveTab(nextTab);
              if (nextTab === 'trash') void loadTrash();
              else openArchive();
            }}
            trash={archiveTab === 'trash'}
            tasks={archiveTab === 'trash' ? trashed : archived}
            loading={archiveTab === 'trash' ? trashLoading : archiveLoading}
            error={archiveTab === 'trash' ? trashError : archiveError}
            notice={archiveNotice}
            busy={locked} progressDisabled={locked || loading || !!loadError} progressOf={progressOf}
            onClose={() => navigate('board')} onRetry={archiveTab === 'trash' ? () => { void loadTrash(); } : retryArchive}
            onRestore={(task) => { void restoreArchivedTask(task); }}
            onProgressPreview={previewProgress}
            onProgressCommit={(task, value) => { void commitProgress(task, value); }}
            onProgressCancel={cancelProgressPreview} />
          </div>
        )}
        </div>
        </div>
      </div>
      {dragging && dragPointer && (
        <div aria-hidden="true" className="pointer-events-none fixed z-50 max-w-64 rounded-2xl border border-sun bg-surface px-3 py-2 text-xs font-semibold text-ink shadow-[var(--shadow-s2)]"
          style={{ left: Math.min(dragPointer.x + 16, window.innerWidth - 240), top: dragPointer.y + 18 }}>
          <span className="text-on-sun">{content.dragGhostPrefix}</span>{dragging.title}
          {dragOver && <span className="ml-1 text-muted">→ {poolTitle(dragOver)}</span>}
        </div>
      )}
      {menu && (
        <>
          <div aria-hidden="true" className="fixed inset-0 z-40" onPointerDown={closeMenu}
            onContextMenu={(event) => { event.preventDefault(); closeMenu(); }} />
          <div ref={menuRef} role="menu" aria-label={content.taskMenuLabel}
            className="fixed z-50 max-h-[calc(100dvh-16px)] w-56 overflow-y-auto rounded-2xl border border-line bg-surface p-1.5 shadow-[var(--shadow-s3)]"
            style={{
              left: menuPos?.left ?? Math.max(8, Math.min(menu.x, window.innerWidth - 236)),
              top: menuPos?.top ?? Math.max(8, Math.min(menu.y, window.innerHeight - 340)),
            }}>
            <p title={menu.task.title} className="truncate px-2.5 py-1 text-xs font-medium text-muted">{menu.task.title}</p>

            <p className="px-2.5 pt-1 text-[11px] font-medium text-muted">移到</p>
            <div className="grid grid-cols-3 gap-1 px-1.5 py-1">
              {POOL_IDS.map((poolId) => {
                const isCurrent = menu.task.pool === poolId;
                return (
                  <button key={poolId} type="button" role="menuitem" disabled={isCurrent}
                    onClick={() => { closeMenu(); void moveTask(menu.task, poolId); }}
                    className={`rounded-lg px-2 py-1.5 text-center text-xs font-semibold transition focus-visible:outline-2 focus-visible:outline-focus ${
                      isCurrent ? 'bg-sun-soft text-on-sun opacity-65 cursor-default' : 'bg-canvas text-ink hover:bg-sun-soft'
                    }`}>
                    {poolTitle(poolId)}
                  </button>
                );
              })}
            </div>

            {menu.onQuickSchedule && (
              <>
                <p className="px-2.5 pt-1 text-[11px] font-medium text-muted">排到</p>
                <div className="grid grid-cols-3 gap-1 px-1.5 py-1">
                  <button type="button" role="menuitem"
                    onClick={() => { const fn = menu.onQuickSchedule!; const t = menu.task; closeMenu(); fn(t, 'tomorrow'); }}
                    className="rounded-lg bg-canvas px-1.5 py-1.5 text-center text-xs font-semibold text-ink transition hover:bg-sun-soft focus-visible:outline-2 focus-visible:outline-focus">
                    明天
                  </button>
                  <button type="button" role="menuitem"
                    onClick={() => { const fn = menu.onQuickSchedule!; const t = menu.task; closeMenu(); fn(t, 'dayAfter'); }}
                    className="rounded-lg bg-canvas px-1.5 py-1.5 text-center text-xs font-semibold text-ink transition hover:bg-sun-soft focus-visible:outline-2 focus-visible:outline-focus">
                    后天
                  </button>
                  <button type="button" role="menuitem"
                    onClick={() => { const fn = menu.onQuickSchedule!; const t = menu.task; closeMenu(); fn(t, 'pick'); }}
                    className="rounded-lg bg-canvas px-1.5 py-1.5 text-center text-xs font-semibold text-ink transition hover:bg-sun-soft focus-visible:outline-2 focus-visible:outline-focus">
                    选时间…
                  </button>
                </div>
              </>
            )}

            {menu.plannedDate && menu.plannedDate !== today && menu.onRemovePlannedDate && (
              <button type="button" role="menuitem"
                onClick={() => { const fn = menu.onRemovePlannedDate!; closeMenu(); fn(); }}
                className="w-full rounded-xl px-2.5 py-1.5 text-left text-sm font-semibold text-ink transition hover:bg-sun-soft focus-visible:outline-2 focus-visible:outline-focus">
                {content.boardRemoveLabel}
              </button>
            )}

            <div role="separator" className="my-1 border-t border-line" />

            <button type="button" role="menuitem" onClick={() => copyTaskSnapshot(menu.task)}
              className="flex w-full items-center justify-between rounded-xl px-2.5 py-1.5 text-left text-sm font-semibold text-ink transition hover:bg-sun-soft focus-visible:outline-2 focus-visible:outline-focus">
              <span>{content.copyMenuLabel}</span>
              <span className="text-[11px] font-normal text-muted">Ctrl+C</span>
            </button>

            {clipboardSnapshot && POOL_IDS.includes(menu.task.pool as PoolId) && (
              <button type="button" role="menuitem"
                onClick={() => { const targetPool = menu.task.pool as PoolId; closeMenu(); void pasteIntoPool(targetPool); }}
                className="flex w-full items-center justify-between rounded-xl px-2.5 py-1.5 text-left text-sm font-semibold text-on-sun transition hover:bg-sun-soft focus-visible:outline-2 focus-visible:outline-focus">
                <span>粘贴到此池</span>
                <span className="text-[11px] font-normal text-muted">Ctrl+V</span>
              </button>
            )}

            <button type="button" role="menuitem" onClick={() => { void convertTaskToNote(menu.task); }}
              className="w-full rounded-xl px-2.5 py-1.5 text-left text-sm font-semibold text-ink transition hover:bg-sun-soft focus-visible:outline-2 focus-visible:outline-focus">
              {content.convertTaskMenuLabel}
            </button>
            <button type="button" role="menuitem" onClick={() => { void archiveTask(menu.task); }}
              className="w-full rounded-xl px-2.5 py-1.5 text-left text-sm font-semibold text-ink transition hover:bg-sun-soft focus-visible:outline-2 focus-visible:outline-focus">
              {content.archiveMenuLabel}
            </button>

            <div role="separator" className="my-1 border-t border-line" />

            <button type="button" role="menuitem" onClick={() => { void trashTask(menu.task); }}
              className="w-full rounded-xl px-2.5 py-1.5 text-left text-sm font-semibold text-error transition hover:bg-[#FDECEE] focus-visible:outline-2 focus-visible:outline-error">
              {content.trashMenuLabel}
            </button>
          </div>
        </>
      )}
    </main>
    </StudyTimerProvider>
  );
}
