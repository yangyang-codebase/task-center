import { useState, type FormEvent } from 'react';
import { content } from '../../content';
import { Icon } from '../../shared/Icons';
import type { ReminderMode, Task } from '../../shared/types';

export type TaskFormProps = {
  selected: Task | null;
  title: string;
  description: string;
  /** F11b: `YYYY-MM-DD`, or `''` for no deadline. */
  deadline: string;
  /** F11: the editor's A/B/C draft; a task without a stored row is `C`. */
  reminderMode: ReminderMode;
  busy: boolean;
  pending: boolean;
  stale: boolean;
  dirty: boolean;
  locked: boolean;
  loading: boolean;
  loadError: boolean;
  error: string;
  notice: string;
  onTitleChange: (value: string) => void;
  onDescriptionChange: (value: string) => void;
  onDeadlineChange: (value: string) => void;
  onClearDeadline: () => void;
  onReminderModeChange: (value: ReminderMode) => void;
  onCancel?: () => void;
  onSubmit: (event: FormEvent<HTMLFormElement>) => void;
  onCheckPending: () => void;
  onLoadLatest: () => void;
};

const fieldClass = 'mt-1.5 w-full rounded-xl border border-line bg-canvas px-3.5 py-2.5 text-sm text-ink outline-none transition focus:border-focus focus:bg-surface focus:ring-2 focus:ring-sun-soft disabled:opacity-60';

/** 新建／编辑表单与保存状态区；选中与否由外壳状态决定。 */
export function TaskForm({
  selected, title, description, deadline, reminderMode, busy, pending, stale, dirty, locked, loading, loadError, error, notice,
  onTitleChange, onDescriptionChange, onDeadlineChange, onClearDeadline, onReminderModeChange,
  onCancel, onSubmit, onCheckPending, onLoadLatest,
}: TaskFormProps) {
  const [showReminderHint, setShowReminderHint] = useState(false);

  return (
    <section className="bg-surface p-5 sm:p-6">
      <h2 className="text-lg font-semibold text-ink">
        {selected ? (selected.pool === 'todo' ? content.editTitle : content.editTaskTitle) : content.createTitle}
      </h2>
      <p className="mt-1 text-xs leading-5 text-muted">{selected ? content.editSubtitle : content.createSubtitle}</p>
      <form onSubmit={onSubmit} className="mt-4 space-y-3.5">
        <div>
          <label htmlFor="task-title" className="text-sm font-semibold text-ink">{content.titleLabel}</label>
          <input id="task-title" aria-required="true" value={title} disabled={locked || loading || !!loadError}
            onChange={(event) => onTitleChange(event.target.value)} placeholder={content.titlePlaceholder}
            className={fieldClass} />
        </div>
        <div>
          <label htmlFor="task-description" className="text-sm font-semibold text-ink">
            {content.descriptionLabel} <span className="font-normal text-muted">· {content.descriptionOptional}</span>
          </label>
          <textarea id="task-description" rows={3} value={description} disabled={locked || loading || !!loadError}
            onChange={(event) => onDescriptionChange(event.target.value)} placeholder={content.descriptionPlaceholder}
            className={`${fieldClass} resize-y leading-6`} />
        </div>

        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <div>
            <label htmlFor="task-deadline" className="text-sm font-semibold text-ink">
              {content.deadlineLabel} <span className="font-normal text-muted">· {content.deadlineOptional}</span>
            </label>
            <div className="mt-1.5 flex items-center gap-1.5">
              <input id="task-deadline" type="date" value={deadline} disabled={locked || loading || !!loadError}
                aria-describedby="task-deadline-hint" onChange={(event) => onDeadlineChange(event.target.value)}
                className="min-w-0 flex-1 rounded-xl border border-line bg-canvas px-3 py-2 text-sm text-ink outline-none transition focus:border-focus focus:bg-surface focus:ring-2 focus:ring-sun-soft disabled:opacity-60" />
              <button id="task-deadline-clear" type="button" onClick={onClearDeadline} disabled={locked || loading || !!loadError}
                className="shrink-0 rounded-xl border border-line bg-surface px-2.5 py-2 text-xs font-semibold text-secondary transition hover:border-sun-hover hover:bg-sun-soft focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-50">
                {content.deadlineClear}
              </button>
            </div>
            <p id="task-deadline-hint" className="mt-1 text-[11px] leading-4 text-muted">{content.deadlineHint}</p>
          </div>

          <div>
            <div className="flex items-center justify-between gap-2">
              <label htmlFor="task-reminder-mode" className="text-sm font-semibold text-ink">{content.reminderLabel}</label>
              <button type="button" onClick={() => setShowReminderHint((value) => !value)}
                aria-expanded={showReminderHint} aria-label={content.reminderHelp} title={content.reminderHelp}
                className="inline-flex size-6 items-center justify-center rounded-lg text-muted transition hover:bg-sunken hover:text-ink">
                <Icon name="info" size={14} />
              </button>
            </div>
            <select id="task-reminder-mode" value={reminderMode} disabled={locked || loading || !!loadError}
              aria-describedby="task-reminder-mode-hint" onChange={(event) => onReminderModeChange(event.target.value as ReminderMode)}
              className="mt-1.5 w-full rounded-xl border border-line bg-canvas px-3 py-2 text-sm text-ink outline-none transition focus:border-focus focus:bg-surface focus:ring-2 focus:ring-sun-soft disabled:opacity-60">
              {content.reminderModes.map((option) => (
                <option key={option.mode} value={option.mode}>{option.label}</option>
              ))}
            </select>
            <p id="task-reminder-mode-hint"
              className={showReminderHint ? 'mt-1.5 rounded-lg bg-sunken px-2.5 py-1.5 text-[11px] leading-4 text-secondary' : 'sr-only'}>
              {content.reminderHint}
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-end gap-2 pt-2">
          {onCancel && (
            <button type="button" onClick={onCancel} disabled={locked}
              className="rounded-xl border border-border-strong bg-surface px-4 py-2 text-sm font-semibold text-secondary transition hover:bg-sunken hover:text-ink disabled:cursor-not-allowed disabled:opacity-50">
              {content.scheduleCancel}
            </button>
          )}
          <button type="submit" disabled={locked || stale || loading || !!loadError}
            className="btn-sun px-5 py-2 text-sm">
            {busy ? content.saving : selected ? content.editSubmit : content.createSubmit}
          </button>
        </div>
      </form>
      <div role="status" aria-live="polite" className="mt-3 min-h-5 text-xs leading-5">
        {error ? <p className="text-error">{error}</p> : notice ? <p className="text-success">{notice}</p> : dirty ? <p className="text-muted">{content.unsaved}</p> : null}
        {pending && <div className="mt-1.5"><p className="text-muted">{content.pendingResult}</p><button type="button" onClick={onCheckPending} disabled={busy} className="mt-1 font-semibold text-on-sun underline">{content.checkResult}</button></div>}
        {stale && <button type="button" onClick={onLoadLatest} disabled={busy} className="mt-1 text-left font-semibold text-on-sun underline">{content.loadLatest}</button>}
      </div>
    </section>
  );
}
