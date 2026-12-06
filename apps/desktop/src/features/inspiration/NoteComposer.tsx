import type { FormEvent, KeyboardEvent } from 'react';
import { content } from '../../content';

export type NoteComposerProps = {
  title: string;
  body: string;
  busy: boolean;
  loading: boolean;
  disabled: boolean;
  onTitleChange: (value: string) => void;
  onBodyChange: (value: string) => void;
  onSubmit: () => void;
};

/** 最小记录入口：标题必填、正文可选；空白标题不提交，支持标题输入框回车快记。 */
export function NoteComposer({
  title, body, busy, loading, disabled, onTitleChange, onBodyChange, onSubmit,
}: NoteComposerProps) {
  const blocked = busy || loading || disabled;
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (blocked || !title.trim()) return;
    onSubmit();
  }

  function handleKeyDown(event: KeyboardEvent<HTMLInputElement | HTMLTextAreaElement>) {
    if (event.key === 'Enter' && !event.nativeEvent.isComposing && !event.shiftKey) {
      event.preventDefault();
      if (!blocked && title.trim()) onSubmit();
    }
  }

  return (
    <form onSubmit={submit} className="rounded-2xl border border-line bg-sidebar p-3.5 sm:p-4">
      <div>
        <label htmlFor="note-title" className="text-sm font-semibold text-ink">
          {content.noteTitleLabel} <span className="font-normal text-muted">· {content.noteRequired}</span>
        </label>
        <input id="note-title" aria-required="true" value={title} disabled={blocked}
          onChange={(event) => onTitleChange(event.target.value)}
          onKeyDown={handleKeyDown}
          placeholder={content.noteTitlePlaceholder}
          className="mt-1.5 w-full rounded-xl border border-line bg-surface px-3.5 py-2.5 text-sm text-ink outline-none transition focus:border-focus focus:ring-2 focus:ring-sun-soft disabled:opacity-60" />
      </div>
      <div className="mt-3">
        <label htmlFor="note-body" className="text-sm font-semibold text-ink">
          {content.noteBodyLabel} <span className="font-normal text-muted">· {content.noteBodyOptional}</span>
        </label>
        <textarea id="note-body" rows={2} value={body} disabled={blocked}
          onChange={(event) => onBodyChange(event.target.value)}
          onKeyDown={handleKeyDown}
          placeholder={content.noteBodyPlaceholder}
          className="mt-1.5 w-full resize-y rounded-xl border border-line bg-surface px-3.5 py-2 text-sm leading-6 text-ink outline-none transition focus:border-focus focus:ring-2 focus:ring-sun-soft disabled:opacity-60" />
      </div>
      <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
        <span className="text-[11px] text-muted">Enter 收进灵感 · Shift+Enter 正文换行</span>
        <button type="submit" disabled={blocked || !title.trim()}
          className="btn-sun px-4 py-2 text-sm">
          {busy ? content.noteCreating : content.noteCreateAction}
        </button>
      </div>
    </form>
  );
}
