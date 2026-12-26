import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { useTranslation } from 'react-i18next';
import { useAppStore } from '../store/useAppStore';
import { currentStreamSession, nativePickerClient, resyncNativeStreamConnection, subscribeStreamAdapter } from './stream-adapter';
import { isWindowHidden, subscribeWindowVisibility } from './platform';
import { StreamPickerPresentation } from './stream-picker-presentation';
import type { PickerSource, StreamPickerClient } from './stream-picker';

export interface NativePickerSource {
  id: string;
  name: string;
  thumbnail: string;
  appIcon: null;
  nativePicker: StreamPickerClient;
}

const MAX_CLAIM_ATTEMPTS = 40;
const SESSION_WAIT_TIMEOUT_MS = 6000;
const STALE_RETRY_DELAY_MS = 250;

export function useNativePickerPresentation(kind: PickerSource['kind'], selectedSourceId: string | null = null) {
  const channel = useAppStore(state => state.currentChannelId);
  const call = useAppStore(state => state.currentCallUser?.id);
  const session = useSyncExternalStore(subscribeStreamAdapter, () => {
    const current = currentStreamSession();
    const voice = current?.state()?.context.voice;
    return voice && (channel ? voice.kind === 'channel' && voice.id === channel : voice.kind === 'call' && voice.id === call) ? current : null;
  }, () => null);
  const [sources, setSources] = useState<NativePickerSource[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<unknown>(null);
  const [sessionTimedOut, setSessionTimedOut] = useState(false);
  const presentation = useRef<StreamPickerPresentation | null>(null);
  const activeKind = useRef(kind);
  const requestedKind = useRef(kind);
  const selection = useRef(selectedSourceId);
  activeKind.current = kind;
  selection.current = selectedSourceId;
  const requestSources = (force: boolean) => {
    const owned = presentation.current;
    if (!owned || isWindowHidden()) return;
    requestedKind.current = activeKind.current;
    void owned.change(activeKind.current, force).catch(error => { if (presentation.current === owned) setError(error); });
  };
  const refreshSources = () => {
    if (!session && (channel || call)) {
      setSessionTimedOut(false);
      void resyncNativeStreamConnection().catch(() => undefined);
      return;
    }
    requestSources(true);
  };
  useEffect(() => {
    if (session || (!channel && !call)) {
      setSessionTimedOut(false);
      return;
    }
    setSessionTimedOut(false);
    void resyncNativeStreamConnection().catch(() => undefined);
    const timeout = window.setTimeout(() => { setSessionTimedOut(true); }, SESSION_WAIT_TIMEOUT_MS);
    return () => { window.clearTimeout(timeout); };
  }, [session, channel, call]);
  useEffect(() => {
    setSources([]);
    setLoading(true);
    setError(null);
    if (!session) return;
    let active = true;
    let owned: StreamPickerPresentation | null = null;
    let retry: number | null = null;
    let staleRetry: number | null = null;
    let claimAttempts = 0;
    let staleRetried = false;
    const refresh = () => {
      if (selection.current !== null && requestedKind.current === activeKind.current) return;
      requestSources(false);
    };
    const start = () => {
      retry = null;
      if (!active) return;
      try {
        const created = new StreamPickerPresentation(nativePickerClient(), activeKind.current, state => {
          if (!active) return;
          const code = state.error instanceof Error ? state.error.message : state.error;
          if (code === 'stale-native-stream-context') {
            if (!staleRetried) {
              staleRetried = true;
              void resyncNativeStreamConnection().catch(() => undefined);
              if (staleRetry !== null) window.clearTimeout(staleRetry);
              staleRetry = window.setTimeout(() => {
                staleRetry = null;
                if (active && presentation.current === created) requestSources(true);
              }, STALE_RETRY_DELAY_MS);
              return;
            }
            setSources([]);
            setLoading(false);
            setError(state.error);
            return;
          }
          setSources(state.snapshot?.sources.map(source => ({ id: source.id, name: source.name, thumbnail: '', appIcon: null, nativePicker: created.client })) ?? []);
          setLoading(state.loading);
          setError(state.error);
        });
        owned = created;
        presentation.current = created;
        refreshSources();
      } catch (error) {
        const code = error instanceof Error ? error.message : error;
        if (code === 'native-picker-presentation-unavailable' && claimAttempts < MAX_CLAIM_ATTEMPTS) {
          claimAttempts++;
          retry = window.setTimeout(start, 50);
          return;
        }
        setLoading(false);
        setError(error);
      }
    };
    const timer = window.setInterval(() => { if (owned) refresh(); }, 5000);
    const unlisten = subscribeWindowVisibility(() => { if (owned) refresh(); });
    start();
    return () => {
      active = false;
      window.clearInterval(timer);
      if (retry !== null) window.clearTimeout(retry);
      if (staleRetry !== null) window.clearTimeout(staleRetry);
      unlisten();
      const current = owned;
      if (current) {
        if (presentation.current === current) presentation.current = null;
        void current.close().catch(error => window.dispatchEvent(new CustomEvent('hybrid-stream-error', { detail: error })));
      }
    };
  }, [session]);
  useEffect(() => {
    if (requestedKind.current === kind) return;
    refreshSources();
  }, [kind]);
  if (session) return { sources, loading, error, refreshSources };
  if (sessionTimedOut) return { sources: [], loading: false, error: new Error('native-stream-unavailable'), refreshSources };
  return { sources: [], loading: true, error: null, refreshSources };
}

export function NativePickerSurface({ source }: { source: NativePickerSource }) {
  const { t } = useTranslation();
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    setFailed(false);
    let active = true;
    let pending = false;
    let after = 0;
    const canvas = canvasRef.current;
    if (canvas) { canvas.width = 1; canvas.height = 1; }
    const read = async () => {
      if (!active || pending || isWindowHidden() || after !== 0) return;
      pending = true;
      try {
        const frame = await source.nativePicker.frame(source.id, after);
        if (!active || !frame || isWindowHidden() || !canvas) return;
        const context = canvas.getContext('2d');
        if (!context) throw new Error('native-picker-canvas-unavailable');
        canvas.width = frame.width;
        canvas.height = frame.height;
        context.putImageData(new ImageData(frame.rgba, frame.width, frame.height), 0, 0);
        after = frame.revision;
      } catch (error) {
        if (active) { active = false; setFailed(true); window.dispatchEvent(new CustomEvent('hybrid-stream-error', { detail: error })); }
      } finally { pending = false; }
    };
    void read();
    const timer = window.setInterval(() => { void read(); }, 250);
    return () => { active = false; window.clearInterval(timer); if (canvas) { canvas.width = 1; canvas.height = 1; } };
  }, [source]);
  return <><canvas ref={canvasRef} aria-label={source.name} data-native-picker-source={source.id}
    className="w-full h-full object-cover group-hover:scale-105 transition-transform duration-300" />
    {failed && <span role="alert" className="absolute inset-0 flex items-center justify-center text-textMuted text-[10px]">{t('validation.connectionError')}</span>}</>;
}
