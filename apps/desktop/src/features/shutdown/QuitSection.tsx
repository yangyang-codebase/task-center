import { useEffect, useRef } from 'react';
import { content } from '../../content';
import { Icon } from '../../shared/Icons';

export type QuitSectionProps = {
  disabled: boolean;
  confirming: boolean;
  busy: boolean;
  error: string;
  onBegin: () => void;
  onConfirm: () => void;
  onCancel: () => void;
};

const dangerOutlineButtonClass = 'shrink-0 rounded-xl border border-error/45 bg-surface px-4 py-2 text-sm font-semibold text-error transition hover:bg-[#FDECEE] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-error disabled:cursor-not-allowed disabled:opacity-50';
const confirmButtonClass = 'rounded-xl bg-error px-4 py-2 text-sm font-semibold text-white transition hover:opacity-90 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-error disabled:cursor-not-allowed disabled:opacity-50';
const secondaryButtonClass = 'rounded-xl border border-border-strong bg-surface px-4 py-2 text-sm font-semibold text-secondary transition hover:bg-sunken hover:text-ink focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-50';

/**
 * F8「应用控制」设置区：危险区单行卡片，保留模态焦点圈与 Esc/遮罩规则。
 */
export function QuitSection({
  disabled, confirming, busy, error, onBegin, onConfirm, onCancel,
}: QuitSectionProps) {
  const triggerRef = useRef<HTMLButtonElement>(null);
  const confirmRef = useRef<HTMLButtonElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  const wasConfirming = useRef(false);
  const onCancelRef = useRef(onCancel);
  onCancelRef.current = onCancel;

  useEffect(() => {
    if (!confirming) return;
    const enabled = () => [confirmRef.current, cancelRef.current].filter(
      (node): node is HTMLButtonElement => node !== null && !node.disabled,
    );
    if (enabled().length > 0) {
      cancelRef.current?.focus();
    } else {
      dialogRef.current?.focus();
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        onCancelRef.current();
        return;
      }
      if (event.key !== 'Tab') return;
      const buttons = enabled();
      if (buttons.length === 0) {
        event.preventDefault();
        dialogRef.current?.focus();
        return;
      }
      const first = buttons[0];
      const last = buttons[buttons.length - 1];
      const active = document.activeElement;
      const inside = active instanceof HTMLElement && buttons.includes(active as HTMLButtonElement);
      if (event.shiftKey && (!inside || active === first)) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && (!inside || active === last)) {
        event.preventDefault();
        first.focus();
      }
    };
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, [confirming, busy]);

  useEffect(() => {
    if (wasConfirming.current && !confirming) triggerRef.current?.focus();
    wasConfirming.current = confirming;
  }, [confirming]);

  return (
    <section id="settings-quit" aria-label={content.appControlTitle}
      className="mt-5 scroll-mt-14 rounded-[20px] border border-error/25 bg-surface p-4 shadow-[var(--shadow-s1)] sm:p-5">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div className="flex min-w-0 items-start gap-3">
          <span className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-[#FDECEE] text-error" aria-hidden="true"><Icon name="power" size={18} /></span>
          <div className="min-w-0">
            <h2 className="text-lg font-semibold text-ink">{content.appControlTitle}</h2>
            <p className="mt-0.5 text-sm text-secondary">{content.appControlSubtitle}</p>
          </div>
        </div>

        <button ref={triggerRef} type="button" onClick={onBegin} disabled={disabled || busy || confirming} className={dangerOutlineButtonClass}>
          {busy ? content.quitPending : content.quitAction}
        </button>
      </div>

      <div role="status" aria-live="polite" className="min-h-0 text-sm leading-6">
        {!confirming && error && <p role="alert" className="mt-2 break-words text-error">{error}</p>}
      </div>

      {confirming && (
        <div
          role="presentation"
          className="fixed inset-0 z-50 flex items-end justify-center bg-ink/30 p-4 sm:items-center"
          // 遮罩用 click 关闭；mousedown 阻止默认行为，避免浏览器把焦点甩到 body。
          onMouseDown={(event) => {
            if (event.target === event.currentTarget) event.preventDefault();
          }}
          onClick={(event) => {
            if (event.target === event.currentTarget) onCancelRef.current();
          }}
        >
          <div
            ref={dialogRef}
            role="dialog"
            aria-modal="true"
            aria-labelledby="quit-confirm-title"
            aria-describedby="quit-confirm-warning"
            tabIndex={-1}
            className="w-full max-w-[520px] rounded-2xl border border-line bg-surface p-5 shadow-[var(--shadow-s3)] outline-none"
            onClick={(event) => event.stopPropagation()}
          >
            <p id="quit-confirm-title" className="text-base font-semibold text-error">{content.quitConfirmTitle}</p>
            <p id="quit-confirm-warning" className="mt-1.5 text-sm leading-6 text-secondary">{content.quitConfirmWarning}</p>
            {error && (
              <p role="alert" className="mt-2 break-words rounded-xl bg-[#FDECEE] px-3 py-2 text-sm text-error">{error}</p>
            )}
            <div className="mt-4 flex flex-wrap justify-end gap-2">
              <button ref={cancelRef} type="button" onClick={onCancel} disabled={busy} className={secondaryButtonClass}>
                {content.quitCancelAction}
              </button>
              <button ref={confirmRef} type="button" onClick={onConfirm} disabled={busy} className={confirmButtonClass}>
                {busy ? content.quitPending : content.quitConfirmAction}
              </button>
            </div>
          </div>
        </div>
      )}
    </section>
  );
}
