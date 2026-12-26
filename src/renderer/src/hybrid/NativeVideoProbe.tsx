import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { TitleBar } from '../components/Layout/TitleBar';
import { invoke, isWindowHidden } from './platform';
import { decodeProbeFrame } from './frame';

interface VideoContext {
  generation: number;
  width: number;
  height: number;
}

export function NativeVideoProbe() {
  const { t } = useTranslation();
  const canvases = useRef<Array<HTMLCanvasElement | null>>([]);
  const [running, setRunning] = useState(false);
  const [frames, setFrames] = useState(0);
  const [error, setError] = useState(false);
  const [resolution, setResolution] = useState('640x360');

  useEffect(() => {
    if (!running) return;
    let disposed = false;
    let scheduled = 0;
    let context: VideoContext | null = null;
    let lastPaint = 0;
    let painted = 0;
    let lastCounter = 0;
    const clear = () => {
      for (const canvas of canvases.current) {
        if (canvas) canvas.getContext('2d')?.clearRect(0, 0, canvas.width, canvas.height);
      }
    };
    const tick = async (now: number) => {
      if (disposed || !context) return;
      if (isWindowHidden() || now - lastPaint < 1000 / 30) {
        scheduled = requestAnimationFrame(tick);
        return;
      }
      lastPaint = now;
      const current = context;
      try {
        await Promise.all([0, 1, 2].map(async stream => {
          const buffer = await invoke<ArrayBuffer>('probe_frame', { request: { generation: current.generation, stream } });
          if (disposed || context !== current) return;
          const frame = decodeProbeFrame(buffer, current.generation, stream);
          const canvas = canvases.current[stream];
          if (!canvas) return;
          if (canvas.width !== frame.width) canvas.width = frame.width;
          if (canvas.height !== frame.height) canvas.height = frame.height;
          canvas.getContext('2d')?.putImageData(new ImageData(frame.rgba, frame.width, frame.height), 0, 0);
          painted++;
        }));
        if (disposed) return;
        if (now - lastCounter >= 500) {
          lastCounter = now;
          setFrames(painted);
        }
        scheduled = requestAnimationFrame(tick);
      } catch {
        if (!disposed) { setError(true); setRunning(false); }
      }
    };
    const [width, height] = resolution.split('x').map(Number);
    void invoke<VideoContext>('probe_start', { width, height }).then(value => {
      if (disposed) { void invoke('probe_stop', { generation: value.generation }).catch(() => undefined); return; }
      context = value;
      setFrames(0);
      setError(false);
      scheduled = requestAnimationFrame(tick);
    }).catch(() => { if (!disposed) { setError(true); setRunning(false); } });
    return () => {
      disposed = true;
      cancelAnimationFrame(scheduled);
      const previous = context;
      context = null;
      clear();
      if (previous) void invoke('probe_stop', { generation: previous.generation }).catch(() => undefined);
    };
  }, [running, resolution]);

  return (
    <div className="h-screen flex flex-col bg-appBg text-textMain">
      <TitleBar />
      <main className="flex-1 p-8 flex flex-col gap-8">
        <h1 className="text-xl font-bold">{t('hybridPrototype.video')}</h1>
        <p className="text-textMuted">{t('hybridPrototype.videoNote')}</p>
        <div className="grid grid-cols-3 gap-4">
          {[0, 1, 2].map(stream => <canvas key={stream} ref={element => { canvases.current[stream] = element; }} data-probe-stream={stream} className="w-full aspect-video rounded-3xl bg-black" />)}
        </div>
        <div className="flex items-center gap-4">
          <select className="glass-field rounded-xl p-3" value={resolution} onChange={event => setResolution(event.target.value)} aria-label={t('hybridPrototype.video')}>
            {['640x360', '1280x720', '1920x1080'].map(size => <option key={size}>{size}</option>)}
          </select>
          <button className="bg-primary rounded-xl px-4 py-3 font-bold" onClick={() => setRunning(value => !value)}>{t(running ? 'hybridPrototype.stop' : 'hybridPrototype.start')}</button>
          <span data-probe-frames={frames}>{t('hybridPrototype.frames')}: {frames}</span>
          {error && <span role="alert" className="text-danger">{t('hybridPrototype.error')}</span>}
        </div>
      </main>
    </div>
  );
}
