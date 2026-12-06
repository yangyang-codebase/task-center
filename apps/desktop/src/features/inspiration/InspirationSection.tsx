import { content } from '../../content';
import { Icon } from '../../shared/Icons';
import type { BoardMessage, Note, Task } from '../../shared/types';
import { ConvertedRecords } from './ConvertedRecords';
import { NoteCard } from './NoteCard';
import { NoteComposer } from './NoteComposer';

export type InspirationSectionProps = {
  notes: Note[];
  notesLoading: boolean;
  notesError: string;
  noteTitle: string;
  noteBody: string;
  busy: boolean;
  convertingNoteId: string;
  deletingNoteId: string;
  disabled: boolean;
  message: BoardMessage | null;
  converted: Task[];
  convertedLoading: boolean;
  convertedError: string;
  onNoteTitleChange: (value: string) => void;
  onNoteBodyChange: (value: string) => void;
  onCreateNote: () => void;
  onConvertNote: (note: Note) => void;
  onDeleteNote: (note: Note) => void;
  onRetryNotes: () => void;
  onRetryConverted: () => void;
};

/**
 * 「灵光一现」独立区块：便签记录、转为待办和只读转换记录。
 * 它位于三池网格之外，不参与池列宽，也不接收任务拖放。
 */
export function InspirationSection({
  notes, notesLoading, notesError, noteTitle, noteBody, busy, convertingNoteId, deletingNoteId, disabled, message,
  converted, convertedLoading, convertedError,
  onNoteTitleChange, onNoteBodyChange, onCreateNote, onConvertNote, onDeleteNote, onRetryNotes, onRetryConverted,
}: InspirationSectionProps) {
  return (
    <section aria-label={content.inspirationTitle}
      className="rounded-[20px] border border-line bg-surface p-4 shadow-[var(--shadow-s1)] sm:p-5">
      <div className="flex items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-3">
          <span className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-sun-soft text-on-sun" aria-hidden="true"><Icon name="inspiration" size={18} /></span>
          <p className="min-w-0 text-sm leading-6 text-secondary">{content.inspirationSubtitle}</p>
        </div>
        <span className="shrink-0 rounded-full bg-sun-soft px-2.5 py-1 text-xs font-semibold tabular-nums text-on-sun sm:text-sm">
          {notes.length}{content.inspirationCountUnit}
        </span>
      </div>

      <div role="status" aria-live="polite" className="mt-3 min-h-5 text-sm leading-6">
        {message && (message.tone === 'error' ? (
          <p role="alert" className="text-error">{message.text}{message.hint && <span className="ml-2 font-normal text-muted">{message.hint}</span>}</p>
        ) : (
          <p className="text-success">{message.text}</p>
        ))}
      </div>

      <div className="mt-3 grid min-w-0 gap-5 min-[900px]:grid-cols-[minmax(0,1.4fr)_minmax(0,1fr)]">
        <div className="min-w-0">
          <NoteComposer title={noteTitle} body={noteBody} busy={busy} loading={notesLoading} disabled={disabled}
            onTitleChange={onNoteTitleChange} onBodyChange={onNoteBodyChange} onSubmit={onCreateNote} />

          <div className="mt-3 min-w-0">
            {notesError && (
              <div role="alert" className="mb-3 rounded-2xl border border-line bg-canvas px-3 py-2 text-sm text-error">
                <p>{content.noteLoadError}{notesError}</p>
                <button type="button" onClick={onRetryNotes} disabled={busy} className="mt-1 font-semibold underline disabled:opacity-50">
                  {content.inspirationRetry}
                </button>
              </div>
            )}
            {notesLoading && notes.length === 0 ? (
              <p className="py-6 text-center text-sm text-muted">{content.noteLoading}</p>
            ) : notes.length === 0 ? (
              notesError ? null : (
                <div className="rounded-2xl border border-dashed border-line bg-canvas px-4 py-6 text-center">
                  <span className="mx-auto flex size-10 items-center justify-center rounded-xl bg-sun-soft text-on-sun" aria-hidden="true"><Icon name="sparkle" size={18} /></span>
                  <p className="mt-2 text-sm font-semibold">{content.noteEmptyTitle}</p>
                  <p className="mt-1 text-xs text-muted">{content.noteEmptyHint}</p>
                </div>
              )
            ) : (
              <ul aria-label={content.inspirationNotesLabel} className="space-y-2">
                {notes.map((note) => (
                  <NoteCard key={note.id} note={note} busy={busy} disabled={disabled}
                    converting={convertingNoteId === note.id} deleting={deletingNoteId === note.id}
                    onConvert={onConvertNote} onDelete={onDeleteNote} />
                ))}
              </ul>
            )}
          </div>
        </div>

        <div className="min-w-0 border-t border-line pt-4 min-[900px]:border-l min-[900px]:border-t-0 min-[900px]:pl-5 min-[900px]:pt-0">
          <ConvertedRecords records={converted} loading={convertedLoading} error={convertedError}
            onRetry={onRetryConverted} />
        </div>
      </div>
    </section>
  );
}
