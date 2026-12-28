import fs from 'node:fs';
import path from 'node:path';

function canonicalPath(value) {
  try {
    return fs.realpathSync.native(value);
  } catch {
    return path.resolve(value);
  }
}

export function prototypeBuild(root, { nativeVideo = true, productionFrontend = false, nativeStreamOnly = productionFrontend } = {}) {
  const canonicalRoot = canonicalPath(root);
  const renderer = path.join(canonicalRoot, 'src/renderer/src');
  const normKey = value => process.platform === 'win32' ? path.normalize(value).toLowerCase() : path.normalize(value);
  const blocked = new Map([
    ['services/signalr', 'hybrid/signalr.ts'],
    ['services/webrtc', 'hybrid/webrtc.ts'],
    ['services/chatPeer', 'hybrid/chatPeer.ts'],
    ['chat/chatDb', 'hybrid/chatDb.ts'],
    ['store/useChatStore', 'hybrid/chat-store.ts']
  ].map(([original, replacement]) => [normKey(path.join(renderer, original)), canonicalPath(path.join(renderer, replacement)).replaceAll('\\', '/')]));
  const replacements = [
    ["import { signalRService, type AudioSettingsPayload } from './services/signalr';", "import { signalRService, type AudioSettingsPayload } from './services/signalr';\nimport { isNativeAccount, hasNativeStartup, startNativeStartup, presentNativeAchievements, flushNativeAudioSettings } from './hybrid/signalr';"],
    ['const [isAuth, setIsAuth] = useState(false);', "const [isAuth, setIsAuth] = useState(['workspace', 'video-layout'].includes(new URLSearchParams(window.location.search).get('screen') ?? ''));"],
    ['const [appLoading, setAppLoading] = useState(true);', 'const [appLoading, setAppLoading] = useState(hasNativeStartup());'],
    ['webrtc.warmUpSmartNoiseSuppression(s.noiseSuppression ?? settingsRef.current.noiseSuppression ?? true);', 'if (!isNativeAccount()) webrtc.warmUpSmartNoiseSuppression(s.noiseSuppression ?? settingsRef.current.noiseSuppression ?? true);'],
    ['if (store.currentUser?.id && isAuth) void chatPeer.initialize();', 'return;'],
    ['chatPeer.preconnect(store.friends.filter(friend => friend.isOnline).map(friend => friend.id));', 'return;'],
    ['useEffect(() => {\n    if (store.activeStreamId) {\n      webrtc.syncRemoteVideoStream', 'useEffect(() => {\n    if (window.__TAURI__) return;\n    if (store.activeStreamId) {\n      webrtc.syncRemoteVideoStream'],
    ['    const data = await signalRService.getMyAchievements();\n    store.setAchievementsData(data);', '    await presentNativeAchievements(() => signalRService.getMyAchievements(), store.setAchievementsData);'],
    ['    const data = await signalRService.getUserAchievements(userId);\n    store.setAchievementsData(data);', '    await presentNativeAchievements(() => signalRService.getUserAchievements(userId), store.setAchievementsData);']
  ];
  const replaceOnce = (source, before, after) => {
    if (source.split(before).length !== 2) throw new Error('Original UI prototype anchor changed: ' + before);
    return source.replace(before, after);
  };
  const replaceBounded = (source, before, after, replacement) => {
    if (source.split(before).length !== 2 || source.split(after).length !== 2) throw new Error('Original native UI boundary changed');
    const start = source.indexOf(before);
    const end = source.indexOf(after, start);
    if (end < 0) throw new Error('Original native UI boundary order changed');
    return replaceOnce(source, source.slice(start, end + after.length), replacement);
  };
  const desktopAdapter = (source, module) => `import { desktopControls } from '${module}';\n` + source.replaceAll('window.windowControls', 'desktopControls');
   const nativeStartup = `{
      restored: (settings, joke) => {
        applySettings(settings); setJoke(joke || "__NO_JOKE__"); setServerConnected(true); setIsAuth(true);
        setShowReconnectingOverlay(false); setShowInitConnectionError(false); setShowErrorText(false);
        autoLoginPendingRef.current = false; autoLoginAttemptsRef.current = 0; settingsLoadedRef.current = true;
        if (autoLoginRetryTimerRef.current) { clearTimeout(autoLoginRetryTimerRef.current); autoLoginRetryTimerRef.current = null; }
      },
      empty: () => {
        setIsAuth(false); setServerConnected(signalRService.isConnected()); autoLoginPendingRef.current = false;
        autoLoginAttemptsRef.current = 0;
        if (autoLoginRetryTimerRef.current) { clearTimeout(autoLoginRetryTimerRef.current); autoLoginRetryTimerRef.current = null; }
      },
      failed: (key, message) => {
        setError(message ?? t(key)); setShowErrorText(true); setShowInitConnectionError(true);
        setLoadingFadeOut(false); setAppLoading(true); autoLoginPendingRef.current = true;
        if (autoLoginRetryTimerRef.current) { clearTimeout(autoLoginRetryTimerRef.current); autoLoginRetryTimerRef.current = null; }
        if (key !== 'validation.connectionError' && key !== 'validation.authThrottled') return;
        const attempt = ++autoLoginAttemptsRef.current;
        const delay = key === 'validation.authThrottled' ? 60000 : Math.min(2000 * 2 ** Math.min(attempt - 1, 4), 30000);
        autoLoginRetryTimerRef.current = setTimeout(() => {
          autoLoginRetryTimerRef.current = null;
          if (!isLoggingOutRef.current && autoLoginPendingRef.current) attemptAutoLoginRef.current();
        }, delay);
      },
      finished: () => { initCompleteRef.current = true; if (autoLoginPendingRef.current) return; setLoadingFadeOut(true); setAppLoading(false); }
    }`;
  return {
    name: 'zabor-isolated-shell-prototype',
    enforce: 'pre',
    resolveId(source, importer) {
      if (!importer || !source.startsWith('.')) return null;
      const resolved = normKey(path.resolve(path.dirname(importer.split('?')[0]), source)).replace(/\.ts$/, '');
      return blocked.get(resolved) ?? null;
    },
    transform(source, id) {
      const target = normKey(id.split('?')[0]);
      const match = rel => target === normKey(path.join(renderer, rel));
      if (productionFrontend && match('hybrid/prototype.ts')) {
        const result = replaceBounded(source.replace(/\r\n/g, '\n'), 'const messages = {', '\nexport class PrototypeOperationError', 'export class PrototypeOperationError');
        return { code: result, map: null };
      }
      if (productionFrontend && match('hybrid/platform.ts')) {
        return { code: replaceBounded(source, '  window.windowControls = prototypeFacade<', '  const onPointer = (event: PointerEvent) => {', '  const onPointer = (event: PointerEvent) => {'), map: null };
      }
      if (nativeStreamOnly && ['components/Layout/TitleBar.tsx', 'components/Modals/UpdateModal.tsx'].some(match)) {
        return { code: desktopAdapter(source, '../../hybrid/platform'), map: null };
      }
      if (productionFrontend && match('hybrid/main.tsx')) {
        let result = source.replace(/\r\n/g, '\n');
        for (const line of [
          "import { useTranslation } from 'react-i18next';\n",
          "import { useChatStore } from '../store/useChatStore';\n",
          "import { NativeVideoProbe } from './NativeVideoProbe';\n",
          "import { NativeLayoutProbe, setProbeLayout } from './NativeLayoutProbe';\n"
        ]) result = replaceOnce(result, line, '');
        result = replaceOnce(result, "import { useAppStore, type User } from '../store/useAppStore';", "import { useAppStore } from '../store/useAppStore';");
        result = replaceOnce(result, "import { desktopControls, installPlatform, invoke, isWindowHidden, subscribeWindowVisibility, type ProbeInfo } from './platform';", "import { desktopControls, installPlatform, invoke, isWindowHidden, subscribeWindowVisibility } from './platform';");
        result = replaceOnce(result, "import { installAccountFixture, installNativeAccount, isAccountFixture, accountAudioContext, subscribeNativeStreams, signalRService, getNativeRelayOnly, setNativeRelayOnly } from './signalr';", "import { installNativeAccount, accountAudioContext, subscribeNativeStreams, signalRService, getNativeRelayOnly, setNativeRelayOnly } from './signalr';");
        result = replaceBounded(result, 'function Badge() {', '\nfunction installNativeStreamConnection()', 'function installNativeStreamConnection()');
        result = replaceOnce(result, "  if (contract && typeof contract === 'object' && 'mode' in contract && contract.mode === 'hybrid-native') {", '  {');
        result = replaceBounded(result, '  const info = contract as ProbeInfo;', '\n}\n\nvoid start()', '}\n\nvoid start()');
        if (/NativeVideoProbe|NativeLayoutProbe|installAccountFixture|prototype-owner|prototype-friend|prototype-channel|URLSearchParams|<Badge/.test(result)) throw new Error('Production renderer retained a fixture route');
        return { code: result, map: null };
      }
      if (!['App.tsx', 'i18n.ts', 'achievements.ts', 'components/Stream/StreamCard.tsx', 'components/Stream/StreamPicker.tsx', 'components/Settings/MicTestPanel.tsx', 'components/Chat/ChatPanel.tsx'].some(match)) return null;
      if (!nativeVideo && ['components/Stream/StreamCard.tsx', 'components/Stream/StreamPicker.tsx'].some(match)) return null;
      let result = source.replace(/\r\n/g, '\n');
      if (match('i18n.ts')) {
        result = replaceOnce(result, "order: ['localStorage', 'navigator'],", "order: ['navigator'],");
        result = replaceOnce(result, "caches: ['localStorage']", 'caches: []');
      } else if (match('achievements.ts')) {
        result = replaceOnce(result, "import i18n from './i18n';", "import i18n from './i18n';\nimport { getNativeHiddenAchievement } from './hybrid/achievement-cache';");
        const start = result.indexOf("const STORAGE_KEY = 'zabor_unlocked_hidden_achievements_v1';");
        const end = result.indexOf('// Immediately hydrate cache from localStorage on module load', start);
        if (start < 0 || end < 0) throw new Error('Original achievements storage boundary changed');
        result = replaceOnce(result, result.slice(start, end), 'const hiddenAchievementsCache = { get: getNativeHiddenAchievement };\nexport const registerHiddenAchievementI18n = (_def: HiddenAchievementPayload) => undefined;\nexport const registerHiddenAchievement = (_def: HiddenAchievementPayload, _persist = true) => { throw new Error("native-achievements-storage-only"); };\nexport const initHiddenAchievementsCache = () => undefined;\n\n');
      } else if (match('App.tsx')) {
        for (const [before, after] of replacements) result = replaceOnce(result, before, after);
        if (productionFrontend) result = replaceOnce(result, "const [isAuth, setIsAuth] = useState(['workspace', 'video-layout'].includes(new URLSearchParams(window.location.search).get('screen') ?? ''));", 'const [isAuth, setIsAuth] = useState(false);');
        result = replaceOnce(result, "import { isNativeAccount, hasNativeStartup, startNativeStartup, presentNativeAchievements, flushNativeAudioSettings } from './hybrid/signalr';", "import { isNativeAccount, hasNativeStartup, startNativeStartup, presentNativeAchievements, flushNativeAudioSettings } from './hybrid/signalr';\nimport { useNativeRelayPrivacy } from './hybrid/privacy-presentation';\nimport { useNativeAudioDevices } from './hybrid/audio-device-presentation';");
        result = replaceOnce(result, '  const [audioDevices, setAudioDevices] = useState<{ inputs: MediaDeviceInfo[], outputs: MediaDeviceInfo[] }>({ inputs: [], outputs: [] });\n', '');
        result = replaceBounded(result, '  const loadDevices = useCallback(async () => {', '\n  const rgbToHsl = useCallback', "  const audioDevices = useNativeAudioDevices(isAuth && store.modals.settings && settingsTab === 'audio');\n\n  const rgbToHsl = useCallback");
        result = replaceOnce(result, "                      loadDevices();\n                      window.windowControls.getAutoLaunch()", '                      window.windowControls.getAutoLaunch()');
        result = replaceOnce(result, 'const [relayOnlyIce, setRelayOnlyIce] = useState(() => webrtc.isRelayOnlyIce());', "const [relayOnlyIce, setRelayOnlyIce] = useState(() => webrtc.isRelayOnlyIce());\n  const nativeRelayPrivacy = useNativeRelayPrivacy(setRelayOnlyIce, store.modals.settings && settingsTab === 'privacy');");
        result = replaceOnce(result, '<Md3Switch checked={relayOnlyIce} onChange={(v) => {\n                      setRelayOnlyIce(v);\n                      webrtc.setRelayOnlyIce(v);', '<fieldset className="contents" disabled={!nativeRelayPrivacy.available || nativeRelayPrivacy.pending}><span className={nativeRelayPrivacy.available ? "inline-flex shrink-0" : "inline-flex shrink-0 opacity-0"}><Md3Switch key={nativeRelayPrivacy.available ? "ready" : "loading"} checked={relayOnlyIce} onChange={async (v) => {\n                      if (!await nativeRelayPrivacy.setEnabled(v)) return;');
        result = replaceOnce(result, "                    }} />\n                  </div>\n                </div>\n                <div>\n                  <label className=\"text-xs font-bold text-textMuted mb-3 block tracking-wider\">{t('settings.privacy.visibility'", "                    }} /></span></fieldset>\n                  </div>\n                </div>\n                <div>\n                  <label className=\"text-xs font-bold text-textMuted mb-3 block tracking-wider\">{t('settings.privacy.visibility'");
        if (nativeVideo) {
          result = replaceOnce(result, '  const store = useAppStore();', '  const store = useAppStore();\n  const nativeStreamAvailable = useNativeStreamAvailability();');
          result = replaceOnce(result, "import { isNativeAccount, hasNativeStartup, startNativeStartup, presentNativeAchievements, flushNativeAudioSettings } from './hybrid/signalr';", "import { isNativeAccount, hasNativeStartup, startNativeStartup, presentNativeAchievements, flushNativeAudioSettings } from './hybrid/signalr';\nimport { useNativeStreamAvailability } from './hybrid/stream-presentation';\nimport { isHybridNativePresentation } from './hybrid/prototype';\nimport { currentStreamSession } from './hybrid/stream-adapter';\nimport { presentPickerCapture, presentCaptureStop } from './hybrid/stream-capture-presentation';");
          result = replaceOnce(result, "import { currentStreamSession } from './hybrid/stream-adapter';", "import { currentStreamSession } from './hybrid/stream-adapter';\nimport { toggleNativeRemoteControl } from './hybrid/rc-surface';");
          result = replaceOnce(result, '  const handleToggleRemoteControl = useCallback(() => {\n    const streamerId = store.activeStreamId;', "  const handleToggleRemoteControl = useCallback(() => {\n    if (isHybridNativePresentation()) {\n      const peer = useAppStore.getState().activeStreamId;\n      if (peer && peer !== useAppStore.getState().currentUser?.id) void toggleNativeRemoteControl(peer).catch(() => { if (useAppStore.getState().activeStreamId === peer) store.setSystemToast(t('validation.connectionError')); });\n      return;\n    }\n    const streamerId = store.activeStreamId;");
          for (const [before, after] of [
            ['const isStreaming = streamer && (\n      streamer.isStreaming || (streamer.id === store.currentUser?.id && !!webrtc.localVideoStream) || Boolean(store.remoteVideoStreams[streamer.id])\n    );', 'const isStreaming = streamer && nativeStreamAvailable(streamer.id, !!(streamer.isStreaming || (streamer.id === store.currentUser?.id && !!webrtc.localVideoStream) || store.remoteVideoStreams[streamer.id]));'],
            ['const isRemoteStreaming = Boolean(store.currentCallUser.isStreaming || store.remoteVideoStreams[store.currentCallUser.id]);', 'const isRemoteStreaming = nativeStreamAvailable(store.currentCallUser.id, Boolean(store.currentCallUser.isStreaming || store.remoteVideoStreams[store.currentCallUser.id]));'],
            ['if ((store.currentUser?.isStreaming || !!webrtc.localVideoStream) && webrtc.localVideoStream) count++;', 'if (nativeStreamAvailable(store.currentUser?.id, !!((store.currentUser?.isStreaming || webrtc.localVideoStream) && webrtc.localVideoStream))) count++;'],
            ['const isStreaming = u.isStreaming || (u.id === store.currentUser?.id && !!webrtc.localVideoStream) || Boolean(store.remoteVideoStreams[u.id]);', 'const isStreaming = nativeStreamAvailable(u.id, !!(u.isStreaming || (u.id === store.currentUser?.id && webrtc.localVideoStream) || store.remoteVideoStreams[u.id]));'],
            ['const isRemoteStreaming = Boolean(callUser.isStreaming || store.remoteVideoStreams[callUser.id]);', 'const isRemoteStreaming = nativeStreamAvailable(callUser.id, Boolean(callUser.isStreaming || store.remoteVideoStreams[callUser.id]));'],
            ['const hasStreams = Boolean(isRemoteStreaming || localStream);', 'const hasStreams = Boolean(isRemoteStreaming || nativeStreamAvailable(currentUser?.id, !!localStream));'],
            ['if (localStream && currentUser) {', 'if (currentUser && nativeStreamAvailable(currentUser.id, !!localStream)) {'],
            ['const isStreaming = user.isStreaming || (user.id === store.currentUser?.id && !!webrtc.localVideoStream) || Boolean(store.remoteVideoStreams[user.id]);', 'const isStreaming = nativeStreamAvailable(user.id, !!(user.isStreaming || (user.id === store.currentUser?.id && webrtc.localVideoStream) || store.remoteVideoStreams[user.id]));']
          ]) result = replaceOnce(result, before, after);
          result = replaceOnce(result, 'store.remoteVideoStreams, showStreamPicker]);', 'store.remoteVideoStreams, showStreamPicker, nativeStreamAvailable]);');
          result = replaceOnce(result, 'store.voiceUsers, store.currentCallUser, store.currentUser]);', 'store.voiceUsers, store.currentCallUser, store.currentUser, nativeStreamAvailable]);');
          const capturePresentation = "{\n      current: owner => useAppStore.getState().currentUser?.id === owner,\n      started: (owner, quality, allowRemoteControl) => { store.updateUserStatus(owner, { isStreaming: true, streamQuality: quality, allowRemoteControl }); store.setStreamRemoteControlAllowed(allowRemoteControl); setShowStreamPicker(false); },\n      stopped: owner => { const latest = useAppStore.getState(); if (latest.activeStreamId === owner) { latest.setActiveStreamId(null); if (latest.isStreamFullscreen) latest.setStreamFullscreen(false); } latest.setStreamRemoteControlAllowed(false); latest.updateUserStatus(owner, { isStreaming: false, streamQuality: undefined, allowRemoteControl: false }); },\n      failed: () => store.setSystemToast(t('toasts.streamStartFailed', 'не удалось запустить трансляцию экрана'))\n    }";
          result = replaceOnce(result, '  const handleStopStream = useCallback(async () => {\n    try {', '  const handleStopStream = useCallback(async () => {\n    if (isHybridNativePresentation()) {\n      try { await presentCaptureStop(currentStreamSession(), ' + capturePresentation + "); } catch { if (useAppStore.getState().currentUser?.id === store.currentUser?.id) store.setSystemToast(t('validation.connectionError')); }\n      return;\n    }\n    try {");
          result = replaceOnce(result, "  const handleStartStream = useCallback(async (sourceId: string, quality: 'low' | 'medium' | 'high' | 'camera', includeAudio: boolean, allowRemoteControl = false) => {\n    try {", "  const handleStartStream = useCallback(async (sourceId: string, quality: 'low' | 'medium' | 'high' | 'camera', includeAudio: boolean, allowRemoteControl = false) => {\n    if (isHybridNativePresentation()) return presentPickerCapture(currentStreamSession(), { source: sourceId, quality, includeAudio, allowRemoteControl }, " + capturePresentation + ');\n    try {');
          if (nativeStreamOnly) {
            result = replaceBounded(result, '  const handleStopStream = useCallback(async () => {', '\n  const openMyAchievements', `  const handleStopStream = useCallback(async () => {
    try { await presentCaptureStop(currentStreamSession(), ${capturePresentation}); }
    catch (error) {
      const code = error instanceof Error ? error.message : error;
      const latest = useAppStore.getState();
      if (code === 'stale-native-stream-context' || code === 'stale-native-stream-capture' || code === 'stale-native-stream-source' || code === 'native-stream-adapter-unavailable' || code === 'native-stream-start-not-confirmed') {
        if (latest.currentUser?.isStreaming) latest.updateUserStatus(latest.currentUser.id, { isStreaming: false, streamQuality: undefined, allowRemoteControl: false });
        const owner = latest.currentUser?.id;
        if (owner && latest.activeStreamId === owner) { latest.setActiveStreamId(null); if (latest.isStreamFullscreen) latest.setStreamFullscreen(false); }
        latest.setStreamRemoteControlAllowed(false);
        return;
      }
      if (latest.currentUser?.id === store.currentUser?.id) store.setSystemToast(t('validation.connectionError'));
    }
  }, [store, t]);

  const handleStartStream = useCallback((sourceId: string, quality: 'low' | 'medium' | 'high' | 'camera', includeAudio: boolean, allowRemoteControl = false) => {
    return presentPickerCapture(currentStreamSession(), { source: sourceId, quality, includeAudio, allowRemoteControl }, ${capturePresentation});
  }, [store, t]);

  const handleToggleRemoteControl = useCallback(() => {
    const { activeStreamId: peer, currentUser } = useAppStore.getState();
    if (peer && peer !== currentUser?.id) void toggleNativeRemoteControl(peer).catch(() => {
      if (useAppStore.getState().activeStreamId === peer) store.setSystemToast(t('validation.connectionError'));
    });
  }, [store, t]);

  const openMyAchievements`);
            result = replaceOnce(result, "import { isHybridNativePresentation } from './hybrid/prototype';\n", '');
            result = replaceOnce(result, "import { RC_OP_PING, RC_OP_RESET, RC_OP_START, RC_OP_STOP } from './services/remoteControl';\n", '');
            result = replaceOnce(result, "import { RemoteControlPill } from './components/Stream/RemoteControlPill';\n", '');
            result = replaceOnce(result, '      <RemoteControlPill />\n', '');
            result = replaceBounded(result, '    const stream = streamer.id === store.currentUser?.id', '\n  const getCardSize = ', '  }, [store.activeStreamId, store.voiceUsers, store.currentCallUser, store.currentUser, nativeStreamAvailable]);\n\n  useLayoutEffect(() => { setStreamRatio(16 / 9); }, [store.activeStreamId]);\n\n  const getCardSize = ');
            for (const [before, after] of [
              ['nativeStreamAvailable(streamer.id, !!(streamer.isStreaming || (streamer.id === store.currentUser?.id && !!webrtc.localVideoStream) || store.remoteVideoStreams[streamer.id]))', 'nativeStreamAvailable(streamer.id)'],
              ['nativeStreamAvailable(store.currentCallUser.id, Boolean(store.currentCallUser.isStreaming || store.remoteVideoStreams[store.currentCallUser.id]))', 'nativeStreamAvailable(store.currentCallUser.id)'],
              ['nativeStreamAvailable(store.currentUser?.id, !!((store.currentUser?.isStreaming || webrtc.localVideoStream) && webrtc.localVideoStream))', 'nativeStreamAvailable(store.currentUser?.id)'],
              ['nativeStreamAvailable(u.id, !!(u.isStreaming || (u.id === store.currentUser?.id && webrtc.localVideoStream) || store.remoteVideoStreams[u.id]))', 'nativeStreamAvailable(u.id)'],
              ['nativeStreamAvailable(callUser.id, Boolean(callUser.isStreaming || store.remoteVideoStreams[callUser.id]))', 'nativeStreamAvailable(callUser.id)'],
              ['nativeStreamAvailable(currentUser?.id, !!localStream)', 'isLocalStreaming'],
              ['nativeStreamAvailable(currentUser.id, !!localStream)', 'isLocalStreaming'],
              ['nativeStreamAvailable(user.id, !!(user.isStreaming || (user.id === store.currentUser?.id && webrtc.localVideoStream) || store.remoteVideoStreams[user.id]))', 'nativeStreamAvailable(user.id)'],
              ['                  const remoteStream = isRemoteStreaming ? (store.remoteVideoStreams[callUser.id] ?? null) : null;\n                  const localStream = (currentUser?.isStreaming || !!webrtc.localVideoStream) ? webrtc.localVideoStream : null;', '                  const isLocalStreaming = nativeStreamAvailable(currentUser?.id);'],
              [', store.remoteVideoStreams, showStreamPicker, nativeStreamAvailable', ', showStreamPicker, nativeStreamAvailable'],
              ['                      const stream = user.id === store.currentUser?.id ? webrtc.localVideoStream : (store.remoteVideoStreams[user.id] ?? null);\n', ''],
              ['user: callUser, stream: remoteStream', 'user: callUser'],
              ['user: currentUser, stream: localStream', 'user: currentUser'],
              ['id: `stream-${user.id}`, user, stream', 'id: `stream-${user.id}`, user']
            ]) result = replaceOnce(result, before, after);
            result = result.replaceAll('store.currentUser?.isStreaming || !!webrtc.localVideoStream', 'store.currentUser?.isStreaming || nativeStreamAvailable(store.currentUser?.id)');
            result = result.replace(/^ +stream=\{(?:item|activeStream)\.stream\}\n/gm, '');
            if (/remoteVideoStreams|localVideoStream|\.getVideoTracks\(|syncRemoteVideoStream/.test(result)) throw new Error('Browser stream state survived native App transform');
          }
        }
        result = replaceBounded(result, '  const saveLocalCache = useCallback(() => {', '\n  const softClearCache = useCallback(() => {', '  const saveLocalCache = useCallback(() => undefined, []);\n\n  const softClearCache = useCallback(() => {');
        result = replaceOnce(result, '    const flushSettings = () => {\n      if (settingsSaveTimerRef.current)', '    const flushSettings = () => flushNativeAudioSettings(() => {\n      if (settingsSaveTimerRef.current)');
        result = replaceOnce(result, '    };\n    const unsub = window.windowControls?.onBeforeQuit?.(flushSettings);', '    });\n    const unsub = window.windowControls?.onBeforeQuit?.(flushSettings);');
        result = replaceBounded(result, '  const deepWipeOnLogout = useCallback(async () => {', '\n  const resetToDefaults = useCallback(() => {', '  const deepWipeOnLogout = useCallback(async () => undefined, []);\n\n  const resetToDefaults = useCallback(() => {');
        result = replaceOnce(result, '    const unsubConnection = signalRService.onConnectionUpdate((isConnected) => {\n      if (!initCompleteRef.current) {', '    const unsubConnection = signalRService.onConnectionUpdate((isConnected) => {\n      if (isLoggingOutRef.current) { setServerConnected(isConnected); return; }\n      if (!initCompleteRef.current && !(isNativeAccount() && useAppStore.getState().currentUser)) {');
        result = replaceOnce(result, '      } else if (isAuth) {\n        setServerConnected(false);', '      } else if (isAuth || (isNativeAccount() && useAppStore.getState().currentUser)) {\n        if (isNativeAccount()) { setLoadingFadeOut(false); setAppLoading(true); setShowReconnectingOverlay(false); }\n        setServerConnected(false);');
        result = replaceOnce(result, '          setServerConnected(true);\n          setLoadingFadeOut(true);\n          setTimeout(() => setAppLoading(false), 650);', '          setServerConnected(true);\n          if (!isNativeAccount()) { setLoadingFadeOut(true); setTimeout(() => setAppLoading(false), 650); }');
        result = replaceOnce(result, '            setShowReconnectingOverlay(true);\n            setShowErrorText(true);', '            if (isNativeAccount()) setShowInitConnectionError(true);\n            else setShowReconnectingOverlay(true);\n            setShowErrorText(true);');
        result = replaceOnce(result, '        signalRService.stopRingtone();\n\n        if (!disconnectTimerRef.current) {', '        signalRService.stopRingtone();\n\n        if (isNativeAccount()) {\n          nativeStartupCancelRef.current?.(); nativeStartupCancelRef.current = null;\n          autoLoginRetryTimerRef.current = setTimeout(() => {\n            autoLoginRetryTimerRef.current = null;\n            if (!isLoggingOutRef.current && autoLoginPendingRef.current) attemptAutoLoginRef.current();\n          }, 2000);\n          return;\n        }\n\n        if (!disconnectTimerRef.current) {');
        result = replaceOnce(result, '      settingsLoadedRef.current = false;\n\n      closeAndResetModals();', '      settingsLoadedRef.current = false;\n      autoLoginPendingRef.current = false;\n      nativeStartupCancelRef.current?.(); nativeStartupCancelRef.current = null;\n      if (disconnectTimerRef.current) { clearTimeout(disconnectTimerRef.current); disconnectTimerRef.current = null; }\n      if (autoLoginRetryTimerRef.current) { clearTimeout(autoLoginRetryTimerRef.current); autoLoginRetryTimerRef.current = null; }\n      setAppLoading(false);\n      setShowReconnectingOverlay(false);\n      setShowInitConnectionError(false);\n\n      closeAndResetModals();');
        result = replaceOnce(result, '      await signalRService.signOut();', "      try { await signalRService.signOut(); } catch (error) {\n        if (!isNativeAccount()) throw error;\n        store.setSystemToast(t('validation.sessionSaveError'));\n      }");
        result = replaceOnce(result, '    store.currentChannelId\n  ]);', '    store.currentChannelId,\n    t\n  ]);');
          result = replaceOnce(result, '    } finally {\n      isLoggingOutRef.current = false;', "    } catch {\n      store.setSystemToast(t('validation.sessionSaveError'));\n    } finally {\n      isLoggingOutRef.current = false;");
          result = replaceBounded(result, '  const attemptAutoLogin = useCallback(async () => {', '\n  useEffect(() => { attemptAutoLoginRef.current =', '  const attemptAutoLogin = useCallback(async () => {\n    if (!isNativeAccount() || isLoggingOutRef.current) return;\n    if (autoLoginRetryTimerRef.current) { clearTimeout(autoLoginRetryTimerRef.current); autoLoginRetryTimerRef.current = null; }\n    autoLoginPendingRef.current = true;\n    setLoadingFadeOut(false); setAppLoading(true);\n    nativeStartupCancelRef.current?.();\n    nativeStartupCancelRef.current = startNativeStartup(' + nativeStartup + ');\n  }, [applySettings, t]);\n\n  useEffect(() => { attemptAutoLoginRef.current =');
        result = replaceOnce(result, '  useEffect(() => () => {\n    if (autoLoginRetryTimerRef.current) clearTimeout(autoLoginRetryTimerRef.current);\n  }, []);', '  useEffect(() => () => {\n    if (autoLoginRetryTimerRef.current) { clearTimeout(autoLoginRetryTimerRef.current); autoLoginRetryTimerRef.current = null; }\n    nativeStartupCancelRef.current?.(); nativeStartupCancelRef.current = null;\n  }, []);');
        result = replaceBounded(result, '  useEffect(() => {\n    const init = async () => {', '\n    init();\n  }, []);', '  useEffect(() => {\n    if (hasNativeStartup()) {\n      nativeStartupCancelRef.current = startNativeStartup(' + nativeStartup + ');\n      return () => { nativeStartupCancelRef.current?.(); nativeStartupCancelRef.current = null; };\n    }\n    initCompleteRef.current = true;\n    setLoadingFadeOut(true);\n    setAppLoading(false);\n  }, []);');
        result = replaceOnce(result, "  const credentialsRef = useRef<{ login: string; password: string }>({ login: '', password: '' });", '  const nativePreUltraSettingsRef = useRef<Partial<AudioSettingsPayload> | null>(null);\n  const nativeStartupCancelRef = useRef<(() => void) | null>(null);');
        result = result.replace(/^\s*credentialsRef\.current = [^\n]+;\n/gm, '\n');
        if (result.includes('credentialsRef') || /windowControls\.(loadSession|saveSession|clearSession|wipeAppData)/.test(result)) throw new Error('Legacy credential persistence survived native UI transform');
        result = replaceOnce(result, "    try { localStorage.removeItem('zabor_pre_ultra_low_settings'); } catch { }", '    nativePreUltraSettingsRef.current = null;');
        result = replaceBounded(result, "    localStorage.removeItem('zabor_mic_calibrated');", "    localStorage.removeItem('zabor_ultra_low_latency');", '');
        result = replaceOnce(result, "        const raw = localStorage.getItem('zabor_pre_ultra_low_settings');\n        const prev = raw ? JSON.parse(raw) : {};", '        const prev = { ...nativePreUltraSettingsRef.current };');
        result = replaceOnce(result, "        localStorage.setItem('zabor_pre_ultra_low_settings', JSON.stringify(prev));", '        nativePreUltraSettingsRef.current = prev;');
        result = replaceOnce(result, "        localStorage.setItem('zabor_pre_ultra_low_settings', JSON.stringify(prevSettings));", '        nativePreUltraSettingsRef.current = prevSettings;');
        result = replaceOnce(result, "        const raw = localStorage.getItem('zabor_pre_ultra_low_settings');\n        if (raw) restored = { ...restored, ...JSON.parse(raw) };", '        if (nativePreUltraSettingsRef.current) restored = { ...restored, ...nativePreUltraSettingsRef.current };');
        result = replaceOnce(result, "        localStorage.removeItem('zabor_pre_ultra_low_settings');", '        nativePreUltraSettingsRef.current = null;');
        if (/localStorage|sessionStorage/.test(result)) throw new Error('Legacy browser persistence survived native UI transform');
        const resetStart = result.indexOf('  const resetToDefaults = useCallback(() => {');
        const resetEnd = result.indexOf('\n  }, []);', resetStart);
        if (resetStart < 0 || resetEnd < 0) throw new Error('Original reset-to-defaults boundary changed');
        const reset = result.slice(resetStart, resetEnd);
        let presentationReset = reset;
        for (const call of ['setNoiseSuppression(true)', 'setEchoCancellationEnabled(true)', 'setSpeechAnalyzerEnabled(false)', "setSmartNoiseModel('rnnoise')", 'setSuppressionStrength(15)', 'setUltraLowLatency(false)', "setInputDevice('default')", "setOutputDevice('default')"]) {
          presentationReset = replaceOnce(presentationReset, `webrtc.${call};`, `if (!isNativeAccount()) webrtc.${call};`);
        }
        result = replaceOnce(result, reset, presentationReset);
        if (nativeStreamOnly) result = desktopAdapter(result, './hybrid/platform');
      } else if (match('components/Chat/ChatPanel.tsx')) {
        result = replaceOnce(result, "import { chatPeer } from '../../services/chatPeer';", "import { chatPeer } from '../../services/chatPeer';\nimport { nativeChatClient, operateNativeChatFile } from '../../hybrid/chatPeer';\nimport { useNativeChatDrop } from '../../hybrid/chat-drop';");
        const downloadStart = result.indexOf('  const download = async (message: ChatMessage) => {');
        const downloadEnd = result.indexOf('\n  const handleDragEnter = ', downloadStart);
        if (downloadStart < 0 || downloadEnd < 0) throw new Error('Original chat-file action boundary changed');
        result = replaceOnce(result, result.slice(downloadStart, downloadEnd), '  const download = async (message: ChatMessage) => {\n    try { await operateNativeChatFile(message); } catch (error) { reportChatError(error); }\n  };\n');
        result = replaceBounded(result, '  const [dragging, setDragging]', '\n  const dragDepth = useRef(0);', '');
        result = replaceOnce(result, '  const rootRef = useRef<HTMLDivElement>(null);', '  const rootRef = useRef<HTMLDivElement>(null);\n  const { dragging, selection, clear, cancel } = useNativeChatDrop(rootRef, currentUser.id, friend.id);\n  const droppedFiles = selection?.names.map(name => ({ name })) ?? [];');
        result = replaceBounded(result, '  const handleDragEnter = ', '\n  return (\n    <div ref={rootRef}', `  const confirmDroppedFiles = async () => {
    if (!selection) return;
    clear();
    try { await nativeChatClient().files({ kind: 'send-dropped-files', peer: friend.id, dropId: selection.dropId, generation: selection.generation }); } catch (error) { reportChatError(error); }
  };

  return (
    <div ref={rootRef}`);
        result = replaceOnce(result, ' onDragEnter={handleDragEnter} onDragOver={event => event.preventDefault()} onDragLeave={handleDragLeave} onDrop={handleDrop}', '');
        result = result.replaceAll('onClick={() => setDroppedFiles([])}', 'onClick={cancel}');
        result = replaceOnce(result, "  const [value, setValue] = useState('');", "  const [value, setValue] = useState('');\n  const nativeDraftRef = useRef({ owner: currentUser.id, peer: friend.id, value });\n  nativeDraftRef.current = { owner: currentUser.id, peer: friend.id, value };\n  const nativeSendingRef = useRef(false);\n  const nativeDraftAlive = useRef(true);\n  useEffect(() => { nativeDraftAlive.current = true; return () => { nativeDraftAlive.current = false; }; }, []);");
        result = replaceOnce(result, '  const send = async () => {\n    if (!canSend) return;\n    const text = value;\n    setValue(\'\');\n    setInputHeight(BASE_INPUT_HEIGHT);\n    void play(sendRef.current, { scale: [0.9, 1], ease: springs.press });\n    await chatPeer.sendText(friend.id, text);\n  };', '  const send = async () => {\n    if (!canSend || nativeSendingRef.current) return;\n    const text = value;\n    nativeSendingRef.current = true;\n    try { await chatPeer.sendText(friend.id, text); } catch (error) { reportChatError(error); return; } finally { nativeSendingRef.current = false; }\n    const current = nativeDraftRef.current;\n    if (!nativeDraftAlive.current || current.owner !== currentUser.id || current.peer !== friend.id || current.value !== text) return;\n    setValue(\'\');\n    setInputHeight(BASE_INPUT_HEIGHT);\n    void play(sendRef.current, { scale: [0.9, 1], ease: springs.press });\n  };');
        result = replaceOnce(result, 'void chatPeer.open(friend.id);', 'void chatPeer.open(friend.id).catch(reportChatError);');
        result = replaceOnce(result, 'void chatPeer.markVisibleAsRead(friend.id);', 'void chatPeer.markVisibleAsRead(friend.id).catch(reportChatError);');
        if (nativeStreamOnly) result = desktopAdapter(result, '../../hybrid/platform');
      } else if (match('components/Settings/MicTestPanel.tsx')) {
        result = replaceOnce(result, "import { animate, utils, springs, prefersReducedMotion } from '../../lib/anime';", "import { animate, utils, springs, prefersReducedMotion } from '../../lib/anime';\nimport { useNativeMicTestPresentation } from '../../hybrid/mic-test-presentation';");
        result = replaceOnce(result, '  const [playing, setPlaying] = useState(false);', '  const [playing, setPlaying] = useState(false);\n  useNativeMicTestPresentation(setStage, setIssue, setDuration, setPosition, setPlaying);');
      } else if (match('components/Stream/StreamPicker.tsx')) {
        result = replaceOnce(result, "import { useAppStore } from '../../store/useAppStore'", "import { NativePickerSurface, useNativePickerPresentation, type NativePickerSource } from '../../hybrid/stream-picker-view'");
        result = replaceBounded(result, 'interface Source {', '\ninterface StreamPickerProps {', 'type Source = NativePickerSource\n\ninterface StreamPickerProps {');
        result = replaceOnce(result, "  onSelect: (sourceId: string, quality: 'low' | 'medium' | 'high' | 'camera', includeAudio: boolean, allowRemoteControl: boolean) => void", "  onSelect: (sourceId: string, quality: 'low' | 'medium' | 'high' | 'camera', includeAudio: boolean, allowRemoteControl: boolean) => void | Promise<void>");
        result = replaceOnce(result, '  const [sources, setSources] = useState<Source[]>([])\n', '');
         result = replaceOnce(result, '  const [allowRemoteControl, setAllowRemoteControl] = useState(() => useAppStore.getState().isStreamRemoteControlAllowed)\n  const [loading, setLoading] = useState(true)', "  const [allowRemoteControl, setAllowRemoteControl] = useState(false)\n  const [submitting, setSubmitting] = useState(false)\n  const submissionRef = useRef(false)\n  const [selectionError, setSelectionError] = useState<unknown>(null)\n  const { sources, loading, error: inventoryError, refreshSources } = useNativePickerPresentation(activeTab, selectedSourceId)\n  const error = selectionError ?? inventoryError");
         result = replaceBounded(result, '  useEffect(() => {\n    setSelectedSourceId(null)', '\n  const pairedSources = useMemo(() => {', '  useEffect(() => {\n    setSelectedSourceId(null)\n  }, [activeTab, sources])\n\n  const pairedSources = useMemo(() => {');
         for (const tab of ['screen', 'window', 'camera']) {
           result = replaceOnce(result, `onClick={() => setActiveTab('${tab}')}`, `disabled={submitting}\n          onClick={() => { setSelectionError(null); setActiveTab('${tab}') }}`);
         }
         result = replaceOnce(result, 'onClick={() => setSelectedSourceId(src.id)}', 'disabled={submitting}\n                          onClick={() => { setSelectionError(null); setSelectedSourceId(src.id) }}');
        result = replaceOnce(result, '  allowRemoteControl,\n  onToggleRemoteControl,', '  allowRemoteControl,\n  controlDisabled,\n  onToggleRemoteControl,');
        result = replaceOnce(result, '  allowRemoteControl: boolean\n  onToggleRemoteControl:', '  allowRemoteControl: boolean\n  controlDisabled: boolean\n  onToggleRemoteControl:');
        result = replaceOnce(result, '                    allowRemoteControl={allowRemoteControl}\n                    onToggleRemoteControl=', '                    allowRemoteControl={allowRemoteControl}\n                    controlDisabled={submitting}\n                    onToggleRemoteControl=');
        result = replaceOnce(result, 'checked={allowRemoteControl}\n              onChange=', 'checked={allowRemoteControl}\n              disabled={controlDisabled}\n              onChange=');
        result = replaceOnce(result, "{t('stream.noSources', 'источники не найдены')}", "{error ? t('validation.connectionError') : t('stream.noSources', 'источники не найдены')}");
        result = replaceBounded(result, '                            {src.thumbnail ? (', '                            {isSelected && (', '                            <NativePickerSurface source={src} />\n                            {isSelected && (');
         result = replaceOnce(result, 'disabled={!selectedSourceId}', 'disabled={loading || submitting || !!inventoryError || !selectedSourceId}');
        result = replaceOnce(result, '      <div className="mt-4 pt-4 border-t border-[#303035]/70 flex flex-col items-center">', '      <div className="mt-4 pt-4 border-t border-[#303035]/70 flex flex-col items-center">\n        {!!error && <span role="alert" className="text-xs text-textMuted mb-3">{t(\'validation.connectionError\')}</span>}');
         result = replaceBounded(result, '          onClick={() => {\n            if (selectedSourceId)', '\n          className={`w-full py-3', "          onClick={async () => {\n            if (!selectedSourceId || submissionRef.current || loading || inventoryError || !sources.some(source => source.id === selectedSourceId)) return\n            submissionRef.current = true\n            setSubmitting(true)\n            try {\n              const isCam = selectedSourceId.startsWith('camera:')\n              await onSelect(selectedSourceId, isCam ? 'camera' : effectiveQuality, isCam ? false : includeAudio, isCam ? false : allowRemoteControl)\n            } catch (error) { setSelectedSourceId(null); setSelectionError(error); refreshSources() } finally { submissionRef.current = false; setSubmitting(false) }\n          }}\n          className={`w-full py-3");
        if (/navigator\.mediaDevices|getDesktopSources|toDataURL|createElement\('video'\)/.test(result)) throw new Error('Browser picker survived native UI transform');
      } else if (nativeStreamOnly) {
        result = replaceOnce(result, "import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'", "import { useLayoutEffect, useRef, useState } from 'react'");
        result = replaceBounded(result, "import { webrtcService } from '../../services/webrtc'", 'const StreamLoadingDots =', "import { NativeStreamSurface } from '../../hybrid/stream-surface'\nimport { useNativeRemoteControlSurface } from '../../hybrid/rc-surface'\n\nconst StreamLoadingDots =");
        result = replaceOnce(result, '  stream: MediaStream | null\n', '');
        result = replaceOnce(result, '  user,\n  stream,\n', '  user,\n');
        result = replaceBounded(result, '  const videoRef = useRef<HTMLVideoElement | null>(null)', '  const compactPill = cardSize.w <= 200', "  const [hasFirstFrame, setHasFirstFrame] = useState(false)\n  const isLocal = useAppStore((state) => state.currentUser?.id === user.id)\n  useNativeRemoteControlSurface(rootRef, user.id, !!isFullscreen, isLocal)\n  const mode = isFullscreen ? 'fullscreen' : (isFocused ? 'focused' : 'normal')\n  const compactPill = cardSize.w <= 200");
        result = replaceBounded(result, '  const isRemoteControlRevoked =', '  useLayoutEffect(() => {\n    const el = rootRef.current', '  const isCursorClipped = useAppStore((state) => state.isRemoteControlCursorHidden)\n\n  useLayoutEffect(() => {\n    const el = rootRef.current');
        result = replaceBounded(result, '          {snapshot ? (', '          <div className="absolute inset-0 bg-black/40" />', '          <NativeStreamSurface userId={user.id} thumbnail onReady={setHasFirstFrame} />\n          <div className="absolute inset-0 bg-black/40" />');
        result = replaceOnce(result, '{!snapshot && <StreamLoadingDots', '{!hasFirstFrame && <StreamLoadingDots');
        result = replaceBounded(result, '        {isCapturing && (\n          <video', "            style={{ display: 'none' }}\n          />\n        )}\n", '');
        result = replaceBounded(result, '        <video\n          ref={videoRef}', '\n        />\n      </div>\n\n      {isFullscreen && isRemoteControlling', '        <NativeStreamSurface userId={user.id} onReady={setHasFirstFrame} onRatioChange={onRatioChange} />\n      </div>\n\n      {isFullscreen && isRemoteControlling');
        if (/<video\b|\.srcObject|PointerLock|windowControls|webrtcService/.test(result)) throw new Error('Browser stream surface survived native card transform');
      } else {
        result = replaceOnce(result, "import { CornersOut } from '@phosphor-icons/react'", "import { CornersOut } from '@phosphor-icons/react'\nimport { NativeProbeSurface, hasNativeProbeStream } from '../../hybrid/NativeProbeSurface'");
        result = replaceOnce(result, "import { NativeProbeSurface, hasNativeProbeStream } from '../../hybrid/NativeProbeSurface'", "import { NativeProbeSurface, hasNativeProbeStream } from '../../hybrid/NativeProbeSurface'\nimport { NativeStreamSurface } from '../../hybrid/stream-surface'\nimport { isHybridNativePresentation } from '../../hybrid/prototype'");
        result = replaceOnce(result, "import { isHybridNativePresentation } from '../../hybrid/prototype'", "import { isHybridNativePresentation } from '../../hybrid/prototype'\nimport { useNativeRemoteControlSurface } from '../../hybrid/rc-surface'");
        result = replaceOnce(result, '  const isLocal = user.id === currentUserId', '  const isLocal = user.id === currentUserId\n  useNativeRemoteControlSurface(rootRef, user.id, !!isFullscreen, isLocal)');
        for (const anchor of [
          '  const clipCursorToVideo = useCallback(() => {',
          '  useEffect(() => {\n    if (!isRemoteControlling) {',
          '  useEffect(() => {\n    if (!isRemoteControlling || !isFullscreen || !isCursorClipped) return',
          '  useEffect(() => {\n    const handleLockChange = () => {',
          '  useEffect(() => {\n    if (!isFullscreen || isLocal) {',
          '  useEffect(() => {\n    if (isLocal || !isRemoteControlling) return',
          '  useEffect(() => {\n    return () => {\n      if (moveThrottleTimer.current) {',
          '  useEffect(() => {\n    const handleBlur = () => {',
          '  useEffect(() => {\n    if (!isFullscreen || isLocal || !isRemoteControlling) return',
          '  const handleMouseMove = (e: React.MouseEvent<HTMLVideoElement>) => {',
          '  const handleMouseDown = (e: React.MouseEvent<HTMLVideoElement>) => {',
          '  const handleMouseUp = (e: React.MouseEvent<HTMLVideoElement>) => {',
          '  const handleWheel = (e: React.WheelEvent<HTMLVideoElement>) => {'
        ]) {
          const newline = anchor.indexOf('\n');
          const after = newline < 0 ? anchor + '\n    if (isHybridNativePresentation()) return' : anchor.slice(0, newline) + '\n    if (isHybridNativePresentation()) return' + anchor.slice(newline);
          result = replaceOnce(result, anchor, after);
        }
        result = replaceOnce(result, '    if (isLocal || !stream) return', '    if (isHybridNativePresentation() || hasNativeProbeStream(user.id) || isLocal || !stream) return');
        result = replaceOnce(result, '    const tracks = stream ? stream.getVideoTracks() : []', '    if (isHybridNativePresentation()) return null\n    const tracks = stream ? stream.getVideoTracks() : []');
        result = replaceOnce(result, "    if (mode !== 'normal') {", "    if (hasNativeProbeStream(user.id)) return\n    if (mode !== 'normal') {");
        result = replaceOnce(result, "    if (mode === 'normal' || isLocal) return\n    webrtcService.enforceVideoZeroPlayoutDelay", "    if (hasNativeProbeStream(user.id) || mode === 'normal' || isLocal) return\n    webrtcService.enforceVideoZeroPlayoutDelay");
        result = replaceOnce(result, '    setHasFirstFrame(false)\n  }, [stream])', '    if (!hasNativeProbeStream(user.id)) setHasFirstFrame(false)\n  }, [stream])');
        result = replaceOnce(result, '          {snapshot ? (', '          {hasNativeProbeStream(user.id) ? (\n            <NativeProbeSurface userId={user.id} thumbnail onReady={setHasFirstFrame} />\n          ) : snapshot ? (');
        result = replaceOnce(result, "{!snapshot && <StreamLoadingDots compact={compactPill}", "{!snapshot && !(hasNativeProbeStream(user.id) && hasFirstFrame) && <StreamLoadingDots compact={compactPill}");
        const videoStart = '        <video\n          ref={videoRef}\n';
        if (result.split(videoStart).length !== 2) throw new Error('Original focused video anchor changed');
        const start = result.indexOf(videoStart);
        const end = result.indexOf('\n        />', start);
        if (end === -1) throw new Error('Original focused video ending changed');
        const video = result.slice(start, end + '\n        />'.length);
        if (!video.includes('object-contain') || !video.includes('onLoadedMetadata')) throw new Error('Original focused video contract changed');
        result = replaceOnce(result, video, '        {hasNativeProbeStream(user.id) ? (\n          <NativeProbeSurface userId={user.id} onReady={setHasFirstFrame} onRatioChange={onRatioChange} />\n        ) : (\n' + video + '\n        )}');
        result = replaceOnce(result, '          {hasNativeProbeStream(user.id) ? (', '          {isHybridNativePresentation() ? (\n            <NativeStreamSurface userId={user.id} thumbnail onReady={setHasFirstFrame} />\n          ) : hasNativeProbeStream(user.id) ? (');
        result = replaceOnce(result, '        {hasNativeProbeStream(user.id) ? (', '        {isHybridNativePresentation() ? (\n          <NativeStreamSurface userId={user.id} onReady={setHasFirstFrame} onRatioChange={onRatioChange} />\n        ) : hasNativeProbeStream(user.id) ? (');
        result = replaceOnce(result, "    if (hasNativeProbeStream(user.id)) return\n    if (mode !== 'normal')", "    if (isHybridNativePresentation() || hasNativeProbeStream(user.id)) return\n    if (mode !== 'normal')");
        result = replaceOnce(result, '    if (isCapturing && captureVideoRef.current && stream)', '    if (!isHybridNativePresentation() && isCapturing && captureVideoRef.current && stream)');
        result = replaceOnce(result, "    if (mode === 'normal' || !videoRef.current) return", "    if (isHybridNativePresentation() || mode === 'normal' || !videoRef.current) return");
        result = replaceOnce(result, "    if (hasNativeProbeStream(user.id) || mode === 'normal' || isLocal) return", "    if (isHybridNativePresentation() || hasNativeProbeStream(user.id) || mode === 'normal' || isLocal) return");
        result = replaceOnce(result, '    if (!hasNativeProbeStream(user.id)) setHasFirstFrame(false)', '    if (!isHybridNativePresentation() && !hasNativeProbeStream(user.id)) setHasFirstFrame(false)');
        result = replaceOnce(result, '{!snapshot && !(hasNativeProbeStream(user.id) && hasFirstFrame)', '{!snapshot && !((isHybridNativePresentation() || hasNativeProbeStream(user.id)) && hasFirstFrame)');
      }
      return { code: result, map: null };
    },
    transformIndexHtml: {
      order: 'pre',
      handler(html) {
        if (!html.includes('src="/src/main.tsx"')) throw new Error('Original renderer entry changed');
        return html.replace(/\s*<meta http-equiv="Content-Security-Policy"[^>]+>/, '').replace('src="/src/main.tsx"', 'src="/src/hybrid/main.tsx"');
      }
    },
    generateBundle() {
      for (const id of this.getModuleIds()) {
        const normalized = id.replaceAll('\\', '/').split('?')[0];
        if (/\/services\/(signalr|webrtc|chatPeer)\.ts$|\/chat\/(chatDb|chatCrypto)\.ts$|\/src\/(main|preload)\//.test(normalized)) {
          throw new Error('Legacy engine entered hybrid prototype bundle: ' + normalized);
        }
        if (productionFrontend && /\/hybrid\/(NativeVideoProbe|NativeLayoutProbe|NativeProbeSurface|probe-session)\.(ts|tsx)$/.test(normalized)) throw new Error('Fixture entered production renderer bundle: ' + normalized);
      }
    }
  };
}
