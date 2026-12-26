import ReactDOM from 'react-dom/client';
import { useTranslation } from 'react-i18next';
import App from '../App';
import '../index.css';
import i18n from '../i18n';
import { ErrorBoundary } from '../ErrorBoundary';
import { useAppStore, type User } from '../store/useAppStore';
import { useChatStore } from '../store/useChatStore';
import { desktopControls, installPlatform, invoke, isWindowHidden, subscribeWindowVisibility, type ProbeInfo } from './platform';
import { NativeVideoProbe } from './NativeVideoProbe';
import { NativeLayoutProbe, setProbeLayout } from './NativeLayoutProbe';
import { PrototypeOperationError, reportPrototypeError, privateRuntimeInfo, setPrivateNativePresentation } from './prototype';
import { installAccountFixture, installNativeAccount, isAccountFixture, accountAudioContext, subscribeNativeStreams, signalRService, getNativeRelayOnly, setNativeRelayOnly } from './signalr';
import { showNativeSystemToast, subscribeNativeRcChanges } from './signalr';
import { installAudioFixture } from './audio';
import { installLatencyConsole } from './latency-console';
import { installStreamRuntime } from './stream-runtime';
import { installNativeRcRuntime } from './rc-runtime';

document.addEventListener('contextmenu', event => event.preventDefault(), { capture: true });

let diagWindowStart = 0;
let diagWindowCount = 0;

function reportFrontendDiag(kind: string, code: string, detail: string): void {
  try {
    const now = Date.now();
    if (now - diagWindowStart > 5000) { diagWindowStart = now; diagWindowCount = 0; }
    if (diagWindowCount >= 50) return;
    diagWindowCount++;
    const invokeFn = (typeof window !== 'undefined'
      ? (window as unknown as { __TAURI__?: { core?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> } } }).__TAURI__?.core?.invoke
      : undefined);
    const maybe = invokeFn?.('record_frontend_diagnostic', { kind, code, detail: detail.slice(0, 220) });
    if (maybe && typeof (maybe as Promise<unknown>).catch === 'function') {
      void (maybe as Promise<unknown>).catch(() => undefined);
    }
  } catch {}
}

function errorSummary(value: unknown): string {
  if (value instanceof Error) return `${value.name}: ${value.message}`;
  if (typeof value === 'string') return value;
  if (value && typeof value === 'object' && 'code' in value && typeof (value as { code?: unknown }).code === 'string') {
    return (value as { code: string }).code;
  }
  return 'unknown';
}

function Badge() {
  const { t } = useTranslation();
  return <div data-hybrid-prototype className="fixed top-2 left-24 z-[2000001] text-xs text-warning pointer-events-none">{t(isAccountFixture() ? 'hybridPrototype.accountBadge' : 'hybridPrototype.badge')}</div>;
}

function installNativeStreamConnection() {
  return installStreamRuntime({
    invoke, account: accountAudioContext, listenAccount: subscribeNativeStreams,
    hidden: isWindowHidden, listenVisibility: subscribeWindowVisibility,
    volume: peer => useAppStore.getState().streamVolumes[peer] ?? 100,
    schedule: callback => requestAnimationFrame(callback), cancel: handle => cancelAnimationFrame(handle),
    failure: () => showNativeSystemToast(i18n.t('validation.connectionError'))
  });
}

function installRemoteControl() {
  return installNativeRcRuntime({ invoke, account: accountAudioContext, hidden: isWindowHidden,
    listenAccount: subscribeNativeStreams, listenNativeChanges: subscribeNativeRcChanges, listenVisibility: subscribeWindowVisibility,
    schedule: callback => window.setTimeout(callback, 100), cancel: handle => window.clearTimeout(handle),
    failure: () => showNativeSystemToast(i18n.t('validation.connectionError')) });
}

async function start() {
  const contract = await invoke<unknown>('probe_info');
  if (contract && typeof contract === 'object' && 'mode' in contract && (contract.mode === 'private-native' || contract.mode === 'hybrid-native')) {
    const info = privateRuntimeInfo(contract);
    if (window.location.search || window.location.hash) throw new Error('private-native-route-required');
    const cleanups: Array<() => void | Promise<void>> = [];
    let cleanupTask: Promise<void> | null = null;
    const cleanup = (): Promise<void> => {
      if (cleanupTask) return cleanupTask;
      cleanupTask = (async () => {
        let failed: unknown;
        for (const dispose of cleanups.reverse()) { try { await dispose(); } catch (error) { failed ??= error; } }
        if (failed) throw failed;
      })();
      return cleanupTask;
    };
    try {
      setPrivateNativePresentation(true);
      cleanups.push(() => setPrivateNativePresentation(false));
      cleanups.push(installNativeAccount());
      cleanups.push(await installPlatform(info, callback => signalRService.onConnectionUpdate(() => callback()), { getRelayOnly: getNativeRelayOnly, setRelayOnly: setNativeRelayOnly }));
      cleanups.push(installAudioFixture(accountAudioContext));
      if (import.meta.env.DEV) cleanups.push(installLatencyConsole());
      cleanups.push(await installNativeStreamConnection());
      const disposeRc = await installRemoteControl();
      cleanups.push(disposeRc);
      cleanups.push(desktopControls.onBeforeQuit(disposeRc));
      const onRejection = (event: PromiseRejectionEvent) => {
        if (event.reason instanceof PrototypeOperationError) { event.preventDefault(); reportPrototypeError(event.reason); }
        else { reportFrontendDiag('frontend', 'unhandled_rejection', errorSummary(event.reason)); }
      };
      const onError = (event: Event) => {
        const errEvent = event as ErrorEvent;
        reportFrontendDiag('frontend', 'window_error', errorSummary(errEvent.error ?? errEvent.message));
      };
      const onStreamError = (event: Event) => {
        reportFrontendDiag('stream', 'hybrid_stream_error', errorSummary((event as CustomEvent).detail));
      };
      const onRcError = (event: Event) => {
        reportFrontendDiag('rc', 'hybrid_rc_error', errorSummary((event as CustomEvent).detail));
      };
      window.addEventListener('unhandledrejection', onRejection);
      cleanups.push(() => window.removeEventListener('unhandledrejection', onRejection));
      window.addEventListener('error', onError);
      cleanups.push(() => window.removeEventListener('error', onError));
      window.addEventListener('hybrid-stream-error', onStreamError);
      cleanups.push(() => window.removeEventListener('hybrid-stream-error', onStreamError));
      window.addEventListener('hybrid-rc-error', onRcError);
      cleanups.push(() => window.removeEventListener('hybrid-rc-error', onRcError));
      const root = ReactDOM.createRoot(document.getElementById('root')!);
      cleanups.push(() => root.unmount());
      root.render(<ErrorBoundary><App /></ErrorBoundary>);
      window.addEventListener('pagehide', () => { void cleanup().catch(() => console.error('hybrid-stream-shutdown-incomplete')); }, { once: true });
    } catch (error) {
      await cleanup();
      throw error;
    }
    return;
  }
  const info = contract as ProbeInfo;
  if (info.protocol !== 1 || info.mode !== 'ui-prototype') throw new Error('unsupported-hybrid-prototype-contract');
  const screen = new URLSearchParams(window.location.search).get('screen');
  if (!['login', 'workspace', 'video', 'video-layout'].includes(screen ?? '')) throw new Error('invalid-hybrid-prototype-route');
  if (info.accountFixture && screen !== 'login') throw new Error('account-fixture-route-required');
  if (info.streamFixture && (!info.accountFixture || !info.audioFixture || info.persistentFixture || screen !== 'login')) throw new Error('stream-fixture-isolated-account-required');
  await i18n.changeLanguage('ru');
  const disposePlatform = await installPlatform(info);
  if (info.persistentFixture && (!info.accountFixture || info.audioFixture || screen !== 'login')) throw new Error('persistent-fixture-isolated-account-required');
  const disposeAccount = info.accountFixture ? installAccountFixture({ persistent: !!info.persistentFixture }) : () => undefined;
  if (info.audioFixture && !info.accountFixture) throw new Error('audio-fixture-account-required');
  const disposeAudio = info.audioFixture ? installAudioFixture(accountAudioContext) : () => undefined;
  let disposeStreams: (() => Promise<void>) | null = null;
  let disposeRc: (() => Promise<void>) | null = null;
  if (info.streamFixture) {
    try {
      setPrivateNativePresentation(true);
      disposeStreams = await installNativeStreamConnection();
      disposeRc = await installRemoteControl();
    }
    catch (error) {
      await disposeRc?.();
      await disposeStreams?.();
      disposeAudio(); disposeAccount(); disposePlatform(); setPrivateNativePresentation(false); throw error;
    }
  }
  const onRejection = (event: PromiseRejectionEvent) => {
    if (event.reason instanceof PrototypeOperationError) { event.preventDefault(); reportPrototypeError(event.reason); }
  };
  window.addEventListener('unhandledrejection', onRejection);
  if (screen === 'workspace' || screen === 'video-layout') {
    const user: User = { id: 'prototype-owner', username: 'prototype_owner', displayName: i18n.t('hybridPrototype.user'), avatarBase64: null, avatarColor: '#C81E70', isOnline: false, isMuted: false, isDeafened: false, isSpeaking: false };
    const friend: User = { ...user, id: 'prototype-friend', username: 'prototype_friend', displayName: i18n.t('hybridPrototype.friend'), avatarColor: '#3b566e' };
    useAppStore.setState({ currentUser: user, friends: [friend], channels: [{ id: 'prototype-channel', name: i18n.t('hybridPrototype.channel'), ownerId: user.id, maxUsers: 8 }] });
    useChatStore.setState({ loaded: { [`${user.id}:${friend.id}`]: true } });
    if (screen === 'video-layout') setProbeLayout('channel');
  }
  const root = ReactDOM.createRoot(document.getElementById('root')!);
  root.render(<ErrorBoundary>{screen === 'video' ? <NativeVideoProbe /> : <App />}{screen === 'video-layout' && <NativeLayoutProbe />}<Badge /></ErrorBoundary>);
  let fixtureCleanup: Promise<void> | null = null;
  window.addEventListener('pagehide', () => {
    if (fixtureCleanup) return;
    fixtureCleanup = (async () => {
      root.unmount();
      let failed: unknown;
      try { if (disposeRc) await disposeRc(); } catch (error) { failed = error; }
      try { if (disposeStreams) await disposeStreams(); } catch (error) { failed = error; }
      disposeAudio();
      disposeAccount();
      disposePlatform();
      if (info.streamFixture) setPrivateNativePresentation(false);
      window.removeEventListener('unhandledrejection', onRejection);
      if (failed) throw failed;
    })();
    void fixtureCleanup.catch(() => console.error('hybrid-stream-fixture-shutdown-incomplete'));
  }, { once: true });
}

void start().catch(error => {
  reportFrontendDiag('frontend', 'shell_startup_failed', errorSummary(error));
  console.error('hybrid-shell-startup-failed', error instanceof Error ? error.name : 'startup-error');
  document.getElementById('root')!.textContent = i18n.t('validation.networkError');
});
