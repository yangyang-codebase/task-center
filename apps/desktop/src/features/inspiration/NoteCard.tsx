import { useState } from 'react';
import { content } from '../../content';
import { Icon } from '../../shared/Icons';
import { toneOf } from '../../shared/tones';
import type { Note } from '../../shared/types';
import { formatMoment } from './time';

export type NoteCardProps = {
  note: Note;
  busy: boolean;
  converting: boolean;
  deleting: boolean;
  disabled: boolean;
  onConvert: (note: Note) => void;
  onDelete: (note: Note) => void;
};

/** 一条便签：标题、正文摘要、“转为待办”与二次确认删除；便签本身没有进度，也不可编辑。 */
export function NoteCard({ note, busy, converting, deleting, disabled, onConvert, onDelete }: NoteCardProps) {
  const [confirming, setConfirming] = useState(false);
  const blocked = busy || disabled;
  const tone = toneOf(note.id);
  return (
    <li className="rounded-2xl border p-3.5 shadow-[var(--shadow-s1)] sm:p-4"
      style={{ backgroundColor: tone.bg, borderColor: tone.edge }}
      data-note-card data-note-id={note.id}>
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <p className="break-words text-sm font-semibold text-ink sm:text-base">{note.title}</p>
          {note.body && (
            <p className="mt-1 line-clamp-2 whitespace-pre-wrap break-words text-sm leading-6 text-secondary">{note.body}</p>
          )}
          <p className="mt-2 text-xs tabular-nums text-muted">{content.noteCreatedPrefix}{formatMoment(note.created_at)}</p>
        </div>
        <div className="flex shrink-0 flex-col items-end gap-1.5">
          <button type="button" data-note-convert onClick={() => onConvert(note)} disabled={blocked}
            aria-label={`${content.noteConvertAction}「${note.title}」`}
            className="shrink-0 rounded-xl border border-border-strong bg-surface px-3 py-1.5 text-xs font-semibold text-ink transition hover:border-sun-hover hover:bg-sun-soft focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-50 sm:text-sm">
            {converting ? content.noteConvertPending : content.noteConvertAction}
          </button>
          {confirming ? (
            <div className="flex items-center gap-1.5" data-note-confirm>
              <span className="text-xs text-secondary">{content.noteDeletePrompt}</span>
              <button type="button" data-note-delete-confirm
                onClick={() => { setConfirming(false); onDelete(note); }} disabled={blocked}
                aria-label={`${content.noteDeleteConfirm}「${note.title}」`}
                className="rounded-lg border border-error/40 bg-[#FDECEE] px-2 py-1 text-xs font-semibold text-error transition hover:bg-error hover:text-white focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-error disabled:cursor-not-allowed disabled:opacity-50">
                {content.noteDeleteConfirm}
              </button>
              <button type="button" data-note-delete-cancel onClick={() => setConfirming(false)} disabled={blocked}
                aria-label={`${content.noteDeleteCancel}删除「${note.title}」`}
                className="rounded-lg border border-line bg-surface px-2 py-1 text-xs font-semibold text-secondary transition hover:bg-sunken focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-50">
                {content.noteDeleteCancel}
              </button>
            </div>
          ) : (
            <button type="button" data-note-delete onClick={() => setConfirming(true)} disabled={blocked || deleting}
              aria-label={`${content.noteDeleteAction}「${note.title}」`}
              className="inline-flex items-center gap-1 rounded-lg border border-line bg-surface/85 px-2.5 py-1 text-xs font-semibold text-error/85 transition hover:border-error/40 hover:bg-[#FDECEE] hover:text-error focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-error disabled:cursor-not-allowed disabled:opacity-50">
              <Icon name="trashAction" size={13} />
              <span>{deleting ? content.noteDeletePending : content.noteDeleteAction}</span>
            </button>
          )}
        </div>
      </div>
    </li>
  );
}
