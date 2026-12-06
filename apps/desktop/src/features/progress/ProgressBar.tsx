import { useEffect, useRef } from 'react';
import { content } from '../../content';

/** 指针横坐标换算为 0～100 的整数百分比，轨道外钳制到两端。 */
function progressFromPointer(clientX: number, left: number, width: number): number {
  if (![clientX, left, width].every(Number.isFinite) || width <= 0) return 0;
  return Math.min(100, Math.max(0, Math.round(((clientX - left) / width) * 100)));
}

export type ProgressBarProps = {
  value: number;
  label: string;
  disabled: boolean;
  onPreview: (value: number) => void;
  onCommit: (value: number) => void;
  onCancel: () => void;
};

/** 内联受控进度条：只处理指针和键盘，数值与保存由任务卡负责。 */
export function ProgressBar({ value, label, disabled, onPreview, onCommit, onCancel }: ProgressBarProps) {
  const sliderRef = useRef<HTMLDivElement | null>(null);
  const trackRef = useRef<HTMLSpanElement | null>(null);
  const gestureRef = useRef<{ pointerId: number; lastValue: number } | null>(null);
  const callbacks = useRef({ onPreview, onCommit, onCancel });
  callbacks.current = { onPreview, onCommit, onCancel };

  function cancelGesture() {
    const gesture = gestureRef.current;
    if (!gesture) return;
    gestureRef.current = null;
    const slider = sliderRef.current;
    if (slider?.hasPointerCapture(gesture.pointerId)) slider.releasePointerCapture(gesture.pointerId);
    callbacks.current.onCancel();
  }

  useEffect(() => {
    const handleWindowBlur = () => cancelGesture();
    window.addEventListener('blur', handleWindowBlur);
    return () => {
      window.removeEventListener('blur', handleWindowBlur);
      gestureRef.current = null;
    };
  }, []);

  function previewAt(clientX: number) {
    const gesture = gestureRef.current;
    const bounds = trackRef.current?.getBoundingClientRect();
    if (!gesture || !bounds || bounds.width <= 0) return;
    const next = progressFromPointer(clientX, bounds.left, bounds.width);
    if (next === gesture.lastValue) return;
    gesture.lastValue = next;
    callbacks.current.onPreview(next);
  }

  return (
    <div
      ref={sliderRef}
      role="slider"
      tabIndex={disabled ? -1 : 0}
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={value}
      aria-valuetext={`${value}%`}
      aria-disabled={disabled || undefined}
      title={content.progressHint}
      onPointerDown={(event) => {
        event.stopPropagation();
        if (disabled || event.button !== 0 || !event.isPrimary || gestureRef.current) return;
        event.preventDefault();
        event.currentTarget.focus();
        gestureRef.current = { pointerId: event.pointerId, lastValue: value };
        event.currentTarget.setPointerCapture(event.pointerId);
        previewAt(event.clientX);
      }}
      onPointerMove={(event) => {
        if (gestureRef.current?.pointerId === event.pointerId) previewAt(event.clientX);
      }}
      onPointerUp={(event) => {
        event.stopPropagation();
        const gesture = gestureRef.current;
        if (!gesture || gesture.pointerId !== event.pointerId) return;
        previewAt(event.clientX);
        gestureRef.current = null;
        if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId);
        callbacks.current.onCommit(gesture.lastValue);
      }}
      onPointerCancel={(event) => {
        event.stopPropagation();
        if (gestureRef.current?.pointerId === event.pointerId) cancelGesture();
      }}
      onLostPointerCapture={() => cancelGesture()}
      onBlur={() => cancelGesture()}
      onKeyDown={(event) => {
        if (disabled) return;
        if (event.key === 'Escape' && gestureRef.current) {
          event.preventDefault();
          cancelGesture();
          return;
        }
        if (gestureRef.current) return;
        let next = value;
        if (event.key === 'ArrowRight' || event.key === 'ArrowUp') next = Math.min(100, value + 1);
        else if (event.key === 'ArrowLeft' || event.key === 'ArrowDown') next = Math.max(0, value - 1);
        else if (event.key === 'PageUp') next = Math.min(100, value + 10);
        else if (event.key === 'PageDown') next = Math.max(0, value - 10);
        else if (event.key === 'Home') next = 0;
        else if (event.key === 'End') next = 100;
        else return;
        event.preventDefault();
        event.stopPropagation();
        if (next === value) return;
        callbacks.current.onPreview(next);
        callbacks.current.onCommit(next);
      }}
      className={`relative h-7 min-w-0 flex-1 touch-none select-none rounded-md focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus ${disabled ? 'cursor-default opacity-50' : 'cursor-pointer'}`}
    >
      <span ref={trackRef} aria-hidden="true" className="absolute inset-x-2 top-1/2 block h-1.5 -translate-y-1/2 rounded-full bg-line">
        <span className={`absolute inset-y-0 left-0 block rounded-full ${value === 100 ? 'bg-done' : 'bg-sun'}`} style={{ width: `${value}%` }} />
        <span className={`absolute top-1/2 block size-3.5 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-white shadow ${value === 100 ? 'bg-done' : 'bg-sun'}`} style={{ left: `${value}%` }} />
      </span>
    </div>
  );
}
