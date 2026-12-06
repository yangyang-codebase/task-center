import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from 'react';
import type { PoolId, Task } from '../../shared/types';

/** Drop targets are declared in the DOM as `data-drop="..."`; the hook only reads them. */
export type DropTarget =
  | { kind: 'pool'; pool: PoolId }
  | { kind: 'day'; date: string }
  | { kind: 'weekday'; date: string }
  | { kind: 'drawer' };

/** Extra context for a drag that starts from an existing schedule block. */
export type DragMeta = { blockId?: string };

export function dropValue(target: DropTarget): string {
  if (target.kind === 'pool') return `pool:${target.pool}`;
  if (target.kind === 'day') return `day:${target.date}`;
  if (target.kind === 'drawer') return 'drawer:week';
  return `weekday:${target.date}`;
}

function parseDrop(value: string | null): DropTarget | null {
  if (!value) return null;
  if (value.startsWith('pool:')) {
    const pool = value.slice(5);
    if (pool === 'todo' || pool === 'today' || pool === 'must') return { kind: 'pool', pool };
  }
  if (value === 'drawer:week') return { kind: 'drawer' };
  if (value.startsWith('day:')) return { kind: 'day', date: value.slice(4) };
  if (value.startsWith('weekday:')) return { kind: 'weekday', date: value.slice(8) };
  return null;
}

type DragState = {
  task: Task;
  pointerId: number;
  startX: number;
  startY: number;
  active: boolean;
  target: string | null;
  meta: DragMeta | null;
};

/**
 * One pointer-driven drag engine for both new views. It reuses the board's
 * existing move/create commands through `onDrop`; no HTML5 drag events, no
 * second state store and no changes to the task backend.
 */
export function useTaskDrag(options: {
  disabled?: boolean;
  onDrop: (task: Task, target: DropTarget, point: { x: number; y: number }, meta: DragMeta | null) => void;
}) {
  const [dragging, setDragging] = useState<Task | null>(null);
  const [pointer, setPointer] = useState<{ x: number; y: number } | null>(null);
  const [target, setTarget] = useState<string | null>(null);
  const [meta, setMeta] = useState<DragMeta | null>(null);
  const dragRef = useRef<DragState | null>(null);
  const suppressClickRef = useRef(false);
  const onDropRef = useRef(options.onDrop);
  const disabledRef = useRef(options.disabled);
  onDropRef.current = options.onDrop;
  disabledRef.current = options.disabled;

  function cancel() {
    dragRef.current = null;
    setDragging(null);
    setPointer(null);
    setTarget(null);
    setMeta(null);
  }

  useEffect(() => {
    const onCancel = () => cancel();
    window.addEventListener('task-center:cancel-drag', onCancel);
    window.addEventListener('blur', onCancel);
    return () => {
      window.removeEventListener('task-center:cancel-drag', onCancel);
      window.removeEventListener('blur', onCancel);
    };
  }, []);

  function begin(event: ReactPointerEvent<HTMLElement>, task: Task, meta: DragMeta | null = null) {
    if (disabledRef.current || event.button !== 0 || dragRef.current) return;
    dragRef.current = {
      task, pointerId: event.pointerId, startX: event.clientX, startY: event.clientY,
      active: false, target: null, meta,
    };
    try { event.currentTarget.setPointerCapture(event.pointerId); } catch { /* capture is best effort */ }
  }

  function move(event: ReactPointerEvent<HTMLElement>) {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    if (!drag.active) {
      if (Math.abs(event.clientX - drag.startX) < 5 && Math.abs(event.clientY - drag.startY) < 5) return;
      drag.active = true;
      setDragging(drag.task);
      setMeta(drag.meta);
    }
    const element = document.elementFromPoint(event.clientX, event.clientY);
    const found = element?.closest('[data-drop]')?.getAttribute('data-drop') ?? null;
    drag.target = found;
    setTarget(found);
    setPointer({ x: event.clientX, y: event.clientY });
  }

  function end(event: ReactPointerEvent<HTMLElement>) {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    dragRef.current = null;
    try {
      if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId);
    } catch { /* capture is best effort */ }
    setDragging(null);
    setPointer(null);
    setTarget(null);
    setMeta(null);
    if (!drag.active) return;
    suppressClickRef.current = true;
    window.setTimeout(() => { suppressClickRef.current = false; }, 0);
    const parsed = parseDrop(drag.target);
    if (parsed) onDropRef.current(drag.task, parsed, { x: event.clientX, y: event.clientY }, drag.meta);
  }

  /** Drag ends with a trailing click on the source card; consume it once. */
  function shouldSuppressClick(): boolean {
    const value = suppressClickRef.current;
    suppressClickRef.current = false;
    return value;
  }

  return { dragging, pointer, target, meta, begin, move, end, cancel, shouldSuppressClick };
}

export type TaskDrag = ReturnType<typeof useTaskDrag>;

/** Fixed ghost shown while a card is being dragged. */
export function DragGhost({ dragging, pointer, label }: {
  dragging: Task | null;
  pointer: { x: number; y: number } | null;
  label: string;
}) {
  if (!dragging || !pointer) return null;
  return (
    <div aria-hidden="true" className="pointer-events-none fixed z-50 max-w-60 rounded-2xl border border-sun bg-surface px-3 py-2 text-xs font-semibold text-ink shadow-card"
      style={{ left: Math.min(pointer.x + 16, window.innerWidth - 220), top: pointer.y + 18 }}>
      <span className="text-on-sun">{label}</span>{dragging.title}
    </div>
  );
}
