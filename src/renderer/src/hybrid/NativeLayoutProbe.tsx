import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import i18n from '../i18n';
import { useAppStore, type User } from '../store/useAppStore';
import { layoutProbe, layoutStreamOwners } from './NativeProbeSurface';
import { subscribeWindowVisibility } from './platform';

export type ProbeLayout = 'channel' | 'call' | 'stopped';

export function setProbeLayout(layout: ProbeLayout): void {
  const owner = useAppStore.getState().currentUser;
  if (!owner) throw new Error('probe-owner-unavailable');
  const users: User[] = layoutStreamOwners.map((id, index) => ({
    ...owner,
    id,
    username: `prototype_video_${index}`,
    displayName: i18n.t('hybridPrototype.streamOwner', { number: index + 1 }),
    avatarColor: ['#3b566e', '#77513e', '#586d48'][index],
    isStreaming: true,
    streamQuality: 'high',
    allowRemoteControl: false
  }));
  useAppStore.setState({
    currentChannelId: layout === 'channel' ? 'prototype-channel' : null,
    voiceUsers: layout === 'channel' ? [owner, ...users] : [],
    channelUsersMap: layout === 'channel' ? { 'prototype-channel': [owner, ...users] } : {},
    currentCallUser: layout === 'call' ? users[0] : null,
    callStatus: 'idle',
    activeStreamId: null,
    isStreamFullscreen: false,
    remoteVideoStreams: {},
    isRemoteControlling: false,
    isHostActive: false
  });
}

export function NativeLayoutProbe() {
  const { t } = useTranslation();
  const [layout, setLayout] = useState<ProbeLayout>('channel');
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState(false);
  const [resolution, setResolution] = useState('640x360');
  const alive = useRef(false);
  useEffect(() => {
    let disposed = false;
    alive.current = true;
    const unsubscribe = subscribeWindowVisibility(() => layoutProbe.wake());
    const onError = () => { if (!disposed) setError(true); };
    window.addEventListener('hybrid-layout-probe-error', onError);
    void layoutProbe.start(640, 360).then(() => {
      if (!disposed) setBusy(false);
    }).catch(onError).finally(() => { if (!disposed) setBusy(false); });
    return () => {
      disposed = true;
      alive.current = false;
      unsubscribe();
      window.removeEventListener('hybrid-layout-probe-error', onError);
      void layoutProbe.stop().catch(() => undefined);
    };
  }, []);

  const change = async (next: ProbeLayout, size = resolution) => {
    if (busy) return;
    setBusy(true);
    setError(false);
    try {
      await layoutProbe.stop();
      if (!alive.current) return;
      setProbeLayout(next);
      setLayout(next);
      setResolution(size);
      if (next !== 'stopped') {
        const [width, height] = size.split('x').map(Number);
        await layoutProbe.start(width, height);
      }
    } catch { if (alive.current) setError(true); }
    finally { if (alive.current) setBusy(false); }
  };

  return <div data-probe-layout-controls data-probe-layout={layout} data-probe-busy={busy} className="fixed right-3 bottom-3 z-[2000001] flex items-center gap-2 rounded-xl bg-appBg/95 border border-white/10 px-3 py-2 text-xs text-textMain">
    <span className="text-warning">{t('hybridPrototype.layoutNote')}</span>
    {(['channel', 'call', 'stopped'] as const).map(next => <button key={next} data-probe-layout-button={next} disabled={busy} className="px-2 py-1 rounded-lg bg-surface disabled:opacity-40" onClick={() => void change(next)}>{t(`hybridPrototype.layout.${next}`)}</button>)}
    <select data-probe-resolution disabled={busy} value={resolution} onChange={event => void change(layout === 'stopped' ? 'channel' : layout, event.target.value)} className="bg-surface rounded-lg px-2 py-1" aria-label={t('hybridPrototype.video')}>
      {['640x360', '1280x720', '1920x1080'].map(size => <option key={size}>{size}</option>)}
    </select>
    <button data-probe-settings className="px-2 py-1 rounded-lg bg-surface" onClick={() => useAppStore.getState().setModal('settings', true)}>{t('settings.title')}</button>
    {error && <span data-probe-layout-error role="alert" className="text-danger">{t('hybridPrototype.error')}</span>}
  </div>;
}
