import { useEffect, useRef } from 'react';
import { ProbeSession } from './probe-session';
import { invoke, isWindowHidden } from './platform';

export const layoutProbe = new ProbeSession({
  invoke,
  schedule: callback => requestAnimationFrame(callback),
  cancel: handle => cancelAnimationFrame(handle),
  hidden: isWindowHidden,
  failure: error => window.dispatchEvent(new CustomEvent('hybrid-layout-probe-error', { detail: error }))
});

export const layoutStreamOwners = ['prototype-video-0', 'prototype-video-1', 'prototype-video-2'] as const;

export function hasNativeProbeStream(userId: string): boolean {
  return layoutStreamOwners.some(owner => owner === userId);
}

export function NativeProbeSurface({ userId, thumbnail = false, onReady, onRatioChange }: {
  userId: string;
  thumbnail?: boolean;
  onReady: (ready: boolean) => void;
  onRatioChange?: (ratio: number) => void;
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const callbacks = useRef({ onReady, onRatioChange });
  callbacks.current = { onReady, onRatioChange };
  useEffect(() => {
    const stream = layoutStreamOwners.findIndex(owner => owner === userId);
    if (stream < 0) return;
    let ready = false;
    let ratio: number | null = null;
    return layoutProbe.subscribe(stream, !thumbnail, frame => {
      const canvas = canvasRef.current;
      if (!canvas) return;
      if (!frame) {
        canvas.getContext('2d')?.clearRect(0, 0, canvas.width, canvas.height);
        ready = false;
        ratio = null;
        callbacks.current.onReady(false);
        return;
      }
      if (canvas.width !== frame.width) canvas.width = frame.width;
      if (canvas.height !== frame.height) canvas.height = frame.height;
      const context = canvas.getContext('2d');
      if (!context) throw new Error('native-probe-canvas-unavailable');
      context.putImageData(new ImageData(frame.rgba, frame.width, frame.height), 0, 0);
      const nextRatio = frame.width / frame.height;
      if (ratio !== nextRatio) {
        ratio = nextRatio;
        callbacks.current.onRatioChange?.(nextRatio);
      }
      if (!ready) {
        ready = true;
        callbacks.current.onReady(true);
      }
    });
  }, [userId, thumbnail]);
  return <canvas ref={canvasRef} data-native-probe-owner={userId} data-native-probe-mode={thumbnail ? 'thumbnail' : 'live'} className={thumbnail ? 'w-full h-full object-cover filter blur-[4px] scale-[1.05] transition-all duration-500' : 'w-full h-full object-contain'} style={thumbnail ? undefined : { transform: 'translateZ(0)', willChange: 'transform' }} />;
}
