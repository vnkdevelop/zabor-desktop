import { useState, useEffect, useLayoutEffect, useRef, useMemo, useCallback, memo } from 'react';
import { createPortal } from 'react-dom';
import { Gear as Settings, Microphone as Mic, MicrophoneSlash as MicOff, Headphones, PhoneCall as Phone, Eye, EyeSlash as EyeOff, UserMinus, UserMinus as UserX, Camera, Check, X, SignOut as LogOut, UserPlus, Envelope as Mail, PencilSimple as Edit2, SpeakerHigh as Volume2, SpeakerSlash, PhoneDisconnect as PhoneOff, Users, SignOut as LeaveIcon, Crown, Globe, Trophy, Plus, Key, Copy, UserCircleMinus, UserCheck, Desktop, CornersIn, CornersOut, CursorClick, Sparkle, Trash, ArrowsClockwise, ChatCircle, Info, Bug } from '@phosphor-icons/react';
import { useTranslation, Trans } from 'react-i18next';

import { useAppStore, User, VoiceChannel } from './store/useAppStore';
import { useSpeakingStore } from './store/useSpeakingStore';
import { signalRService, type AudioSettingsPayload } from './services/signalr';
import { webrtc, CalibrationError } from './services/webrtc';
import { isPackedGif, packGif, unpackGif, getDisplaySrc, getStaticFrameSync, preloadStaticFrame } from './utils/avatar';
import i18n from './i18n';

import { ACHIEVEMENTS, getAchievementDef, formatProgress, AchievementsPayload, getProgressPercent, AchievementDef } from './achievements';
import { formatLastOnline } from './utils/presence';

import { TitleBar } from './components/Layout/TitleBar';
import { Md3Slider } from './components/Shared/Md3Slider';
import { Md3Switch } from './components/Shared/Md3Switch';
import { GlassSelect } from './components/Shared/GlassSelect';
import { AvatarImg } from './components/Shared/AvatarImg';
import { PingIndicator } from './components/Shared/PingIndicator';
import { KeyFigures, shortKeyCode } from './components/Shared/KeyFigures';
import { StreamPicker } from './components/Stream/StreamPicker';
import { RemoteControlPill } from './components/Stream/RemoteControlPill';
import { RC_OP_PING, RC_OP_RESET, RC_OP_START, RC_OP_STOP } from './services/remoteControl';
import { StreamCard } from './components/Stream/StreamCard';
import { NoiseSuppressionSettings, type CalibrationPhase, type SmartNoiseModel } from './components/Settings/NoiseSuppressionSettings';
import { MIC_TEST_PANEL_GAP_PX, MicTestPanel } from './components/Settings/MicTestPanel';
import { AccountSettingsTab } from './components/Settings/AccountSettingsTab';
import { AuthScreen, type AuthStep, type LoginAvailabilityResult } from './components/Auth/AuthScreen';
import { UpdateModal } from './components/Modals/UpdateModal';
import { ChatPanel, chatErrorKey, copyText } from './components/Chat/ChatPanel';
import { ActiveSessionPip } from './components/Chat/ActiveSessionPip';
import { chatPeer } from './services/chatPeer';
import { useChatStore } from './store/useChatStore';
import { animate, play, enter, createTimeline, stagger, utils, springs, EASE, EASE_OUT, EASE_IN, DUR, prefersReducedMotion, spring } from './lib/anime';
import { usePresence } from './hooks/usePresence';

const lastNonZeroUserVolumes = new Map<string, number>();
const lastNonZeroVolumes = new Map<string, number>();

const DEFAULT_CHANNEL_MAX_USERS = 8;

const getChannelMaxUsers = (ch?: VoiceChannel | null): number => {
  const max = ch?.maxUsers;
  return typeof max === 'number' && max > 0 ? max : DEFAULT_CHANNEL_MAX_USERS;
};

const DROP_SPRING = spring({ stiffness: 55, damping: 14, mass: 1 });

function ModalOverlay({ open, children }: { open: boolean; children: React.ReactNode }) {
  const lastChildrenRef = useRef(children);
  if (open) lastChildrenRef.current = children;
  const { mounted, ref } = usePresence(open, {
    onEnter: (el) => {
      const panel = el.querySelector<HTMLElement>('.glass-modal');
      if (prefersReducedMotion()) {
        utils.set(el, { opacity: 1 });
        if (panel) utils.set(panel, { opacity: 1, scale: 1, translateY: 0 });
        return;
      }
      utils.set(el, { opacity: 0 });
      if (panel) utils.set(panel, { opacity: 0, scale: 0.96, translateY: 8 });
      const tl = createTimeline();
      tl.add(el, { opacity: [0, 1], duration: DUR.slow, ease: EASE }, 0);
      if (panel) tl.add(panel, { opacity: [0, 1], scale: [0.96, 1], translateY: [8, 0], duration: DUR.slow, ease: EASE }, 0);
    },
    onExit: (el) => {
      const panel = el.querySelector<HTMLElement>('.glass-modal');
      return Promise.all([
        play(el, { opacity: [1, 0], duration: 160, ease: EASE }),
        panel ? play(panel, { opacity: [1, 0], scale: [1, 0.97], duration: 160, ease: EASE }) : Promise.resolve(),
      ]).then(() => undefined);
    },
  });
  if (!mounted) return null;
  return (
    <div ref={ref} className="fixed inset-0 z-[100000] bg-black/70 backdrop-blur-md flex items-center justify-center p-3 pt-[3.75rem]" style={{ opacity: 0, willChange: 'opacity' }}>
      {open ? children : lastChildrenRef.current}
    </div>
  );
}

function Toast({ open, children }: { open: boolean; children: React.ReactNode }) {
  const lastChildrenRef = useRef(children);
  if (open) lastChildrenRef.current = children;
  const { mounted, ref } = usePresence(open, {
    onEnter: (el) => {
      const icon = el.querySelector<HTMLElement>('[data-toast-icon]');
      if (prefersReducedMotion()) {
        utils.set(el, { opacity: 1, translateY: 0 });
        if (icon) utils.set(icon, { scale: 1 });
        return;
      }
      utils.set(el, { opacity: 0, translateY: 40 });
      void play(el, { opacity: [0, 1], translateY: [40, 0], ease: springs.card });
      if (icon) {
        utils.set(icon, { scale: 0 });
        void play(icon, { scale: [0, 1], ease: springs.pop, delay: 80 });
      }
    },
    onExit: (el) => play(el, { opacity: [1, 0], translateY: [0, 24], duration: DUR.base, ease: 'inCubic' }),
  });
  if (!mounted) return null;
  return (
    <div className="fixed bottom-10 left-1/2 -translate-x-1/2 z-[1000000]">
      <div ref={ref} style={{ opacity: 0, willChange: 'transform, opacity' }}>
        {open ? children : lastChildrenRef.current}
      </div>
    </div>
  );
}

const VoiceUserCard = memo(({ user, cardSize, isIdle, t, handleContextMenu, webrtcConnections, currentUserId }: {
  user: User;
  cardSize: any;
  isIdle: boolean;
  t: any;
  handleContextMenu: any;
  webrtcConnections: any;
  currentUserId: string | undefined;
}) => {
  const isSpeaking = useSpeakingStore(state => state.speaking[user.id] ?? false);
  const isLocal = user.id === currentUserId;
  const isConnected = webrtcConnections[user.id] || isLocal;

  return (
    <div onContextMenu={e => handleContextMenu(e, 'voiceUser', user)}
      className={`relative flex flex-col items-center justify-center cursor-pointer transition-all duration-200 overflow-hidden shrink-0 hover:-translate-y-1 animate-avatar-in
        ${(isSpeaking && isConnected) ? 'shadow-[inset_0_0_0_3px_#3BA55C,inset_0_0_0_5px_#181818,0_10px_15px_-3px_rgba(0,0,0,0.5)] z-10' : ''}`}
      style={{ backgroundColor: user.avatarColor, width: `${cardSize.w}px`, height: `${cardSize.h}px`, borderRadius: '24px' }}>
      <div className="relative" style={{ width: `${cardSize.avatarSize}px`, height: `${cardSize.avatarSize}px`, marginBottom: cardSize.avatarSize <= 48 ? '4px' : '16px' }}>
        <AvatarImg src={user.avatarBase64} size={cardSize.avatarSize} bgColor="transparent" />
      </div>
      {(!webrtcConnections[user.id] && !isLocal) && (
        <div className="absolute inset-0 bg-black/40 flex flex-col items-center justify-center z-20 backdrop-blur-[2px]" style={{ borderRadius: '24px' }}>
          <div className="flex gap-2.5">
            <div className="w-3 h-3 bg-primary/90 rounded-full animate-pulse" />
            <div className="w-3 h-3 bg-primary/90 rounded-full animate-pulse" style={{ animationDelay: '0.15s' }} />
            <div className="w-3 h-3 bg-primary/90 rounded-full animate-pulse" style={{ animationDelay: '0.3s' }} />
          </div>
        </div>
      )}
      {isConnected && (
        <div className={`absolute ${cardSize.avatarSize <= 48 ? 'bottom-2' : 'bottom-4'} left-1/2 -translate-x-1/2 transition-all duration-300 ${isIdle ? 'translate-y-8 opacity-0 pointer-events-none' : 'translate-y-0 opacity-100'}`}>
          <div className={`bg-[#09090B]/80 backdrop-blur-md border border-[#303035]/50 rounded-full flex items-center gap-1.5 whitespace-nowrap ${cardSize.avatarSize <= 48 ? 'px-2 py-0.5' : 'px-4 py-1.5'
            }`} style={{ maxWidth: `${cardSize.w - 20}px` }}>
            <span className={`text-white font-bold truncate ${cardSize.avatarSize <= 48 ? 'text-[11px]' : 'text-sm'}`}>{user.displayName}</span>
            {(user.isMuted || user.isServerMuted) && <MicOff weight="bold" size={cardSize.avatarSize <= 48 ? 10 : 14} className="text-danger shrink-0" />}
            {(user.isDeafened || user.isServerDeafened) && <SpeakerSlash weight="bold" size={cardSize.avatarSize <= 48 ? 10 : 14} className="text-danger shrink-0" />}
          </div>
        </div>
      )}
    </div>
  );
});
VoiceUserCard.displayName = 'VoiceUserCard';

const CallUserCard = memo(({ currentCallUser, callStatus, cardSize, webrtcConnections, handleContextMenu, t, isIdle }: {
  currentCallUser: User;
  callStatus: string;
  cardSize: any;
  webrtcConnections: any;
  handleContextMenu: any;
  t: any;
  isIdle: boolean;
}) => {
  const isSpeaking = useSpeakingStore(state => state.speaking[currentCallUser.id] ?? false);
  const isConnected = webrtcConnections[currentCallUser.id];

  return (
    <div
      onContextMenu={e => handleContextMenu(e, 'voiceUser', currentCallUser)}
      className={`relative flex flex-col items-center justify-center overflow-hidden shrink-0 transition-all duration-200 animate-avatar-in
        ${(isSpeaking && callStatus === 'connected' && isConnected)
          ? 'shadow-[inset_0_0_0_3px_#3BA55C,inset_0_0_0_5px_#181818,0_10px_15px_-3px_rgba(0,0,0,0.5)] z-10'
          : ''
        }`}
      style={{
        backgroundColor: currentCallUser.avatarColor,
        width: `${cardSize.w}px`,
        height: `${cardSize.h}px`,
        borderRadius: '24px'
      }}
    >
      <div
        className="relative"
        style={{
          width: `${cardSize.avatarSize}px`,
          height: `${cardSize.avatarSize}px`,
          marginBottom: cardSize.avatarSize <= 48 ? '4px' : '16px'
        }}
      >
        <AvatarImg src={currentCallUser.avatarBase64} size={cardSize.avatarSize} bgColor="transparent" />
      </div>

      {(!isConnected && callStatus !== 'calling') && (
        <div className="absolute inset-0 bg-black/40 flex flex-col items-center justify-center z-20 backdrop-blur-[2px]" style={{ borderRadius: '24px' }}>
          <div className="flex gap-2.5">
            <div className="w-3 h-3 bg-primary/90 rounded-full animate-pulse" />
            <div className="w-3 h-3 bg-primary/90 rounded-full animate-pulse" style={{ animationDelay: '0.15s' }} />
            <div className="w-3 h-3 bg-primary/90 rounded-full animate-pulse" style={{ animationDelay: '0.3s' }} />
          </div>
        </div>
      )}

      {callStatus === 'calling' && (
        <div
          className="absolute inset-0 bg-black/25 flex items-center justify-center"
          style={{ borderRadius: '24px' }}
        >
          <div className="flex gap-2.5">
            <div className="w-3 h-3 bg-white/90 rounded-full animate-bounce" />
            <div className="w-3 h-3 bg-white/90 rounded-full animate-bounce" style={{ animationDelay: '0.15s' }} />
            <div className="w-3 h-3 bg-white/90 rounded-full animate-bounce" style={{ animationDelay: '0.3s' }} />
          </div>
        </div>
      )}

      {(isConnected || callStatus === 'calling') && (
        <div
          className={`absolute ${cardSize.avatarSize <= 48 ? 'bottom-2' : 'bottom-4'} left-1/2 -translate-x-1/2 transition-all duration-300 ${isIdle && callStatus === 'connected'
            ? 'translate-y-8 opacity-0 pointer-events-none'
            : 'translate-y-0 opacity-100'
            }`}
        >
          <div
            className={`bg-[#09090B]/80 backdrop-blur-md border border-[#303035]/50 rounded-full flex items-center gap-1.5 whitespace-nowrap ${cardSize.avatarSize <= 48 ? 'px-2 py-0.5' : 'px-4 py-1.5'}`}
            style={{ maxWidth: `${cardSize.w - 20}px` }}
          >
            <span className={`text-white font-bold truncate ${cardSize.avatarSize <= 48 ? 'text-[11px]' : 'text-sm'}`}>{currentCallUser.displayName}</span>

            {callStatus === 'calling' && (
              <span className="text-textMuted text-xs font-medium">{t('toasts.calling', 'дозвон...')}</span>
            )}

            {callStatus === 'connected' && (currentCallUser.isMuted || currentCallUser.isServerMuted) && (
              <MicOff weight="bold" size={cardSize.avatarSize <= 48 ? 10 : 14} className="text-danger shrink-0" />
            )}
            {callStatus === 'connected' && (currentCallUser.isDeafened || currentCallUser.isServerDeafened) && (
              <SpeakerSlash weight="bold" size={cardSize.avatarSize <= 48 ? 10 : 14} className="text-danger shrink-0" />
            )}
          </div>
        </div>
      )}
    </div>
  );
});
CallUserCard.displayName = 'CallUserCard';

const SpeakingAvatar = memo(({ user, handleContextMenu }: { user: User; handleContextMenu: any }) => {
  const isSpeaking = useSpeakingStore(state => state.speaking[user.id] ?? false);
  return (
    <div className="relative group flex items-center">
      <div
        onContextMenu={e => handleContextMenu(e, 'voiceUser', user)}
        className={`w-12 h-12 rounded-full border-2 transition-all duration-200 overflow-hidden bg-[#121217] relative cursor-pointer ${isSpeaking ? 'border-[#3BA55C] scale-110' : 'border-[#303035]/70'
          }`}
      >
        <AvatarImg src={user.avatarBase64} size={48} bgColor={user.avatarColor} animate={false} />
      </div>
      <div className="absolute left-14 bg-[#09090B]/90 backdrop-blur-md border border-[#303035]/80 px-3.5 py-1.5 rounded-full pointer-events-none opacity-0 -translate-x-3 group-hover:opacity-100 group-hover:translate-x-0 transition-all duration-200 ease-out z-50 whitespace-nowrap">
        <span className="text-white font-bold text-[13px]">{user.displayName}</span>
      </div>
    </div>
  );
});
SpeakingAvatar.displayName = 'SpeakingAvatar';

export default function App() {
  const { t, i18n } = useTranslation();
  const store = useAppStore();
  const reportChatError = (error: unknown) => store.setSystemToast(t(chatErrorKey(error)));

  const [isAuth, setIsAuth] = useState(false);
  const [language, setLanguage] = useState(i18n.language || 'ru');
  const [isLoading, setIsLoading] = useState(false);
  const [activeTab, setActiveTab] = useState<'channels' | 'friends'>('channels');
  const tabIndicatorRef = useRef<HTMLDivElement>(null);
  const tabFillRef = useRef<HTMLDivElement>(null);
  const tabRingRef = useRef<HTMLSpanElement>(null);
  const tabChannelsLabelRef = useRef<HTMLSpanElement>(null);
  const tabFriendsLabelRef = useRef<HTMLSpanElement>(null);
  const prevTabRef = useRef(activeTab);
  useEffect(() => {
    const outer = tabIndicatorRef.current;
    const fill = tabFillRef.current;
    if (!outer || !fill) return;
    const target = activeTab === 'friends' ? outer.offsetWidth + 4 : 0;
    const changed = prevTabRef.current !== activeTab;
    prevTabRef.current = activeTab;
    if (!changed || prefersReducedMotion()) {
      utils.set(outer, { translateX: target });
      utils.set(fill, { scaleX: 1 });
      if (tabRingRef.current) utils.set(tabRingRef.current, { opacity: 0 });
      if (tabChannelsLabelRef.current) utils.set(tabChannelsLabelRef.current, { scale: 1 });
      if (tabFriendsLabelRef.current) utils.set(tabFriendsLabelRef.current, { scale: 1 });
      return;
    }
    utils.remove(outer);
    utils.remove(fill);
    fill.style.transformOrigin = activeTab === 'friends' ? 'right center' : 'left center';
    utils.set(fill, { scaleX: 1 });
    const startX = activeTab === 'friends' ? 0 : outer.offsetWidth + 4;
    const pressX = activeTab === 'friends' ? target + 4 : target - 4;
    animate(outer, { translateX: [startX, pressX, target], duration: 520, ease: 'outCubic' });
    animate(fill, { scaleX: [1, 0.83, 1.04, 0.99, 1], duration: 680, delay: 70, ease: 'inOutSine' });
    if (tabRingRef.current) {
      utils.remove(tabRingRef.current);
      animate(tabRingRef.current, { opacity: [0, 0.6, 0], duration: DUR.slow, ease: EASE_OUT });
    }
    const activeLabel = activeTab === 'friends' ? tabFriendsLabelRef.current : tabChannelsLabelRef.current;
    if (activeLabel) {
      utils.remove(activeLabel);
      animate(activeLabel, { scale: [1, 1.04, 1], duration: DUR.base, ease: springs.pop });
    }
  }, [activeTab]);
  const [showStreamPicker, setShowStreamPicker] = useState(false);
  const [volumeType, setVolumeType] = useState<'voice' | 'stream'>('voice');
  const [showOverlays, setShowOverlays] = useState(true);
  const [callView, setCallView] = useState<'full' | 'chat'>('full');
  const previousCallUserIdRef = useRef<string | null>(null);
  const selectedChatFriendId = useChatStore(state => state.selectedFriendId);
  const selectChatFriend = useChatStore(state => state.selectFriend);
  const unreadChats = useChatStore(state => state.unread);
  const profileKeyState = useChatStore(state => store.selectedProfileUser ? state.keyStates[store.selectedProfileUser.id] : undefined);
  const profileKeyOwn = store.selectedProfileUser?.id === store.currentUser?.id;
  const profileKeyFingerprint = profileKeyOwn ? profileKeyState?.ownFingerprint ?? null : profileKeyState?.pendingFingerprint ?? profileKeyState?.fingerprint ?? null;
  const hasUnreadChats = Object.values(unreadChats).some(Boolean);
  const overlayTimeoutRef = useRef<NodeJS.Timeout | null>(null);
  const [windowSize, setWindowSize] = useState({
    width: typeof window !== 'undefined' ? window.innerWidth : 1280,
    height: typeof window !== 'undefined' ? window.innerHeight : 720
  });

  const [manualUpdateChecking, setManualUpdateChecking] = useState(false);
  const [manualUpdateStatus, setManualUpdateStatus] = useState<string | null>(null);
  const [appVersion, setAppVersion] = useState<string>('');

  useEffect(() => {
    window.windowControls?.getAppVersion?.().then(v => {
      if (v) setAppVersion(v);
    }).catch(() => {});

    const unsubAvailable = window.windowControls?.onUpdateAvailable?.((info) => {
      store.setUpdateInfo(info);
      store.setUpdateStatus('available');
      store.setModal('update', true);
    });

    const unsubProgress = window.windowControls?.onUpdateDownloadProgress?.((progress) => {
      store.setUpdateProgress(progress);
      store.setUpdateStatus('downloading');
    });

    const unsubDownloaded = window.windowControls?.onUpdateDownloaded?.(() => {
      store.setUpdateStatus('downloaded');
    });

    const unsubError = window.windowControls?.onUpdateError?.((err) => {
      store.setUpdateStatus('error');
      store.setUpdateError(err);
    });

    const unsubInstalling = window.windowControls?.onUpdateInstalling?.(() => {
      store.setUpdateStatus('installing');
    });

    const rehydrateUpdate = async (forceOpenAvailable: boolean) => {
      try {
        const snapshot = await window.windowControls?.getUpdateStatus?.();
        if (!snapshot) return;
        if (snapshot.updateInfo) store.setUpdateInfo(snapshot.updateInfo);
        if (snapshot.progress) store.setUpdateProgress(snapshot.progress);
        if (snapshot.error) store.setUpdateError(snapshot.error);
        if (snapshot.status && snapshot.status !== 'idle') {
          store.setUpdateStatus(snapshot.status);
          if (snapshot.status === 'available' && forceOpenAvailable) {
            store.setModal('update', true);
          }
        }
      } catch {}
    };

    rehydrateUpdate(true);

    const onWindowFocus = () => { rehydrateUpdate(false); };
    const onVisibility = () => { if (document.visibilityState === 'visible') rehydrateUpdate(false); };
    window.addEventListener('focus', onWindowFocus);
    document.addEventListener('visibilitychange', onVisibility);

    return () => {
      unsubAvailable?.();
      unsubProgress?.();
      unsubDownloaded?.();
      unsubError?.();
      unsubInstalling?.();
      window.removeEventListener('focus', onWindowFocus);
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, []);

  useEffect(() => {
    const s = store.updateStatus;
    const { modals, setModal } = useAppStore.getState();
    if (s === 'downloaded' || s === 'error') {
      if (!modals.update) setModal('update', true);
    }
  }, [store.updateStatus]);

  const handleManualCheckUpdates = useCallback(async () => {
    setManualUpdateChecking(true);
    setManualUpdateStatus(null);
    try {
      const res = await window.windowControls?.checkForUpdates?.();
      setManualUpdateChecking(false);
      if (res?.updateAvailable && res?.updateInfo) {
        store.setUpdateInfo(res.updateInfo);
        store.setUpdateStatus('available');
        store.setModal('update', true);
        setManualUpdateStatus(t('settings.general.updateAvailableNotice', { version: res.updateInfo.version }));
      } else if (res?.error) {
        setManualUpdateStatus(t('settings.general.checkFailed'));
      } else {
        setManualUpdateStatus(t('settings.general.latestVersionInstalled'));
      }
    } catch {
      setManualUpdateChecking(false);
      setManualUpdateStatus(t('settings.general.checkFailed'));
    }
  }, [t, store]);

  useEffect(() => {
    const handleResize = () => {
      setWindowSize({ width: window.innerWidth, height: window.innerHeight });
    };
    window.addEventListener('resize', handleResize);
    return () => window.removeEventListener('resize', handleResize);
  }, []);

  useEffect(() => {
    if (store.isStreamFullscreen) {
      setShowOverlays(true);
      if (overlayTimeoutRef.current) clearTimeout(overlayTimeoutRef.current);
      if (!store.isRemoteControlling) {
        overlayTimeoutRef.current = setTimeout(() => {
          setShowOverlays(false);
        }, 3000);
      }

      const onMove = () => {
        setShowOverlays(true);
        if (overlayTimeoutRef.current) clearTimeout(overlayTimeoutRef.current);
        if (!store.isRemoteControlling) {
          overlayTimeoutRef.current = setTimeout(() => {
            setShowOverlays(false);
          }, 3000);
        }
      };
      window.addEventListener('mousemove', onMove);
      return () => {
        window.removeEventListener('mousemove', onMove);
        if (overlayTimeoutRef.current) clearTimeout(overlayTimeoutRef.current);
      };
    } else {
      setShowOverlays(true);
    }
    return undefined;
  }, [store.isStreamFullscreen, store.isRemoteControlling]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (store.isRemoteControlling || useAppStore.getState().isRemoteControlling) return;
      if (!document.hasFocus() || event.repeat) return;
      const target = event.target as HTMLElement | null;
      if (target && (target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName))) return;
      if (event.code === 'KeyF' && !event.ctrlKey && !event.metaKey && !event.altKey) {
        if (!store.activeStreamId) return;
        event.preventDefault();
        store.setStreamFullscreen(!store.isStreamFullscreen);
      } else if (event.key === 'Escape' && store.isStreamFullscreen) {
        event.preventDefault();
        store.setStreamFullscreen(false);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [store.activeStreamId, store.isStreamFullscreen, store.setStreamFullscreen, store.isRemoteControlling]);

  const [serverConnected, setServerConnected] = useState(false);
  const [showErrorText, setShowErrorText] = useState(false);
  const [showInitConnectionError, setShowInitConnectionError] = useState(false);
  const [showReconnectingOverlay, setShowReconnectingOverlay] = useState(false);
  const [appLoading, setAppLoading] = useState(true);
  const [loadingFadeOut, setLoadingFadeOut] = useState(false);
  const disconnectTimerRef = useRef<NodeJS.Timeout | null>(null);

  const [login, setLogin] = useState('');
  const [password, setPassword] = useState('');
  const [showPassword, setShowPassword] = useState(false);
  const [authStep, setAuthStep] = useState<AuthStep>('login');
  const [error, setError] = useState('');
  const [captchaData, setCaptchaData] = useState<{ id: string; imageBase64: string } | null>(null);
  const [captchaAnswer, setCaptchaAnswer] = useState('');
  const [isCaptchaLoading, setIsCaptchaLoading] = useState(false);

  const [displayName, setDisplayName] = useState('');
  const [avatarBase64, setAvatarBase64] = useState<string | null>(null);
  const [avatarColor, setAvatarColor] = useState<string>('#C81E70');
  const [editProfileDisplayName, setEditProfileDisplayName] = useState('');
  const [editProfileAvatarBase64, setEditProfileAvatarBase64] = useState<string | null>(null);
  const [editProfileAvatarColor, setEditProfileAvatarColor] = useState<string>('#C81E70');
  const [editProfileAboutMe, setEditProfileAboutMe] = useState('');
  const [isEditingProfile, setIsEditingProfile] = useState(false);
  const [isLoginCopied, setIsLoginCopied] = useState(false);
  const [showProfileKey, setShowProfileKey] = useState(false);
  const [showProfileKeyDetails, setShowProfileKeyDetails] = useState(false);

  useEffect(() => {
    if (!store.modals.profile) {
      setShowProfileKey(false);
      setShowProfileKeyDetails(false);
    }
  }, [store.modals.profile]);

  const [newChannelName, setNewChannelName] = useState('');
  const [editChannelName, setEditChannelName] = useState('');
  const [editChannelId, setEditChannelId] = useState<string | null>(null);

  useEffect(() => {
    if (store.modals.channelEdit && editChannelId && !store.channels.some(channel => channel.id === editChannelId)) {
      store.setModal('channelEdit', false);
    }
  }, [store.modals.channelEdit, store.channels, store.setModal, editChannelId]);

  const [friendName, setFriendName] = useState('');
  const [friendRequestStatus, setFriendRequestStatus] = useState<'idle' | 'loading' | 'sent' | 'notfound' | 'alreadyfriend'>('idle');
  const [profileFriendRequestStatus, setProfileFriendRequestStatus] = useState<'idle' | 'loading' | 'sent'>('idle');
  const [newPassword, setNewPassword] = useState('');
  const [showPrivacyPass, setShowPrivacyPass] = useState(false);
  const [privacyError, setPrivacyError] = useState('');
  const [privacyStep, setPrivacyStep] = useState<'input' | 'confirm'>('input');
  const [isChangingPassword, setIsChangingPassword] = useState(false);
  const [offlineToast, setOfflineToast] = useState<string | null>(null);

  const [volumeUser, setVolumeUser] = useState<User | null>(null);
  const [volumeUserValue, setVolumeUserValue] = useState<number>(100);

  const [inputVolume, setInputVolume] = useState(100);
  const [outputVolume, setOutputVolume] = useState(100);
  const [audioDevices, setAudioDevices] = useState<{ inputs: MediaDeviceInfo[], outputs: MediaDeviceInfo[] }>({ inputs: [], outputs: [] });
  const [selectedInput, setSelectedInput] = useState('default');
  const [selectedOutput, setSelectedOutput] = useState('default');
  const [noiseSuppression, setNoiseSuppression] = useState(() => {
    if (webrtc.isUltraLowLatency()) return false;
    return webrtc.isNoiseSuppressionEnabled();
  });
  const [micThresholdMode, setMicThresholdMode] = useState<'auto' | 'manual'>('auto');
  const [manualThresholdValue, setManualThresholdValue] = useState(-42);
  const [smartNoiseModel, setSmartNoiseModel] = useState<SmartNoiseModel>(() => webrtc.getSmartNoiseModel());
  const [suppressionStrength, setSuppressionStrength] = useState(() => webrtc.getSuppressionStrength());
  const [speechAnalyzerEnabled, setSpeechAnalyzerEnabled] = useState(() => {
    if (webrtc.isUltraLowLatency()) return false;
    return webrtc.isSpeechAnalyzerEnabled();
  });
  const [echoCancellationEnabled, setEchoCancellationEnabled] = useState(() => {
    if (webrtc.isUltraLowLatency()) return false;
    return webrtc.isEchoCancellationEnabled();
  });
  const [ultraLowLatency, setUltraLowLatency] = useState(() => webrtc.isUltraLowLatency());
  const [isSwitchingChannel, setIsSwitchingChannel] = useState(false);
  const [autoLaunch, setAutoLaunch] = useState(false);
  const [minimizeToTray, setMinimizeToTray] = useState(true);
  const [desktopSettingsLoaded, setDesktopSettingsLoaded] = useState(false);

  const [contextMenu, setContextMenu] = useState<{
    visible: boolean; x: number; y: number;
    type: 'channel' | 'friend' | 'voiceUser' | 'channelMember' | 'stream'; item: any;
  } | null>(null);
  const contextMenuRef = useRef<HTMLDivElement | null>(null);
  const ctxMenuSnapshotRef = useRef(contextMenu);
  if (contextMenu?.visible) ctxMenuSnapshotRef.current = contextMenu;
  const ctxMenuPresence = usePresence(!!contextMenu?.visible, {
    onEnter: (el) => {
      const rows = Array.from(el.querySelectorAll<HTMLElement>('[data-ctx-row]'));
      if (prefersReducedMotion()) {
        utils.set(el, { opacity: 1, translateY: 0, scale: 1 });
        if (rows.length) utils.set(rows, { opacity: 1, translateX: 0 });
        return;
      }
      utils.set(el, { opacity: 0, translateY: -6, scale: 0.96 });
      if (rows.length) utils.set(rows, { opacity: 0, translateX: -6 });
      const tl = createTimeline();
      tl.add(el, { opacity: [0, 1], translateY: [-6, 0], scale: [0.96, 1], duration: DUR.base, ease: EASE_OUT }, 0);
      if (rows.length) tl.add(rows, { opacity: [0, 1], translateX: [-6, 0], duration: 200, ease: EASE_OUT, delay: stagger(26) }, 40);
    },
    onExit: (el) => play(el, { opacity: [1, 0], scale: [1, 0.96], duration: DUR.micro, ease: EASE }),
  });
  const setContextMenuRef = useCallback((el: HTMLDivElement | null) => {
    contextMenuRef.current = el;
    (ctxMenuPresence.ref as React.MutableRefObject<HTMLDivElement | null>).current = el;
  }, [ctxMenuPresence.ref]);
  const ctxMenuData = contextMenu ?? ctxMenuSnapshotRef.current;
  const [showInvitesPanel, setShowInvitesPanel] = useState(false);
  const [settingsTab, setSettingsTab] = useState<'general' | 'audio' | 'privacy' | 'account'>('general');
  const [relayOnlyIce, setRelayOnlyIce] = useState(() => webrtc.isRelayOnlyIce());
  const [showDeleteAccountModal, setShowDeleteAccountModal] = useState(false);
  const [showBugReportModal, setShowBugReportModal] = useState(false);
  const [isCompressingAvatar, setIsCompressingAvatar] = useState(false);
  const [bugReportNote, setBugReportNote] = useState('');
  const [isSendingBugReport, setIsSendingBugReport] = useState(false);
  const [deleteConfirmText, setDeleteConfirmText] = useState('');
  const [deleteAccountError, setDeleteAccountError] = useState('');
  const [isDeletingAccount, setIsDeletingAccount] = useState(false);
  const [micTestPanelHeight, setMicTestPanelHeight] = useState(0);
  const micTestPanelOpen = noiseSuppression && settingsTab === 'audio';
  const micTestPanelReserve = micTestPanelOpen && micTestPanelHeight > 0 ? micTestPanelHeight + MIC_TEST_PANEL_GAP_PX : 0;
  const [isCalibrating, setIsCalibrating] = useState(false);
  const [calibrationCountdown, setCalibrationCountdown] = useState(10);
  const [calibrationPhase, setCalibrationPhase] = useState<CalibrationPhase>('idle');
  const [calibrationSuccess, setCalibrationSuccess] = useState(false);
  const [inviteFriendSearch, setInviteFriendSearch] = useState('');
  const [sentInvites, setSentInvites] = useState<Set<string>>(new Set());
  const [inviteLoadingChannelId, setInviteLoadingChannelId] = useState<string | null>(null);
  const [isChannelMembersLoading, setIsChannelMembersLoading] = useState(false);
  const [channelMembersError, setChannelMembersError] = useState(false);
  const [channelFullMax, setChannelFullMax] = useState(DEFAULT_CHANNEL_MAX_USERS);
  const inviteRequestIdRef = useRef(0);
  const membersRequestIdRef = useRef(0);
  const lastInviteChannelRef = useRef<string | null>(store.currentChannelId);

  const addSentInvite = useCallback((userId: string) => {
    setSentInvites(prev => new Set(prev).add(userId));
    setTimeout(() => {
      setSentInvites(prev => {
        const next = new Set(prev);
        next.delete(userId);
        return next;
      });
    }, 30000);
  }, []);

  const removeSentInvite = useCallback((userId: string) => {
    setSentInvites(prev => {
      const next = new Set(prev);
      next.delete(userId);
      return next;
    });
  }, []);

  useEffect(() => {
    const channelChanged = lastInviteChannelRef.current !== store.currentChannelId;
    lastInviteChannelRef.current = store.currentChannelId;
    setSentInvites(prev => {
      if (prev.size === 0) return prev;
      if (channelChanged || store.currentChannelId === null) return new Set();
      const voiceUserIds = new Set(store.voiceUsers.map(user => user.id));
      const next = new Set(prev);
      let changed = false;
      for (const id of prev) {
        if (voiceUserIds.has(id)) {
          next.delete(id);
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, [store.voiceUsers, store.currentChannelId]);

  useEffect(() => {
    setProfileFriendRequestStatus('idle');
    const profile = store.selectedProfileUser;
    if (!store.modals.profile || !profile || profile.id === store.currentUser?.id) return;

    let cancelled = false;
    const profileId = profile.id;
    const profileSource = store.profileSource;
    signalRService.getUserByUsername(profile.username).then(freshUser => {
      const latestStore = useAppStore.getState();
      if (!cancelled && freshUser && latestStore.modals.profile && latestStore.selectedProfileUser?.id === profileId) {
        latestStore.setSelectedProfileUser(freshUser, profileSource);
      }
    }).catch(err => console.error("Failed to fetch fresh user profile:", err));

    return () => { cancelled = true; };
  }, [store.modals.profile, store.selectedProfileUser?.id, store.selectedProfileUser?.username, store.currentUser?.id]);

  useEffect(() => {
    if (!store.modals.settings) {
      setCalibrationSuccess(false);
    }
  }, [store.modals.settings]);

  useEffect(() => {
    if (!store.incomingChannelInvite) return;
    const timer = setTimeout(() => {
      const inviteName = useAppStore.getState().incomingChannelInvite?.channelName;
      store.setModal('incomingChannelInvite', false);
      store.setIncomingChannelInvite(null);
      signalRService.stopRingtone();
      if (inviteName) {
        useAppStore.getState().setSystemToast(t('toasts.missedChannelInvite', { name: inviteName, defaultValue: `пропущенный зов в канал: ${inviteName}` }));
        setTimeout(() => useAppStore.getState().setSystemToast(null), 4000);
      }
    }, 30000);
    return () => clearTimeout(timer);
  }, [store.incomingChannelInvite]);

  useEffect(() => {
    if (!store.incomingCall) return;
    const timer = setTimeout(() => {
      const callerName = useAppStore.getState().incomingCall?.callerName;
      store.setModal('incomingCall', false);
      store.setIncomingCall(null);
      signalRService.stopRingtone();
      if (callerName) {
        useAppStore.getState().setSystemToast(t('toasts.missedCall', { name: callerName, defaultValue: `пропущенный звонок от: ${callerName}` }));
        setTimeout(() => useAppStore.getState().setSystemToast(null), 4000);
      }
    }, 30000);
    return () => clearTimeout(timer);
  }, [store.incomingCall]);

  useEffect(() => {
    if (store.callStatus !== 'calling') return;
    const timer = setTimeout(() => {
      signalRService.endCall();
      setOfflineToast(t('toasts.noAnswer', 'не отвечает'));
      setTimeout(() => setOfflineToast(null), 4000);
    }, 30000);
    return () => clearTimeout(timer);
  }, [store.callStatus]);

  const [showCropper, setShowCropper] = useState(false);
  const [cropImageSrc, setCropImageSrc] = useState<string | null>(null);
  const [cropScale, setCropScale] = useState(1);
  const [cropPos, setCropPos] = useState({ x: 0, y: 0 });
  const [isDragging, setIsDragging] = useState(false);
  const [dragStart, setDragStart] = useState({ x: 0, y: 0 });
  const imgRef = useRef<HTMLImageElement>(null);
  const profileFileInputRef = useRef<HTMLInputElement>(null);
  const [cropContext, setCropContext] = useState<'setup' | 'profile'>('setup');
  const [cropGifDataUrl, setCropGifDataUrl] = useState<string | null>(null);

  const [diagnosticsStatus, setDiagnosticsStatus] = useState<string | null>(null);
  const [isCopied, setIsCopied] = useState(false);

  const [isIdle, setIsIdle] = useState(false);
  const [joke, setJoke] = useState<string>('');
  const idleTimeoutRef = useRef<NodeJS.Timeout | null>(null);
  const settingsSaveTimerRef = useRef<NodeJS.Timeout | null>(null);
  const settingsLoadedRef = useRef(false);
  const lastSyncedSettingsRef = useRef<string | null>(null);
  const lastSyncedUserVolumesRef = useRef<string | null>(null);
  const credentialsRef = useRef<{ login: string; password: string }>({ login: '', password: '' });
  const initCompleteRef = useRef(false);
  const isLoggingOutRef = useRef(false);
  const authInFlightRef = useRef(false);

  const autoLoginPendingRef = useRef(false);
  const autoLoginInFlightRef = useRef(false);
  const autoLoginAttemptsRef = useRef(0);
  const autoLoginRetryTimerRef = useRef<NodeJS.Timeout | null>(null);
  const attemptAutoLoginRef = useRef<() => void>(() => { });
  const loginInputRef = useRef<HTMLInputElement>(null);
  const passwordInputRef = useRef<HTMLInputElement>(null);

  const [controlsShake, setControlsShake] = useState(false);
  const [adminBlockToast, setAdminBlockToast] = useState<string | null>(null);
  const adminBlockTimerRef = useRef<NodeJS.Timeout | null>(null);
  const adminBlockRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = adminBlockRef.current;
    if (!el) return;
    const hiding = adminBlockToast === '__hiding__';
    if (prefersReducedMotion()) {
      utils.set(el, { translateX: '-50%', translateY: hiding ? '-110%' : '0%', opacity: hiding ? 0 : 1 });
      return;
    }
    if (hiding) {
      void play(el, { translateX: ['-50%', '-50%'], translateY: ['0%', '-110%'], opacity: [1, 0], duration: DUR.base, ease: 'inCubic' });
    } else {
      utils.remove(el);
      animate(el, { translateX: ['-50%', '-50%'], translateY: ['-110%', '0%'], opacity: [0, 1], ease: DROP_SPRING });
    }
  }, [adminBlockToast]);
  const settingsRef = useRef<{
    inputVolume: number;
    outputVolume: number;
    selectedInput: string;
    selectedOutput: string;
    noiseSuppression: boolean;
    language: string;
    openAtLogin: boolean;
    minimizeToTray: boolean;
    micThresholdMode: 'auto' | 'manual';
    manualThresholdValue: number;
    smartNoiseModel: SmartNoiseModel;
    speechAnalyzer: boolean;
    echoCancellation: boolean;
    suppressionStrength: number;
    ultraLowLatency: boolean;
  }>({
    inputVolume: 100,
    outputVolume: 100,
    selectedInput: 'default',
    selectedOutput: 'default',
    noiseSuppression: webrtc.isNoiseSuppressionEnabled(),
    language: i18n.language || 'ru',
    openAtLogin: false,
    minimizeToTray: true,
    micThresholdMode: 'auto',
    manualThresholdValue: -42,
    smartNoiseModel: webrtc.getSmartNoiseModel(),
    speechAnalyzer: webrtc.isSpeechAnalyzerEnabled(),
    echoCancellation: webrtc.isEchoCancellationEnabled(),
    suppressionStrength: webrtc.getSuppressionStrength(),
    ultraLowLatency: webrtc.isUltraLowLatency()
  });

  const serializeAudioSettings = (s: {
    inputVolume: number;
    outputVolume: number;
    selectedInput: string;
    selectedOutput: string;
    noiseSuppression: boolean;
    language: string;
    micThresholdMode: 'auto' | 'manual';
    manualThresholdValue: number;
    smartNoiseModel: SmartNoiseModel;
    speechAnalyzer: boolean;
    echoCancellation: boolean;
    suppressionStrength: number;
    ultraLowLatency: boolean;
  }) => JSON.stringify({
    inputVolume: s.inputVolume,
    outputVolume: s.outputVolume,
    selectedInput: s.selectedInput,
    selectedOutput: s.selectedOutput,
    noiseSuppression: s.noiseSuppression,
    language: s.language,
    micThresholdMode: s.micThresholdMode,
    manualThresholdValue: s.manualThresholdValue,
    smartNoiseModel: s.smartNoiseModel,
    speechAnalyzer: s.speechAnalyzer,
    echoCancellation: s.echoCancellation,
    suppressionStrength: s.suppressionStrength,
    ultraLowLatency: s.ultraLowLatency
  });

  useEffect(() => {
    settingsRef.current = {
      inputVolume, outputVolume, selectedInput, selectedOutput, noiseSuppression, language,
      openAtLogin: autoLaunch, minimizeToTray, micThresholdMode, manualThresholdValue,
      smartNoiseModel, speechAnalyzer: speechAnalyzerEnabled, echoCancellation: echoCancellationEnabled,
      suppressionStrength, ultraLowLatency
    };
  }, [
    inputVolume, outputVolume, selectedInput, selectedOutput, noiseSuppression, language,
    autoLaunch, minimizeToTray, micThresholdMode, manualThresholdValue,
    smartNoiseModel, speechAnalyzerEnabled, echoCancellationEnabled, suppressionStrength, ultraLowLatency
  ]);

  useEffect(() => {
    let glowElement: HTMLElement | null = null;
    let frameHandle = 0;
    let pendingX = 0;
    let pendingY = 0;

    const resolveGlow = () => {
      if (!glowElement || !glowElement.isConnected) glowElement = document.getElementById('mouse-glow');
      return glowElement;
    };

    const applyPendingPosition = () => {
      frameHandle = 0;
      const glow = resolveGlow();
      if (!glow) return;
      glow.style.transform = `translate3d(${pendingX}px, ${pendingY}px, 0)`;
      glow.style.opacity = '1';
    };

    const handleMouseMove = (e: MouseEvent) => {
      pendingX = e.clientX;
      pendingY = e.clientY;
      if (frameHandle === 0) frameHandle = requestAnimationFrame(applyPendingPosition);
    };

    const handleMouseLeave = () => {
      if (frameHandle !== 0) {
        cancelAnimationFrame(frameHandle);
        frameHandle = 0;
      }
      const glow = resolveGlow();
      if (glow) glow.style.opacity = '0';
    };

    window.addEventListener('mousemove', handleMouseMove, { passive: true });
    document.addEventListener('mouseleave', handleMouseLeave);

    return () => {
      if (frameHandle !== 0) cancelAnimationFrame(frameHandle);
      window.removeEventListener('mousemove', handleMouseMove);
      document.removeEventListener('mouseleave', handleMouseLeave);
    };
  }, []);

  const saveLocalCache = useCallback(() => {
    if (isLoggingOutRef.current) return;
    try {
      const currentUser = useAppStore.getState().currentUser;
      const creds = credentialsRef.current;
      if (!currentUser || !creds.login || !creds.password) return;
      const data = JSON.stringify({
        login: creds.login,
        password: creds.password,
        userId: currentUser.id,
        settings: {
          inputVolume: settingsRef.current.inputVolume,
          outputVolume: settingsRef.current.outputVolume,
          selectedInput: settingsRef.current.selectedInput,
          selectedOutput: settingsRef.current.selectedOutput,
          noiseSuppression: settingsRef.current.noiseSuppression,
          language: settingsRef.current.language,
          openAtLogin: settingsRef.current.openAtLogin,
          minimizeToTray: settingsRef.current.minimizeToTray,
          micThresholdMode: settingsRef.current.micThresholdMode,
          manualThresholdValue: settingsRef.current.manualThresholdValue,
          smartNoiseModel: settingsRef.current.smartNoiseModel,
          speechAnalyzer: settingsRef.current.speechAnalyzer,
          echoCancellation: settingsRef.current.echoCancellation,
          suppressionStrength: settingsRef.current.suppressionStrength,
          ultraLowLatency: settingsRef.current.ultraLowLatency
        }
      });
      window.windowControls.saveSession(data).catch(() => { });
    } catch { }
  }, []);

  const softClearCache = useCallback(() => {
  }, []);

  const deepWipeOnLogout = useCallback(async () => {
    try { chatPeer.close(); } catch { }
    try {
      await window.windowControls.clearSession();
      await window.windowControls.wipeAppData({ preserveChat: true });
    } catch { }
    await new Promise(r => setTimeout(r, 300));
  }, []);

  const resetToDefaults = useCallback(() => {
    setInputVolume(100);
    setOutputVolume(100);
    setSelectedInput('default');
    setSelectedOutput('default');
    setNoiseSuppression(true);
    setEchoCancellationEnabled(true);
    setSpeechAnalyzerEnabled(false);
    webrtc.setNoiseSuppression(true);
    webrtc.setEchoCancellationEnabled(true);
    webrtc.setSpeechAnalyzerEnabled(false);
    setSmartNoiseModel('rnnoise');
    webrtc.setSmartNoiseModel('rnnoise');
    setSuppressionStrength(15);
    webrtc.setSuppressionStrength(15);
    setMicThresholdMode('auto');
    setManualThresholdValue(-42);
    setUltraLowLatency(false);
    webrtc.setUltraLowLatency(false);
    try { localStorage.removeItem('zabor_pre_ultra_low_settings'); } catch { }
    setDisplayName('');
    setAvatarBase64(null);
    setAvatarColor('#C81E70');
    setEditProfileAvatarBase64(null);
    setEditProfileAvatarColor('#C81E70');
    setEditProfileDisplayName('');
    setEditProfileAboutMe('');
    setIsEditingProfile(false);
    setIsLoginCopied(false);
    webrtc.setInputDevice('default');
    webrtc.setOutputDevice('default');
    if (settingsSaveTimerRef.current) {
      clearTimeout(settingsSaveTimerRef.current);
      settingsSaveTimerRef.current = null;
    }
    if (userVolumesSaveTimerRef.current) {
      clearTimeout(userVolumesSaveTimerRef.current);
      userVolumesSaveTimerRef.current = null;
    }
    settingsRef.current = {
      inputVolume: 100, outputVolume: 100,
      selectedInput: 'default', selectedOutput: 'default',
      noiseSuppression: true, language: i18n.language || 'ru',
      openAtLogin: settingsRef.current.openAtLogin, minimizeToTray: settingsRef.current.minimizeToTray,
      micThresholdMode: 'auto', manualThresholdValue: -42,
      smartNoiseModel: 'rnnoise', speechAnalyzer: false,
      echoCancellation: true, suppressionStrength: 15,
      ultraLowLatency: false
    };
    lastSyncedSettingsRef.current = serializeAudioSettings(settingsRef.current);
    lastSyncedUserVolumesRef.current = JSON.stringify({});
    localStorage.removeItem('zabor_mic_calibrated');
    localStorage.removeItem('zabor_base_noise_floor');
    localStorage.removeItem('zabor_threshold_on');
    localStorage.removeItem('zabor_threshold_off');
    localStorage.removeItem('zabor_attenuation_limit');
    localStorage.removeItem('zabor_threshold_mode');
    localStorage.removeItem('zabor_manual_threshold_value');
    localStorage.removeItem('zabor_noise_suppression');
    localStorage.removeItem('zabor_smart_noise_model');
    localStorage.removeItem('zabor_speech_analyzer_enabled');
    localStorage.removeItem('zabor_echo_cancellation_enabled');
    localStorage.removeItem('zabor_suppression_strength_db');
    localStorage.removeItem('zabor_ultra_low_latency');
  }, []);

  const applySettings = useCallback((s: Partial<AudioSettingsPayload> & {
    openAtLogin?: boolean;
    minimizeToTray?: boolean;
  }) => {
    if (settingsSaveTimerRef.current) {
      clearTimeout(settingsSaveTimerRef.current);
      settingsSaveTimerRef.current = null;
    }
    if (userVolumesSaveTimerRef.current) {
      clearTimeout(userVolumesSaveTimerRef.current);
      userVolumesSaveTimerRef.current = null;
    }
    const iv = s.inputVolume ?? 100;
    const ov = s.outputVolume ?? 100;
    setInputVolume(iv);
    setOutputVolume(ov);
    const rawInput = s.selectedInput ?? 'default';
    const rawOutput = s.selectedOutput ?? 'default';
    const normalizedInput = rawInput === 'communications' ? 'default' : rawInput;
    const normalizedOutput = rawOutput === 'communications' ? 'default' : rawOutput;
    setSelectedInput(normalizedInput);
    setSelectedOutput(normalizedOutput);

    if (s.ultraLowLatency !== undefined) {
      setUltraLowLatency(s.ultraLowLatency);
      webrtc.setUltraLowLatency(s.ultraLowLatency);
    }

    const effectiveUltraLow = s.ultraLowLatency !== undefined ? s.ultraLowLatency : webrtc.isUltraLowLatency();
    let effectiveNoiseSuppression = settingsRef.current.noiseSuppression;
    let effectiveEchoCancellation = settingsRef.current.echoCancellation;
    let effectiveSpeechAnalyzer = settingsRef.current.speechAnalyzer;

    if (effectiveUltraLow) {
      effectiveNoiseSuppression = false;
      effectiveEchoCancellation = false;
      effectiveSpeechAnalyzer = false;
      setNoiseSuppression(false);
      webrtc.setNoiseSuppression(false);
      setEchoCancellationEnabled(false);
      webrtc.setEchoCancellationEnabled(false);
      setSpeechAnalyzerEnabled(false);
      webrtc.setSpeechAnalyzerEnabled(false);
      try {
        const raw = localStorage.getItem('zabor_pre_ultra_low_settings');
        const prev = raw ? JSON.parse(raw) : {};
        if (s.noiseSuppression === true) prev.noiseSuppression = true;
        if (s.echoCancellation === true) prev.echoCancellation = true;
        if (s.speechAnalyzer === true) prev.speechAnalyzer = true;
        localStorage.setItem('zabor_pre_ultra_low_settings', JSON.stringify(prev));
      } catch { }
    } else {
      if (s.noiseSuppression !== undefined) {
        effectiveNoiseSuppression = s.noiseSuppression;
        setNoiseSuppression(s.noiseSuppression);
        webrtc.setNoiseSuppression(s.noiseSuppression);
      }
      if (s.echoCancellation !== undefined) {
        effectiveEchoCancellation = s.echoCancellation;
        setEchoCancellationEnabled(s.echoCancellation);
        webrtc.setEchoCancellationEnabled(s.echoCancellation);
      }
      if (s.speechAnalyzer !== undefined) {
        effectiveSpeechAnalyzer = s.speechAnalyzer;
        setSpeechAnalyzerEnabled(s.speechAnalyzer);
        webrtc.setSpeechAnalyzerEnabled(s.speechAnalyzer);
      }
    }

    if (s.smartNoiseModel && (s.smartNoiseModel === 'deepfilter' || s.smartNoiseModel === 'rnnoise')) {
      setSmartNoiseModel(s.smartNoiseModel);
      webrtc.setSmartNoiseModel(s.smartNoiseModel);
    }

    if (typeof s.suppressionStrength === 'number') {
      setSuppressionStrength(s.suppressionStrength);
      webrtc.setSuppressionStrength(s.suppressionStrength);
    }

    const mode = s.micThresholdMode ?? settingsRef.current.micThresholdMode ?? 'auto';
    const savedThreshold = s.manualThresholdValue ?? settingsRef.current.manualThresholdValue ?? -42;
    const val = savedThreshold < 0 ? Math.max(-60, Math.min(-12, savedThreshold)) : -42;
    setMicThresholdMode(mode);
    setManualThresholdValue(val);
    webrtc.setMicThresholdParams(mode, val);
    webrtc.warmUpSmartNoiseSuppression(s.noiseSuppression ?? settingsRef.current.noiseSuppression ?? true);

    webrtc.setInputDevice(normalizedInput);
    webrtc.setOutputDevice(normalizedOutput);
    webrtc.setInputVolume(iv);
    webrtc.setOutputVolume(ov);

    if (s.language) {
      setLanguage(s.language);
      i18n.changeLanguage(s.language);
    }

    if (s.openAtLogin !== undefined) {
      setAutoLaunch(s.openAtLogin);
      window.windowControls.setAutoLaunch(s.openAtLogin).catch(() => { });
    }
    if (s.minimizeToTray !== undefined) {
      setMinimizeToTray(s.minimizeToTray);
      window.windowControls.setMinimizeToTray(s.minimizeToTray).catch(() => { });
    }

    if (s.userVolumes && typeof s.userVolumes === 'object') {
      const store = useAppStore.getState();
      Object.entries(s.userVolumes).forEach(([userId, volume]) => {
        store.setUserVolume(userId, volume);
        webrtc.setUserVolume(userId, volume);
      });
      lastSyncedUserVolumesRef.current = JSON.stringify(useAppStore.getState().userVolumes);
    }

    settingsRef.current = {
      inputVolume: iv,
      outputVolume: ov,
      selectedInput: normalizedInput,
      selectedOutput: normalizedOutput,
      noiseSuppression: effectiveNoiseSuppression,
      language: s.language ?? settingsRef.current.language,
      openAtLogin: s.openAtLogin ?? settingsRef.current.openAtLogin,
      minimizeToTray: s.minimizeToTray ?? settingsRef.current.minimizeToTray,
      micThresholdMode: mode,
      manualThresholdValue: val,
      smartNoiseModel: (s.smartNoiseModel && (s.smartNoiseModel === 'deepfilter' || s.smartNoiseModel === 'rnnoise')) ? s.smartNoiseModel : settingsRef.current.smartNoiseModel,
      speechAnalyzer: effectiveSpeechAnalyzer,
      echoCancellation: effectiveEchoCancellation,
      suppressionStrength: typeof s.suppressionStrength === 'number' ? s.suppressionStrength : settingsRef.current.suppressionStrength,
      ultraLowLatency: effectiveUltraLow
    };
    lastSyncedSettingsRef.current = serializeAudioSettings(settingsRef.current);
  }, []);

  const containerElRef = useRef<HTMLDivElement | null>(null);
  const observerRef = useRef<ResizeObserver | null>(null);
  const [containerSize, setContainerSize] = useState({ width: 0, height: 0 });

  const updateContainerSize = useCallback((el: HTMLDivElement | null) => {
    if (!el) return;
    const rect = el.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) {
      setContainerSize(prev => {
        if (Math.abs(prev.width - rect.width) < 2 && Math.abs(prev.height - rect.height) < 2) return prev;
        return { width: rect.width, height: rect.height };
      });
    }
  }, []);

  const containerRef = useCallback((el: HTMLDivElement | null) => {
    containerElRef.current = el;
    if (observerRef.current) {
      observerRef.current.disconnect();
      observerRef.current = null;
    }
    if (!el) return;

    updateContainerSize(el);

    const observer = new ResizeObserver(() => {
      requestAnimationFrame(() => {
        if (containerElRef.current) updateContainerSize(containerElRef.current);
      });
    });
    observer.observe(el);
    observerRef.current = observer;
  }, [updateContainerSize]);

  useEffect(() => {
    const handleWinResize = () => {
      if (containerElRef.current) {
        updateContainerSize(containerElRef.current);
      }
    };
    window.addEventListener('resize', handleWinResize);
    return () => {
      window.removeEventListener('resize', handleWinResize);
      if (observerRef.current) {
        observerRef.current.disconnect();
        observerRef.current = null;
      }
    };
  }, [updateContainerSize]);

  const [streamRatio, setStreamRatio] = useState(16 / 9);

  useEffect(() => {
    if (!store.activeStreamId) {
      setStreamRatio(16 / 9);
      return;
    }
    const relevantUsers = store.currentCallUser
      ? (store.currentUser ? [store.currentCallUser, store.currentUser] : [store.currentCallUser])
      : store.voiceUsers;

    const streamer = relevantUsers.find(user => user.id === store.activeStreamId);
    const isStreaming = streamer && (
      streamer.isStreaming || (streamer.id === store.currentUser?.id && !!webrtc.localVideoStream) || Boolean(store.remoteVideoStreams[streamer.id])
    );

    if (!isStreaming) {
      if (store.isStreamFullscreen) store.setStreamFullscreen(false);
      store.setActiveStreamId(null);
      setStreamRatio(16 / 9);
      return;
    }

    const stream = streamer.id === store.currentUser?.id ? webrtc.localVideoStream : store.remoteVideoStreams[streamer.id];
    if (stream) {
      const videoTrack = stream.getVideoTracks()[0];
      if (videoTrack) {
        const settings = videoTrack.getSettings();
        if (settings.width && settings.height) {
          setStreamRatio(settings.width / settings.height);
          return;
        }
      }
    }
    setStreamRatio(16 / 9);
  }, [store.activeStreamId, store.remoteVideoStreams, store.voiceUsers, store.currentCallUser, store.currentUser]);

  useEffect(() => {
    if (store.activeStreamId) {
      webrtc.syncRemoteVideoStream(store.activeStreamId);
    }
    const relevantUsers = store.currentCallUser ? [store.currentCallUser] : store.voiceUsers;
    relevantUsers.forEach(user => {
      webrtc.updateRemoteStreamVolume(user.id);
    });
  }, [store.activeStreamId, store.voiceUsers, store.currentCallUser]);

  useEffect(() => {
    webrtc.scheduleStreamViewInterestReport();
  }, [store.activeStreamId, store.remoteVideoStreams]);

  useEffect(() => {
    credentialsRef.current = { login, password };
  }, [login, password]);



  const getCardSize = (count: number, cw: number, ch: number) => {
    if (count === 0 || cw === 0 || ch === 0) return { w: 320, h: 180, avatarSize: 96 };
    const gap = 24;
    const ratio = 16 / 9;
    let bestW = 0;
    for (let cols = 1; cols <= count; cols++) {
      const rows = Math.ceil(count / cols);
      const wCols = (cw - gap * (cols - 1)) / cols;
      const hRows = (ch - gap * (rows - 1)) / rows;
      let testW = wCols;
      let testH = testW / ratio;
      if (testH > hRows) { testH = hRows; testW = testH * ratio; }
      if (testW > bestW) bestW = testW;
    }
    const finalW = Math.max(100, Math.min(bestW, 800));
    const finalH = finalW / ratio;
    const avatarSize = Math.max(48 + 7, Math.min(120 + 7, finalH * 0.4 + 7));
    return { w: Math.floor(finalW), h: Math.floor(finalH), avatarSize: Math.floor(avatarSize) };
  };

  const activeUserCount = useMemo(() => {
    if (store.currentCallUser) {
      let count = 1;
      const isRemoteStreaming = Boolean(store.currentCallUser.isStreaming || store.remoteVideoStreams[store.currentCallUser.id]);
      if (isRemoteStreaming) count++;
      if ((store.currentUser?.isStreaming || !!webrtc.localVideoStream) && webrtc.localVideoStream) count++;
      return count;
    }
    let count = store.voiceUsers.length;
    store.voiceUsers.forEach(u => {
      const isStreaming = u.isStreaming || (u.id === store.currentUser?.id && !!webrtc.localVideoStream) || Boolean(store.remoteVideoStreams[u.id]);
      if (isStreaming) count++;
    });
    return count;
  }, [store.voiceUsers, store.currentCallUser, store.currentUser?.id, store.currentUser?.isStreaming, store.remoteVideoStreams, showStreamPicker]);

  const cardSize = useMemo(() => {
    const effW = containerSize.width > 0 ? containerSize.width : Math.max(300, windowSize.width - 344 - 24);
    const effH = containerSize.height > 0 ? containerSize.height : Math.max(200, windowSize.height - 36 - 120 - 24);
    const { w, h, avatarSize } = getCardSize(activeUserCount, effW, effH);
    return { w, h, avatarSize };
  }, [activeUserCount, containerSize.width, containerSize.height, windowSize.width, windowSize.height]);

  const inviteChannelId = store.selectedChannelForInvite?.id;

  const invitableFriends = useMemo(() => {
    if (!inviteChannelId) return [];
    const memberIds = new Set((store.channelMembersCache[inviteChannelId] || []).map(m => m.id));
    const query = inviteFriendSearch.trim().toLowerCase();
    return store.friends.filter(f =>
      !memberIds.has(f.id) &&
      (!query || f.displayName.toLowerCase().includes(query))
    );
  }, [inviteChannelId, store.channelMembersCache, store.friends, inviteFriendSearch]);

  const membersCapacity = useMemo(() => {
    const max = getChannelMaxUsers(store.selectedChannelForMembers);
    const count = store.channelMembers.length;
    return { count, max, isFull: count >= max };
  }, [store.selectedChannelForMembers, store.channelMembers.length]);

  const inviteCapacity = useMemo(() => {
    const max = getChannelMaxUsers(store.selectedChannelForInvite);
    const count = inviteChannelId ? (store.channelMembersCache[inviteChannelId] || []).length : 0;
    return { count, max, isFull: count >= max };
  }, [store.selectedChannelForInvite, inviteChannelId, store.channelMembersCache]);

  const attemptAutoLogin = useCallback(async () => {
    if (autoLoginInFlightRef.current) return;
    const creds = credentialsRef.current;
    if (!creds.login || !creds.password) return;
    autoLoginInFlightRef.current = true;
    autoLoginPendingRef.current = false;
    try {
      const result = await signalRService.login(creds.login, creds.password);
      if (result === 'ok') {
        autoLoginAttemptsRef.current = 0;
        const needsLoadSettings = !isAuth;
        const [serverSettings, jokeText] = await Promise.all([
          needsLoadSettings ? signalRService.loadAudioSettings() : Promise.resolve(null),
          signalRService.getJokeOfTheDay().catch(() => '__NO_JOKE__')
        ]);
        if (serverSettings) applySettings(serverSettings);
        setJoke(jokeText || '__NO_JOKE__');
        setServerConnected(true);
        setShowReconnectingOverlay(false);
        setShowErrorText(false);
        setIsAuth(true);
        saveLocalCache();
        settingsLoadedRef.current = true;
        setLoadingFadeOut(true);
        setTimeout(() => setAppLoading(false), 650);
        return;
      }
      if (result === 'invalid') {
        autoLoginAttemptsRef.current = 0;
        setLoadingFadeOut(true);
        setTimeout(() => setAppLoading(false), 650);
        return;
      }
      if (result === 'throttled') {
        autoLoginAttemptsRef.current = 0;
        autoLoginPendingRef.current = true;
        setShowErrorText(true);
        setShowReconnectingOverlay(true);
        if (autoLoginRetryTimerRef.current) clearTimeout(autoLoginRetryTimerRef.current);
        autoLoginRetryTimerRef.current = setTimeout(() => {
          autoLoginRetryTimerRef.current = null;
          attemptAutoLoginRef.current();
        }, 60000 + Math.floor(Math.random() * 2000));
        return;
      }
      autoLoginPendingRef.current = true;
      setShowErrorText(true);
      setShowReconnectingOverlay(true);
      const attempt = ++autoLoginAttemptsRef.current;
      const delay = Math.min(2000 * 2 ** Math.min(attempt - 1, 4), 30000) + Math.floor(Math.random() * 1000);
      if (autoLoginRetryTimerRef.current) clearTimeout(autoLoginRetryTimerRef.current);
      autoLoginRetryTimerRef.current = setTimeout(() => {
        autoLoginRetryTimerRef.current = null;
        attemptAutoLoginRef.current();
      }, delay);
    } finally {
      autoLoginInFlightRef.current = false;
    }
  }, [isAuth, applySettings, saveLocalCache]);

  useEffect(() => { attemptAutoLoginRef.current = () => { void attemptAutoLogin(); }; }, [attemptAutoLogin]);

  useEffect(() => () => {
    if (autoLoginRetryTimerRef.current) clearTimeout(autoLoginRetryTimerRef.current);
  }, []);

  useEffect(() => {
    const unsubConnection = signalRService.onConnectionUpdate((isConnected) => {
      if (!initCompleteRef.current) {
        setServerConnected(isConnected);
        return;
      }

      if (isConnected) {

        if (disconnectTimerRef.current) {
          clearTimeout(disconnectTimerRef.current);
          disconnectTimerRef.current = null;
        }
        setShowErrorText(false);
        setShowInitConnectionError(false);
        setShowReconnectingOverlay(false);

        if (autoLoginPendingRef.current) {
          autoLoginAttemptsRef.current = 0;
          if (autoLoginRetryTimerRef.current) {
            clearTimeout(autoLoginRetryTimerRef.current);
            autoLoginRetryTimerRef.current = null;
          }
          void attemptAutoLogin();
        } else {
          setServerConnected(true);
          setLoadingFadeOut(true);
          setTimeout(() => setAppLoading(false), 650);
        }
      } else if (isAuth) {
        setServerConnected(false);
        autoLoginPendingRef.current = true;
        if (autoLoginRetryTimerRef.current) {
          clearTimeout(autoLoginRetryTimerRef.current);
          autoLoginRetryTimerRef.current = null;
        }
        signalRService.stopRingtone();

        if (!disconnectTimerRef.current) {
          disconnectTimerRef.current = setTimeout(() => {
            store.closeAllModals();
            store.setIncomingCall(null);
            store.setIncomingChannelInvite(null);
            setContextMenu(null);
            setShowInvitesPanel(false);
            setShowReconnectingOverlay(true);
            setShowErrorText(true);
          }, 5000);
        }
      }
    });
    return () => {
      unsubConnection();
      if (disconnectTimerRef.current) clearTimeout(disconnectTimerRef.current);
    };
  }, [isAuth, attemptAutoLogin, store.closeAllModals, store.setIncomingCall, store.setIncomingChannelInvite]);

  useEffect(() => {
    const init = async () => {
      let cachedCredentials: { login: string; password: string; userId?: string } | null = null;

      try {
        const raw = await window.windowControls.loadSession();
        if (raw) {
          const parsed = JSON.parse(raw);
          cachedCredentials = {
            login: parsed.login,
            password: parsed.password,
            userId: parsed.userId
          };

          if (parsed.settings) applySettings(parsed.settings);

          credentialsRef.current = { login: parsed.login, password: parsed.password };
          setLogin(parsed.login);
          setPassword(parsed.password);
        }
      } catch { }

      const micPromise = webrtc.getAudioDevices().then(() => true).catch(err => {
        console.warn('[Calibration] Mic calibration failed on startup:', err);
        return false;
      });

      const safeAwaitMic = async (timeoutMs = 1200) => {
        try {
          await Promise.race([
            micPromise,
            new Promise<void>(resolve => setTimeout(resolve, timeoutMs))
          ]);
        } catch { }
      };

      if (!cachedCredentials) {
        await safeAwaitMic(400);
        initCompleteRef.current = true;
        setLoadingFadeOut(true);
        setTimeout(() => setAppLoading(false), 650);
        return;
      }

      setShowInitConnectionError(false);

      let connected = await signalRService.connect();
      let retries = 0;
      while (!connected && retries < 3) {
        await new Promise(r => setTimeout(r, 2000));
        connected = await signalRService.connect();
        retries++;
      }

      setShowErrorText(false);
      if (!connected) {
        autoLoginPendingRef.current = true;
        await safeAwaitMic();
        initCompleteRef.current = true;
        setShowInitConnectionError(true);
        return;
      }

      setShowInitConnectionError(false);

      const loginResult = await signalRService.login(
        cachedCredentials.login,
        cachedCredentials.password
      );

      if (loginResult === 'ok') {
        const serverUser = useAppStore.getState().currentUser;
        if (cachedCredentials.userId && serverUser && cachedCredentials.userId !== serverUser.id) {
          resetToDefaults();
        }

        const [serverSettings, jokeText] = await Promise.all([
          signalRService.loadAudioSettings(),
          signalRService.getJokeOfTheDay().catch(() => '__NO_JOKE__')
        ]);

        if (serverSettings) {
          const previousInput = settingsRef.current.selectedInput;
          const previousNoiseSuppression = settingsRef.current.noiseSuppression;
          applySettings(serverSettings);
          await safeAwaitMic();

          const nextInput = serverSettings.selectedInput === 'communications'
            ? 'default'
            : (serverSettings.selectedInput ?? 'default');
          const nextNoiseSuppression = serverSettings.noiseSuppression ?? settingsRef.current.noiseSuppression;
          if (nextInput !== previousInput || nextNoiseSuppression !== previousNoiseSuppression) {
            await webrtc.updateSettings(nextInput, nextNoiseSuppression).catch(() => {});
          }
        }
        setJoke(jokeText || '__NO_JOKE__');
        setServerConnected(true);
        setIsAuth(true);

        saveLocalCache();
        settingsLoadedRef.current = true;

        initCompleteRef.current = true;
        await safeAwaitMic();
        setTimeout(() => {
          setLoadingFadeOut(true);
          setTimeout(() => setAppLoading(false), 650);
        }, 300);
      } else if (loginResult === 'throttled') {
        await safeAwaitMic();
        initCompleteRef.current = true;
        setShowErrorText(true);
        setLoadingFadeOut(true);
        setTimeout(() => setAppLoading(false), 650);
      } else if (loginResult === 'invalid') {

        await window.windowControls.clearSession().catch(() => { });
        await safeAwaitMic();
        initCompleteRef.current = true;
        setLoadingFadeOut(true);
        setTimeout(() => setAppLoading(false), 650);
      } else {

        autoLoginPendingRef.current = true;
        await safeAwaitMic();
        initCompleteRef.current = true;
        setShowErrorText(true);
        setShowReconnectingOverlay(true);
        setShowInitConnectionError(true);
      }
    };

    init();
  }, []);

  useEffect(() => {
    const resetIdle = () => {
      setIsIdle(false);
      if (idleTimeoutRef.current) clearTimeout(idleTimeoutRef.current);
      idleTimeoutRef.current = setTimeout(() => setIsIdle(true), 5000);
    };
    const setIdleTrue = () => setIsIdle(true);
    window.addEventListener('mousemove', resetIdle);
    window.addEventListener('keydown', resetIdle);
    window.addEventListener('focus', resetIdle);
    window.addEventListener('blur', setIdleTrue);
    resetIdle();
    return () => {
      window.removeEventListener('mousemove', resetIdle);
      window.removeEventListener('keydown', resetIdle);
      window.removeEventListener('focus', resetIdle);
      window.removeEventListener('blur', setIdleTrue);
      if (idleTimeoutRef.current) clearTimeout(idleTimeoutRef.current);
    };
  }, []);

  useEffect(() => {
    if (!contextMenu?.visible) return;

    const SAFE_MARGIN = 32;

    const handleMouseMove = (e: MouseEvent) => {
      if (!contextMenuRef.current) return;
      const rect = contextMenuRef.current.getBoundingClientRect();
      if (rect.width === 0 || rect.height === 0) return;

      const isInsideOrNear =
        e.clientX >= rect.left - SAFE_MARGIN &&
        e.clientX <= rect.right + SAFE_MARGIN &&
        e.clientY >= rect.top - SAFE_MARGIN &&
        e.clientY <= rect.bottom + SAFE_MARGIN;

      if (!isInsideOrNear) {
        setContextMenu(null);
      }
    };

    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setContextMenu(null);
      }
    };

    const handleScrollOrWheel = () => {
      setContextMenu(null);
    };

    const handleWindowBlur = () => {
      setContextMenu(null);
    };

    const handleMouseLeaveDoc = (e: MouseEvent) => {
      if (!e.relatedTarget && !(e as any).toElement) {
        setContextMenu(null);
      }
    };

    const handlePointerDown = (e: MouseEvent) => {
      if (contextMenuRef.current && !contextMenuRef.current.contains(e.target as Node)) {
        setContextMenu(null);
      }
    };

    window.addEventListener('mousemove', handleMouseMove);
    window.addEventListener('keydown', handleKeyDown);
    window.addEventListener('wheel', handleScrollOrWheel, { passive: true });
    window.addEventListener('scroll', handleScrollOrWheel, { capture: true, passive: true });
    window.addEventListener('blur', handleWindowBlur);
    window.addEventListener('mousedown', handlePointerDown);
    document.addEventListener('mouseleave', handleMouseLeaveDoc);

    return () => {
      window.removeEventListener('mousemove', handleMouseMove);
      window.removeEventListener('keydown', handleKeyDown);
      window.removeEventListener('wheel', handleScrollOrWheel);
      window.removeEventListener('scroll', handleScrollOrWheel, { capture: true });
      window.removeEventListener('blur', handleWindowBlur);
      window.removeEventListener('mousedown', handlePointerDown);
      document.removeEventListener('mouseleave', handleMouseLeaveDoc);
    };
  }, [contextMenu?.visible]);

  useEffect(() => {
    const has = store.channelInvites.length > 0 || store.friendRequests.length > 0;
    if (!has) setShowInvitesPanel(false);
  }, [store.channelInvites.length, store.friendRequests.length]);

  useEffect(() => {
    Object.values(store.channelUsersMap).flat().forEach(u => preloadStaticFrame(u.avatarBase64));
    store.friends.forEach(f => preloadStaticFrame(f.avatarBase64));
    store.voiceUsers.forEach(u => preloadStaticFrame(u.avatarBase64));
    preloadStaticFrame(store.currentUser?.avatarBase64);
    preloadStaticFrame(store.currentCallUser?.avatarBase64);
  }, [store.channelUsersMap, store.friends, store.voiceUsers, store.currentUser?.avatarBase64, store.currentCallUser?.avatarBase64]);

  const userVolumesSaveTimerRef = useRef<NodeJS.Timeout | null>(null);

  useEffect(() => {
    if (!settingsLoadedRef.current || !isAuth) return;
    const serialized = serializeAudioSettings(settingsRef.current);
    if (serialized === lastSyncedSettingsRef.current) return;
    lastSyncedSettingsRef.current = serialized;

    saveLocalCache();
    if (settingsSaveTimerRef.current) clearTimeout(settingsSaveTimerRef.current);
    settingsSaveTimerRef.current = setTimeout(() => {
      settingsSaveTimerRef.current = null;
      const s = settingsRef.current;
      void signalRService.saveAudioSettings({
        inputVolume: s.inputVolume,
        outputVolume: s.outputVolume,
        selectedInput: s.selectedInput,
        selectedOutput: s.selectedOutput,
        noiseSuppression: s.noiseSuppression,
        userVolumes: useAppStore.getState().userVolumes,
        language: s.language,
        micThresholdMode: s.micThresholdMode,
        manualThresholdValue: s.manualThresholdValue,
        smartNoiseModel: s.smartNoiseModel,
        speechAnalyzer: s.speechAnalyzer,
        echoCancellation: s.echoCancellation,
        suppressionStrength: s.suppressionStrength,
        ultraLowLatency: s.ultraLowLatency
      });
    }, 500);
  }, [
    inputVolume, outputVolume, selectedInput, selectedOutput, noiseSuppression, isAuth, language,
    micThresholdMode, manualThresholdValue, smartNoiseModel, speechAnalyzerEnabled,
    echoCancellationEnabled, suppressionStrength, ultraLowLatency, saveLocalCache
  ]);

  useEffect(() => {
    if (!settingsLoadedRef.current || !isAuth) return;
    saveLocalCache();
  }, [autoLaunch, minimizeToTray, isAuth, saveLocalCache]);

  useEffect(() => {
    if (!isAuth) {
      setDesktopSettingsLoaded(false);
      return;
    }
    let cancelled = false;
    const getAutoLaunch = window.windowControls?.getAutoLaunch;
    const getMinimizeToTray = window.windowControls?.getMinimizeToTray;
    if (!getAutoLaunch && !getMinimizeToTray) {
      setDesktopSettingsLoaded(true);
      return;
    }
    Promise.allSettled([
      getAutoLaunch ? getAutoLaunch().then(v => { if (!cancelled) setAutoLaunch(v); }) : Promise.resolve(),
      getMinimizeToTray ? getMinimizeToTray().then(v => { if (!cancelled) setMinimizeToTray(v); }) : Promise.resolve()
    ]).then(() => {
      if (!cancelled) setDesktopSettingsLoaded(true);
    });
    return () => { cancelled = true; };
  }, [isAuth]);

  useEffect(() => {
    if (!settingsLoadedRef.current || !isAuth) return;
    const serializedVolumes = JSON.stringify(store.userVolumes);
    if (serializedVolumes === lastSyncedUserVolumesRef.current) return;
    lastSyncedUserVolumesRef.current = serializedVolumes;

    if (userVolumesSaveTimerRef.current) clearTimeout(userVolumesSaveTimerRef.current);
    userVolumesSaveTimerRef.current = setTimeout(() => {
      userVolumesSaveTimerRef.current = null;
      const s = settingsRef.current;
      void signalRService.saveAudioSettings({
        inputVolume: s.inputVolume,
        outputVolume: s.outputVolume,
        selectedInput: s.selectedInput,
        selectedOutput: s.selectedOutput,
        noiseSuppression: s.noiseSuppression,
        userVolumes: useAppStore.getState().userVolumes,
        language: s.language,
        micThresholdMode: s.micThresholdMode,
        manualThresholdValue: s.manualThresholdValue,
        smartNoiseModel: s.smartNoiseModel,
        speechAnalyzer: s.speechAnalyzer,
        echoCancellation: s.echoCancellation,
        suppressionStrength: s.suppressionStrength,
        ultraLowLatency: s.ultraLowLatency
      });
    }, 800);
  }, [store.userVolumes, isAuth]);

  useEffect(() => {
    const flushSettings = () => {
      if (settingsSaveTimerRef.current) {
        clearTimeout(settingsSaveTimerRef.current);
        settingsSaveTimerRef.current = null;
        if (userVolumesSaveTimerRef.current) {
          clearTimeout(userVolumesSaveTimerRef.current);
          userVolumesSaveTimerRef.current = null;
        }
        const s = settingsRef.current;
        void signalRService.saveAudioSettings({
          inputVolume: s.inputVolume,
          outputVolume: s.outputVolume,
          selectedInput: s.selectedInput,
          selectedOutput: s.selectedOutput,
          noiseSuppression: s.noiseSuppression,
          userVolumes: useAppStore.getState().userVolumes,
          language: s.language,
          micThresholdMode: s.micThresholdMode,
          manualThresholdValue: s.manualThresholdValue,
          smartNoiseModel: s.smartNoiseModel,
          speechAnalyzer: s.speechAnalyzer,
          echoCancellation: s.echoCancellation,
          suppressionStrength: s.suppressionStrength,
          ultraLowLatency: s.ultraLowLatency
        });
        saveLocalCache();
      } else if (userVolumesSaveTimerRef.current) {
        clearTimeout(userVolumesSaveTimerRef.current);
        userVolumesSaveTimerRef.current = null;
        const s = settingsRef.current;
        void signalRService.saveAudioSettings({
          inputVolume: s.inputVolume,
          outputVolume: s.outputVolume,
          selectedInput: s.selectedInput,
          selectedOutput: s.selectedOutput,
          noiseSuppression: s.noiseSuppression,
          userVolumes: useAppStore.getState().userVolumes,
          language: s.language,
          micThresholdMode: s.micThresholdMode,
          manualThresholdValue: s.manualThresholdValue,
          smartNoiseModel: s.smartNoiseModel,
          speechAnalyzer: s.speechAnalyzer,
          echoCancellation: s.echoCancellation,
          suppressionStrength: s.suppressionStrength,
          ultraLowLatency: s.ultraLowLatency
        });
      }
    };
    const unsub = window.windowControls?.onBeforeQuit?.(flushSettings);
    window.addEventListener('beforeunload', flushSettings);
    return () => {
      unsub?.();
      window.removeEventListener('beforeunload', flushSettings);
    };
  }, [saveLocalCache]);

  useEffect(() => {
    if (!isAuth || !serverConnected || joke) return;

    let cancelled = false;

    signalRService.getJokeOfTheDay().then((j: string) => {
      if (!cancelled) {
        setJoke(j || '__NO_JOKE__');
      }
    }).catch(() => {
      if (!cancelled) {
        setJoke('__NO_JOKE__');
      }
    });

    return () => {
      cancelled = true;
    };
  }, [isAuth, serverConnected, joke]);

  const closeAndResetModals = useCallback(() => {
    setNewChannelName('');
    setEditChannelName('');
    setEditChannelId(null);

    setFriendName('');
    setFriendRequestStatus('idle');
    setNewPassword('');
    setError('');
    setPrivacyError('');
    setShowPrivacyPass(false);
    setPrivacyStep('input');
    setIsChangingPassword(false);

    setEditProfileAvatarBase64(null);
    setEditProfileAvatarColor('#C81E70');
    setEditProfileAboutMe('');
    setIsEditingProfile(false);
    setIsLoginCopied(false);

    setInviteFriendSearch('');
    setSentInvites(new Set());
    setInviteLoadingChannelId(null);
    setIsChannelMembersLoading(false);
    inviteRequestIdRef.current++;
    membersRequestIdRef.current++;

    setContextMenu(null);
    setShowInvitesPanel(false);

    setShowCropper(false);
    setCropGifDataUrl(null);
    setCropImageSrc(null);
    setCropScale(1);
    setCropPos({ x: 0, y: 0 });
    setIsDragging(false);
    setCalibrationSuccess(false);

    setShowDeleteAccountModal(false);
    setDeleteConfirmText('');
    setDeleteAccountError('');
    setIsDeletingAccount(false);

    store.closeAllModals();
  }, [store]);

  const validateInput = useCallback((str: string) => {
    if (str.length < 4) return t('validation.minChars', 'минимум 4 символа');
    if (str.length > 25) return t('validation.maxChars', 'максимум 25 символов');
    if (!/^[a-zA-Z0-9!@#$%^&*()_+={}\[\]:;"'<>,.?/\\|-]+$/.test(str)) return t('validation.latinOnly', 'только латиница и цифры');
    return "";
  }, [t]);

  const validateName = useCallback((str: string) => {
    if (str.trim().length === 0) return t('validation.emptyName', 'имя не может быть пустым');
    if (str.length > 20) return t('validation.maxNameChars', 'максимум 20 символов');
    return "";
  }, [t]);

  const handleSaveBugReportLogs = useCallback(async () => {
    try {
      const invoke = window.__TAURI__?.core?.invoke;
      if (!invoke) {
        setDiagnosticsStatus(t('bugReport.failed'));
        return;
      }
      await invoke<string>('export_diagnostic_buffer');
      setDiagnosticsStatus(t('bugReport.saved'));
    } catch {
      setDiagnosticsStatus(t('bugReport.failed'));
    }
  }, [t]);

  const handleSendBugReportLogs = useCallback(async () => {
    if (isSendingBugReport) return;
    setIsSendingBugReport(true);
    setDiagnosticsStatus(t('bugReport.sending'));
    try {
      const invoke = window.__TAURI__?.core?.invoke;
      if (!invoke) {
        setDiagnosticsStatus(t('bugReport.sendFailed'));
        return;
      }
      const trimmedNote = bugReportNote.trim();
      const result = await invoke<{ ok?: boolean; issueNumber?: number | null }>('send_bug_report', {
        note: trimmedNote.length > 0 ? trimmedNote : null,
      });
      if (result?.issueNumber) {
        setDiagnosticsStatus(t('bugReport.sentWithNumber', { number: result.issueNumber }));
      } else {
        setDiagnosticsStatus(t('bugReport.sent'));
      }
      setBugReportNote('');
    } catch (error) {
      const code = typeof error === 'string' ? error : '';
      if (code === 'bug-report-rate-limited') {
        setDiagnosticsStatus(t('bugReport.rateLimited'));
      } else if (code === 'bug-report-disabled') {
        setDiagnosticsStatus(t('bugReport.disabled'));
      } else if (code === 'bug-report-upstream-failed') {
        setDiagnosticsStatus(t('bugReport.upstreamFailed'));
      } else {
        setDiagnosticsStatus(t('bugReport.sendFailed'));
      }
    } finally {
      setIsSendingBugReport(false);
    }
  }, [bugReportNote, isSendingBugReport, t]);

  const handleCopyUsername = useCallback(() => {
    if (store.currentUser?.username) {
      navigator.clipboard.writeText(store.currentUser.username);
      setIsCopied(true);
      setTimeout(() => setIsCopied(false), 2000);
    }
  }, [store.currentUser?.username]);

  const fetchCaptcha = useCallback(async () => {
    setIsCaptchaLoading(true);
    setCaptchaAnswer('');
    try {
      const challenge = await signalRService.getRegistrationCaptcha();
      setCaptchaData(challenge);
    } catch {
      setCaptchaData(null);
    } finally {
      setIsCaptchaLoading(false);
    }
  }, []);

  useEffect(() => {
    if (authStep === 'setup') {
      fetchCaptcha();
    }
  }, [authStep, fetchCaptcha]);

  const handleCheckLoginAvailability = useCallback(async (username: string): Promise<LoginAvailabilityResult> => {
    try {
      const connected = await signalRService.connect();
      if (!connected) return { status: 'offline' };
      const exists = await signalRService.checkUserExists(username);
      if (signalRService.lastAuthThrottleMessage) {
        return { status: 'throttled', message: signalRService.lastAuthThrottleMessage };
      }
      return { status: exists ? 'taken' : 'available' };
    } catch {
      return { status: 'offline' };
    }
  }, []);

  const handleLoginSubmit = useCallback(async (): Promise<'ok' | 'not_found' | 'invalid_password' | 'error'> => {
    if (authInFlightRef.current) return 'error';
    setError('');
    const loginErr = validateInput(login);
    const passErr = validateInput(password);
    if (loginErr) { setError(`${t('auth.login', 'логин')}: ${loginErr}`); return 'error'; }
    if (passErr) { setError(`${t('auth.password', 'пароль')}: ${passErr}`); return 'error'; }

    authInFlightRef.current = true;
    setIsLoading(true);
    try {
      const connected = await signalRService.connect();
      if (!connected) { setError(t('validation.connectionError', 'ошибка подключения к серверу')); return 'error'; }

      const exists = await signalRService.checkUserExists(login);
      if (signalRService.lastAuthThrottleMessage) {
        setError(signalRService.lastAuthThrottleMessage);
        return 'error';
      }
      if (!exists) {
        return 'not_found';
      }

      settingsLoadedRef.current = false;
      resetToDefaults();

      const loginResult = await signalRService.login(login, password);
      if (loginResult === 'ok') {
        const [serverSettings, jokeText] = await Promise.all([
          signalRService.loadAudioSettings(),
          signalRService.getJokeOfTheDay().catch(() => '__NO_JOKE__')
        ]);

        if (serverSettings) applySettings(serverSettings);
        setJoke(jokeText || '__NO_JOKE__');
        setServerConnected(true);
        setIsAuth(true);
        credentialsRef.current = { login, password };

        saveLocalCache();
        settingsLoadedRef.current = true;
        return 'ok';
      }
      if (loginResult === 'throttled') {
        setError(signalRService.lastAuthThrottleMessage ?? t('validation.networkError', 'ошибка сети, попробуйте ещё раз'));
        return 'error';
      }
      if (loginResult === 'invalid') {
        setError(t('validation.invalidPassword', 'неверный пароль!'));
        return 'invalid_password';
      }
      setError(t('validation.networkError', 'ошибка сети, попробуйте ещё раз'));
      return 'error';
    } catch {
      setError(t('validation.connectError', 'ошибка подключения'));
      return 'error';
    } finally {
      setIsLoading(false);
      authInFlightRef.current = false;
    }
  }, [login, password, validateInput, saveLocalCache, resetToDefaults, applySettings, t]);

  const handleRegisterSubmit = useCallback(async (): Promise<'ok' | 'login_taken' | 'captcha_error' | 'error'> => {
    if (authInFlightRef.current) return 'error';
    setError('');
    const loginErr = validateInput(login);
    const passErr = validateInput(password);
    if (loginErr) { setError(`${t('auth.login', 'логин')}: ${loginErr}`); return 'error'; }
    if (passErr) { setError(`${t('auth.password', 'пароль')}: ${passErr}`); return 'error'; }
    const nameErr = validateName(displayName);
    if (nameErr) { setError(nameErr); return 'error'; }
    if (!captchaAnswer.trim()) { setError(t('validation.captchaRequired', 'введите код с картинки')); return 'captcha_error'; }

    authInFlightRef.current = true;
    setIsLoading(true);
    try {
      const connected = await signalRService.connect();
      if (!connected) { setError(t('validation.connectionError', 'ошибка подключения к серверу')); return 'error'; }

      settingsLoadedRef.current = false;
      const success = await signalRService.register(
        login, password, displayName.trim(), avatarBase64, avatarColor, captchaData?.id, captchaAnswer.trim()
      );
      if (success) {
        resetToDefaults();
        const jokeText = await signalRService.getJokeOfTheDay().catch(() => '__NO_JOKE__');

        setJoke(jokeText || '__NO_JOKE__');
        setServerConnected(true);
        setIsAuth(true);
        credentialsRef.current = { login, password };

        saveLocalCache();
        settingsLoadedRef.current = true;
        return 'ok';
      }

      setCaptchaAnswer('');
      fetchCaptcha();
      if (signalRService.lastRegisterError === 'CAPTCHA_INVALID') {
        setError(t('validation.invalidCaptcha', 'неверный код с картинки'));
        return 'captcha_error';
      }
      if (signalRService.lastRegisterError === 'CAPTCHA_EXPIRED') {
        setError(t('validation.expiredCaptcha', 'код устарел, обновите картинку'));
        return 'captcha_error';
      }
      if (signalRService.lastRegisterError === 'CAPTCHA_REQUIRED') {
        setError(t('validation.captchaRequired', 'введите код с картинки'));
        return 'captcha_error';
      }
      if (signalRService.lastAuthThrottleMessage) {
        setError(signalRService.lastAuthThrottleMessage);
        return 'error';
      }
      const existsNow = await signalRService.checkUserExists(login).catch(() => false);
      if (existsNow && !signalRService.lastAuthThrottleMessage) {
        return 'login_taken';
      }
      setError(t('validation.registerError', 'ошибка регистрации'));
      return 'error';
    } catch {
      setCaptchaAnswer('');
      setError(t('validation.connectError', 'ошибка подключения'));
      return 'error';
    } finally {
      setIsLoading(false);
      authInFlightRef.current = false;
    }
  }, [login, password, displayName, avatarBase64, avatarColor, captchaData, captchaAnswer, fetchCaptcha, validateInput, validateName, saveLocalCache, resetToDefaults, t]);

  const handleManualCalibration = useCallback(async () => {
    if (isCalibrating || !webrtc.isCalibrationAvailable()) return;

    setIsCalibrating(true);
    setCalibrationSuccess(false);
    setCalibrationPhase('preparing');
    setCalibrationCountdown(0);

    let interval: ReturnType<typeof setInterval> | null = null;

    try {
      await webrtc.calibrateMic(4500, () => {
        const startedAt = Date.now();
        setCalibrationPhase('voice');
        setCalibrationCountdown(5);
        interval = setInterval(() => {
          const elapsed = Math.floor((Date.now() - startedAt) / 1000);
          if (elapsed < 5) {
            setCalibrationPhase('voice');
            setCalibrationCountdown(5 - elapsed);
          } else {
            setCalibrationPhase('checking');
            setCalibrationCountdown(0);
            if (interval) clearInterval(interval);
          }
        }, 200);
      });
      setCalibrationSuccess(true);
    } catch (err) {
      const code = err instanceof CalibrationError ? err.code : null;
      console.error('Manual calibration failed:', {
        code: code ?? (err instanceof Error ? err.message : String(err)),
        detail: err instanceof CalibrationError ? err.detail : '',
        ...webrtc.getCalibrationDiagnostics()
      });
      const message = code === 'CALIBRATION_ENGINE_UNAVAILABLE'
        ? t('toasts.calibrationEngineUnavailable', 'шумоподавление не запустилось на этом устройстве. перезапустите приложение.')
        : code === 'CALIBRATION_NO_MIC'
          ? t('toasts.calibrationNoMic', 'микрофон недоступен. проверьте устройство ввода и повторите.')
          : code === 'CALIBRATION_BUSY'
            ? t('toasts.calibrationBusy', 'калибровка уже идёт. дождитесь её окончания.')
            : code === 'CALIBRATION_TIMEOUT'
              ? t('toasts.calibrationTimeout', 'микрофон перестал отдавать звук. проверьте устройство и повторите.')
              : code === 'CALIBRATION_NEEDS_VOICE'
                ? t('toasts.calibrationNeedVoice', 'говорите обычным голосом на протяжении всей калибровки и повторите.')
                : t('toasts.calibrationFailedRetry', 'калибровка не удалась. повторите.');
      store.setSystemToast(message);
      setTimeout(() => {
        const currentStore = useAppStore.getState();
        if (currentStore.systemToast === message) {
          currentStore.setSystemToast(null);
        }
      }, 4000);
    } finally {
      if (interval) clearInterval(interval);
      setIsCalibrating(false);
      setCalibrationPhase('idle');
    }
  }, [isCalibrating, store, t]);

  const handleLogout = useCallback(async () => {
    if (isLoggingOutRef.current) return;
    isLoggingOutRef.current = true;
    try {
      settingsLoadedRef.current = false;

      closeAndResetModals();

      await signalRService.signOut();

      await deepWipeOnLogout();

      resetToDefaults();

      store.logout();
      store.setFullChannelState({});
      store.clearChannelMemberData();

      setJoke('');

      setDisplayName('');
      setAvatarBase64(null);
      setAvatarColor('#C81E70');

      credentialsRef.current = { login: '', password: '' };

      setLogin('');
      setPassword('');
      setShowPassword(false);
      setError('');
      setAuthStep('login');
      setIsAuth(false);

      requestAnimationFrame(() => {
        requestAnimationFrame(() => {
          const loginInput = document.querySelector(
            'input[type="text"]'
          ) as HTMLInputElement | null;

          loginInput?.focus();
        });
      });
    } finally {
      isLoggingOutRef.current = false;
    }
  }, [
    closeAndResetModals,
    deepWipeOnLogout,
    resetToDefaults,
    store,
    store.currentCallUser,
    store.currentChannelId
  ]);

  useEffect(() => {
    const unsub = signalRService.onForceLogout(() => {
      void handleLogout();
    });
    return unsub;
  }, [handleLogout]);

  const handleAutoLaunchToggle = useCallback(async (enabled: boolean) => {
    const prev = autoLaunch;
    setAutoLaunch(enabled);
    try {
      await window.windowControls.setAutoLaunch(enabled);
    } catch {
      setAutoLaunch(prev);
    }
  }, [autoLaunch]);

  const handleUltraLowLatencyToggle = useCallback((enabled: boolean) => {
    setUltraLowLatency(enabled);
    if (enabled) {
      const prevSettings = {
        noiseSuppression,
        echoCancellation: echoCancellationEnabled,
        speechAnalyzer: speechAnalyzerEnabled
      };
      try {
        localStorage.setItem('zabor_pre_ultra_low_settings', JSON.stringify(prevSettings));
      } catch { }
      settingsRef.current = {
        ...settingsRef.current,
        ultraLowLatency: true,
        noiseSuppression: false,
        echoCancellation: false,
        speechAnalyzer: false
      };
      setNoiseSuppression(false);
      webrtc.setNoiseSuppression(false);
      setEchoCancellationEnabled(false);
      webrtc.setEchoCancellationEnabled(false);
      setSpeechAnalyzerEnabled(false);
      webrtc.setSpeechAnalyzerEnabled(false);
    } else {
      let restored = { noiseSuppression: true, echoCancellation: true, speechAnalyzer: false };
      try {
        const raw = localStorage.getItem('zabor_pre_ultra_low_settings');
        if (raw) restored = { ...restored, ...JSON.parse(raw) };
      } catch { }
      try {
        localStorage.removeItem('zabor_pre_ultra_low_settings');
      } catch { }
      settingsRef.current = {
        ...settingsRef.current,
        ultraLowLatency: false,
        noiseSuppression: restored.noiseSuppression,
        echoCancellation: restored.echoCancellation,
        speechAnalyzer: restored.speechAnalyzer
      };
      setNoiseSuppression(restored.noiseSuppression);
      webrtc.setNoiseSuppression(restored.noiseSuppression);
      setEchoCancellationEnabled(restored.echoCancellation);
      webrtc.setEchoCancellationEnabled(restored.echoCancellation);
      setSpeechAnalyzerEnabled(restored.speechAnalyzer);
      webrtc.setSpeechAnalyzerEnabled(restored.speechAnalyzer);
    }
    webrtc.setUltraLowLatency(enabled);
  }, [noiseSuppression, echoCancellationEnabled, speechAnalyzerEnabled]);

  const closeChangePasswordModal = useCallback(() => {
    setNewPassword('');
    setPrivacyError('');
    setShowPrivacyPass(false);
    setPrivacyStep('input');
    setIsChangingPassword(false);
    store.setModal('privacy', false);
  }, [store]);

  const handleRequestChangePassword = useCallback(() => {
    setPrivacyError('');
    const passErr = validateInput(newPassword);
    if (passErr) {
      setPrivacyError(passErr);
      return;
    }
    if (newPassword === password) {
      setPrivacyError(t('settings.privacy.samePassword', 'новый пароль совпадает с текущим'));
      return;
    }
    setPrivacyStep('confirm');
  }, [newPassword, password, validateInput, t]);

  const changePassword = useCallback(async () => {
    setPrivacyError('');
    const passErr = validateInput(newPassword);
    if (passErr) {
      setPrivacyStep('input');
      setPrivacyError(passErr);
      return;
    }
    if (newPassword === password) {
      setPrivacyStep('input');
      setPrivacyError(t('settings.privacy.samePassword', 'новый пароль совпадает с текущим'));
      return;
    }
    setIsChangingPassword(true);
    try {
      const success = await signalRService.changePassword(newPassword);
      if (success) {
        setPassword(newPassword);
        credentialsRef.current = { ...credentialsRef.current, password: newPassword };
        saveLocalCache();
        closeChangePasswordModal();
        const successMsg = t('toasts.passwordChanged', 'пароль успешно изменён');
        store.setSystemToast(successMsg);
        setTimeout(() => {
          if (useAppStore.getState().systemToast === successMsg) {
            useAppStore.getState().setSystemToast(null);
          }
        }, 3000);
      } else {
        setPrivacyError(t('settings.privacy.changePasswordFailed', 'не удалось сменить пароль'));
      }
    } catch {
      setPrivacyError(t('settings.privacy.changePasswordFailed', 'не удалось сменить пароль'));
    } finally {
      setIsChangingPassword(false);
    }
  }, [newPassword, password, validateInput, saveLocalCache, closeChangePasswordModal, store, t]);

  const handleDeleteAccount = useCallback(async () => {
    const expectedWord = t('settings.privacy.deleteAccountConfirmWord', 'подтверждаю').trim().toLowerCase();
    const normalizedInput = deleteConfirmText.trim().toLowerCase();
    if (normalizedInput !== expectedWord && normalizedInput !== 'подтверждаю' && normalizedInput !== 'confirm') {
      return;
    }
    setIsDeletingAccount(true);
    setDeleteAccountError('');
    try {
      const ok = await signalRService.deleteAccount();
      if (ok) {
        setShowDeleteAccountModal(false);
        setDeleteConfirmText('');
        setDeleteAccountError('');
        await handleLogout();
      } else {
        setDeleteAccountError(t('settings.privacy.deleteAccountFailed', 'не удалось удалить аккаунт'));
      }
    } catch {
      setDeleteAccountError(t('settings.privacy.deleteAccountFailed', 'не удалось удалить аккаунт'));
    } finally {
      setIsDeletingAccount(false);
    }
  }, [deleteConfirmText, t, handleLogout]);

  const saveProfileChanges = useCallback(async () => {
    const user = store.currentUser;
    if (!user) return;
    const nameErr = validateName(editProfileDisplayName);
    if (nameErr) { setError(nameErr); return; }
    const finalAvatar = editProfileAvatarBase64 ?? user.avatarBase64;
    const finalColor = editProfileAvatarBase64 ? editProfileAvatarColor : user.avatarColor;
    const updatedUser = { ...user, displayName: editProfileDisplayName.trim(), avatarBase64: finalAvatar, avatarColor: finalColor, aboutMe: editProfileAboutMe.trim() };
    store.setCurrentUser(updatedUser);
    if (store.currentChannelId) store.setVoiceUsers(store.voiceUsers.map(u => u.id === user.id ? updatedUser : u));
    store.setFriends(store.friends.map(f => f.id === user.id ? updatedUser : f));
    saveLocalCache();
    setIsEditingProfile(false);
    signalRService.updateProfile(editProfileDisplayName.trim(), finalAvatar, finalColor, editProfileAboutMe.trim());
  }, [store.currentUser, editProfileDisplayName, editProfileAvatarBase64, editProfileAvatarColor, editProfileAboutMe, validateName, saveLocalCache]);

  const handleCreateChannel = useCallback(async () => {
    const nameErr = validateName(newChannelName);
    if (nameErr) { setError(nameErr); return; }
    closeAndResetModals();
    signalRService.createChannel(newChannelName.trim());
  }, [newChannelName, validateName, closeAndResetModals]);

  const saveChannelEdit = useCallback(async () => {
    if (!editChannelId) return;
    const nameErr = validateName(editChannelName);
    if (nameErr) { setError(nameErr); return; }
    const id = editChannelId;
    const name = editChannelName.trim();
    closeAndResetModals();
    signalRService.updateChannel(id, name);
  }, [editChannelId, editChannelName, validateName, closeAndResetModals]);

  const reportChannelJoinStatus = useCallback((status: 'ok' | 'network' | 'mic_failed' | 'full', channelId?: string) => {
    if (status === 'ok' || status === 'mic_failed') return;
    if (status === 'full') {
      const ch = useAppStore.getState().channels.find(c => c.id === channelId);
      setChannelFullMax(getChannelMaxUsers(ch));
      store.setModal('channelFull', true);
      return;
    }
    if (useAppStore.getState().isJoiningChannel) return;
    const message = t('toasts.channelJoinFailed', 'не удалось войти в канал: сервер не ответил. попробуйте снова.');
    store.setSystemToast(message);
    setTimeout(() => {
      const currentStore = useAppStore.getState();
      if (currentStore.systemToast === message) currentStore.setSystemToast(null);
    }, 4000);
  }, [store, t]);

  const handleChannelClick = useCallback(async (channelId: string) => {
    if (store.currentChannelId === channelId) return;
    if (store.currentChannelId || store.currentCallUser) {
      store.setPendingChannelSwitch(channelId); store.setModal('channelSwitch', true); return;
    }
    const status = await signalRService.joinChannel(channelId);
    reportChannelJoinStatus(status, channelId);
  }, [store.currentChannelId, store.currentCallUser, reportChannelJoinStatus]);

  const confirmChannelSwitch = useCallback(async () => {
    if (!store.pendingChannelSwitch || isSwitchingChannel) return;
    const targetId = store.pendingChannelSwitch;
    setIsSwitchingChannel(true);
    store.setPendingChannelSwitch(null);
    store.setModal('channelSwitch', false);
    try {
      let status: 'ok' | 'network' | 'mic_failed' | 'full';
      if (store.currentCallUser) {
        await signalRService.endCall();
        status = await signalRService.joinChannel(targetId);
      } else {
        status = await signalRService.switchChannel(targetId);
      }
      reportChannelJoinStatus(status, targetId);
    } finally {
      setIsSwitchingChannel(false);
    }
  }, [store.pendingChannelSwitch, store.currentCallUser, isSwitchingChannel, reportChannelJoinStatus]);

  const cancelChannelSwitch = useCallback(() => {
    store.setPendingChannelSwitch(null);
    store.setModal('channelSwitch', false);
  }, []);

  const handleAddFriend = useCallback(async () => {
    if (!friendName.trim() || friendRequestStatus === 'loading' || friendRequestStatus === 'sent') return;
    setFriendRequestStatus('loading');
    const user = await signalRService.getUserByUsername(friendName.trim());
    if (user) {
      closeAndResetModals();
      store.setSelectedProfileUser(user, 'none');
      store.setModal('profile', true);
    } else {
      setFriendRequestStatus('notfound');
    }
  }, [friendName, friendRequestStatus, store, closeAndResetModals]);

  const handleAcceptChannelInvite = useCallback(async (channelId: string) => {
    const accepted = await signalRService.acceptChannelInvite(channelId);
    if (!accepted) return;
    if (store.currentChannelId || store.currentCallUser) {
      store.setPendingChannelSwitch(channelId); store.setModal('channelSwitch', true); return;
    }
    const status = await signalRService.joinChannel(channelId);
    reportChannelJoinStatus(status, channelId);
  }, [store.currentChannelId, store.currentCallUser, reportChannelJoinStatus]);

  const handleDeclineChannelInvite = useCallback((channelId: string) => {
    signalRService.declineChannelInvite(channelId);
  }, []);

  const handleAcceptChannelCall = useCallback(async (channelId: string) => {
    const current = useAppStore.getState();
    if (current.channelInvites.some(invite => invite.channelId === channelId)) {
      const accepted = await signalRService.acceptChannelInvite(channelId);
      if (!accepted) return;
      const latest = useAppStore.getState();
      latest.setChannelInvites(latest.channelInvites.filter(invite => invite.channelId !== channelId));
    }
    const latest = useAppStore.getState();
    if (latest.currentChannelId || latest.currentCallUser) {
      latest.setPendingChannelSwitch(channelId);
      latest.setModal('channelSwitch', true);
      return;
    }
    const status = await signalRService.joinChannel(channelId);
    reportChannelJoinStatus(status, channelId);
  }, [reportChannelJoinStatus]);

  const handleDeclineChannelCall = useCallback((channelId: string) => {
    const current = useAppStore.getState();
    current.setModal('incomingChannelInvite', false);
    current.setIncomingChannelInvite(null);
    signalRService.stopRingtone();
    if (current.channelInvites.some(invite => invite.channelId === channelId)) {
      signalRService.declineChannelInvite(channelId);
    }
  }, []);

  const handleInviteToChannel = useCallback(async (friendId: string) => {
    const ch = store.selectedChannelForInvite;
    if (!ch) return;
    if (store.currentChannelId !== ch.id) return;
    const members = useAppStore.getState().channelMembersCache[ch.id] || [];
    if (members.length >= getChannelMaxUsers(ch)) {
      store.setModal('inviteToChannel', false);
      store.setModal('channelInviteFull', true);
      return;
    }
    addSentInvite(friendId);
    const sent = await signalRService.sendChannelInvite(friendId, ch.id, ch.name);
    if (!sent) removeSentInvite(friendId);
  }, [store.selectedChannelForInvite, store.currentChannelId, addSentInvite, removeSentInvite]);

  const openChannelMembers = useCallback(async (ch: VoiceChannel) => {
    const currentStore = useAppStore.getState();
    const requestId = ++membersRequestIdRef.current;
    currentStore.setSelectedChannelForMembers(ch);
    const cached = currentStore.channelMembersCache[ch.id];
    currentStore.setChannelMembers(cached || []);
    currentStore.setModal('channelMembers', true);
    setChannelMembersError(false);
    setIsChannelMembersLoading(!cached);

    try {
      const members = await signalRService.getChannelMembersList(ch.id);
      const latestStore = useAppStore.getState();
      if (requestId === membersRequestIdRef.current && latestStore.selectedChannelForMembers?.id === ch.id) {
        if (Array.isArray(members)) {
          setChannelMembersError(false);
          latestStore.setChannelMembers(members);
          latestStore.setChannelMembersCache(ch.id, members);
        } else if (!cached) {
          setChannelMembersError(true);
        }
      }
    } catch (e) {
      console.error("Failed to sync channel members", e);
      if (requestId === membersRequestIdRef.current && !cached) setChannelMembersError(true);
    } finally {
      if (requestId === membersRequestIdRef.current) setIsChannelMembersLoading(false);
    }
  }, []);

  const openInviteToChannel = useCallback(async (ch: VoiceChannel) => {
    if (inviteLoadingChannelId || useAppStore.getState().currentChannelId !== ch.id) return;
    const requestId = ++inviteRequestIdRef.current;
    const currentStore = useAppStore.getState();
    currentStore.setSelectedChannelForInvite(ch);

    const cached = currentStore.channelMembersCache[ch.id];
    if (cached) {
      if (cached.length >= getChannelMaxUsers(ch)) {
        currentStore.setModal('channelInviteFull', true);
        return;
      }
      currentStore.setModal('inviteToChannel', true);
    } else {
      setInviteLoadingChannelId(ch.id);
    }

    try {
      const members = await signalRService.getChannelMembersList(ch.id);
      if (requestId !== inviteRequestIdRef.current || !Array.isArray(members)) return;
      const latestStore = useAppStore.getState();
      if (latestStore.currentChannelId !== ch.id) return;
      latestStore.setChannelMembersCache(ch.id, members);
      if (members.length >= getChannelMaxUsers(ch)) {
        latestStore.setModal('inviteToChannel', false);
        latestStore.setModal('channelInviteFull', true);
        return;
      }
      if (!cached) {
        latestStore.setModal('inviteToChannel', true);
      }
    } catch (error) {
      console.error('Failed to prepare channel invite list', error);
    } finally {
      if (requestId === inviteRequestIdRef.current) setInviteLoadingChannelId(null);
    }
  }, [inviteLoadingChannelId]);

  const handleKickConfirm = useCallback(async () => {
    const ch = store.selectedChannelForMembers;
    const u = store.userToKick;
    store.setModal('kickConfirm', false);
    store.setUserToKick(null);
    if (ch && u) signalRService.kickFromChannel(ch.id, u.id);
  }, [store.selectedChannelForMembers, store.userToKick]);

  const showAdminBlockFeedback = useCallback(() => {
    setControlsShake(true);
    setTimeout(() => setControlsShake(false), 600);

    if (adminBlockTimerRef.current) clearTimeout(adminBlockTimerRef.current);

    setAdminBlockToast(t('toasts.adminRestricted', 'администратор запретил это действие'));
    adminBlockTimerRef.current = setTimeout(() => {
      setAdminBlockToast('__hiding__');
      setTimeout(() => setAdminBlockToast(null), 400);
    }, 2500);
  }, [t]);

  const toggleMute = useCallback(() => {
    if (!store.currentUser) return;

    if (store.currentUser.isServerMuted || store.currentUser.isServerDeafened) {
      showAdminBlockFeedback();
      return;
    }

    if (store.currentUser.isDeafened) return;

    const nextMuted = !store.currentUser.isMuted;
    store.setCurrentUser({ ...store.currentUser, isMuted: nextMuted });
    signalRService.toggleState(nextMuted, store.currentUser.isDeafened);
  }, [store.currentUser, showAdminBlockFeedback]);

  const toggleDeafen = useCallback(() => {
    if (!store.currentUser) return;

    if (store.currentUser.isServerDeafened) {
      showAdminBlockFeedback();
      return;
    }

    const nextDeafened = !store.currentUser.isDeafened;
    const nextMuted = nextDeafened ? true : store.currentUser.isMuted;
    store.setCurrentUser({ ...store.currentUser, isDeafened: nextDeafened, isMuted: nextMuted });
    signalRService.toggleState(nextMuted, nextDeafened);
    webrtc.setDeafened(nextDeafened);
  }, [store.currentUser, showAdminBlockFeedback]);

  const handleAcceptCall = useCallback(async () => {
    if (store.incomingCall) {
      setCallView('full');
      await signalRService.acceptCall(store.incomingCall.callerId);
    }
  }, [store.incomingCall]);

  const handleDeclineCall = useCallback(async () => {
    if (store.incomingCall) await signalRService.declineCall(store.incomingCall.callerId);
  }, [store.incomingCall]);

  const handleEndCall = useCallback(async () => {
    await signalRService.endCall();
  }, []);

  const handleStopStream = useCallback(async () => {
    try {
      const myId = store.currentUser?.id || '';
      if (store.activeStreamId === myId) {
        store.setActiveStreamId(null);
        if (store.isStreamFullscreen) store.setStreamFullscreen(false);
      }
      webrtc.stopScreenShare();
      await signalRService.stopStream();
      store.setStreamRemoteControlAllowed(false);
      store.updateUserStatus(myId, { isStreaming: false, streamQuality: undefined, allowRemoteControl: false });
    } catch (e) {
      console.error(e);
    }
  }, [store]);

  const handleStartStream = useCallback(async (sourceId: string, quality: 'low' | 'medium' | 'high' | 'camera', includeAudio: boolean, allowRemoteControl = false) => {
    try {
      setShowStreamPicker(false);
      store.setStreamRemoteControlAllowed(allowRemoteControl);
      await webrtc.startScreenShare(sourceId, quality, includeAudio, allowRemoteControl);
      const ok = await signalRService.startStream(quality);
      if (ok) {
        store.updateUserStatus(store.currentUser?.id || '', { isStreaming: true, streamQuality: quality, allowRemoteControl });
      } else {
        webrtc.stopScreenShare();
        store.setSystemToast(t('toasts.streamLimitReached', 'в канале уже запущено максимальное количество стримов (3)'));
        store.setStreamRemoteControlAllowed(false);
      }
    } catch (e) {
      console.error(e);
      if ((e as Error)?.name === 'AbortError' && (e as Error)?.message === 'Screen share cancelled') return;
      webrtc.stopScreenShare();
      await signalRService.stopStream();
      store.setStreamRemoteControlAllowed(false);
      store.updateUserStatus(store.currentUser?.id || '', { isStreaming: false, streamQuality: undefined, allowRemoteControl: false });
      const isCancellation = (e as any)?.name === 'NotAllowedError' || (e as any)?.message?.includes('Permission denied') || (e as any)?.name === 'AbortError';
      if (!isCancellation) {
        store.setSystemToast(t('toasts.streamStartFailed', 'не удалось запустить трансляцию экрана'));
      }
    }
  }, [store]);

  const handleToggleRemoteControl = useCallback(() => {
    const streamerId = store.activeStreamId;
    if (!streamerId || streamerId === store.currentUser?.id) return;

    const next = !store.isRemoteControlling;
    if (next) {
      const streamerUser = store.voiceUsers.find(u => u.id === streamerId)
        || (store.currentCallUser?.id === streamerId ? store.currentCallUser : null)
        || store.friends.find(u => u.id === streamerId);
      const isRcPermitted = (streamerUser ? (
        streamerUser.streamQuality !== 'camera' && (
          streamerUser.allowRemoteControl === true ||
          (streamerUser.allowRemoteControl !== false && streamerUser.streamQuality === 'medium') ||
          store.remoteStreamsAllowControl?.[streamerId] === true
        )
      ) : false) || store.remoteStreamsAllowControl?.[streamerId] === true;
      if (!isRcPermitted) return;

      if (store.isRemoteControlRevoked) {
        store.setRemoteControlState({ isRevoked: false });
      }

      webrtc.ensureRemoteControlChannelForStreamer(streamerId);
      store.setRemoteControlState({ isControlling: true, isHostActive: false });
      void webrtc.switchViewerToP2PForRemoteControl(streamerId);
      webrtc.sendViewerSignal(streamerId, RC_OP_START);
    } else {
      webrtc.sendViewerSignal(streamerId, RC_OP_STOP);
      webrtc.sendViewerSignal(streamerId, RC_OP_RESET);
      store.setRemoteControlState({ isControlling: false });
    }
  }, [store]);

  const openMyAchievements = useCallback(async () => {
    store.setAchievementsError(false);
    store.setAchievementsData(null);
    store.setAchievementsViewUserId(null);
    store.setModal('achievements', true);
    const data = await signalRService.getMyAchievements();
    store.setAchievementsData(data);
  }, []);

  const openUserAchievements = useCallback(async (userId: string) => {
    store.setAchievementsError(false);
    store.setAchievementsData(null);
    store.setAchievementsViewUserId(userId);
    store.setModal('achievements', true);
    const data = await signalRService.getUserAchievements(userId);
    store.setAchievementsData(data);
  }, []);

  const handleContextMenu = useCallback((e: React.MouseEvent, type: 'channel' | 'friend' | 'voiceUser' | 'channelMember' | 'stream', item: any) => {
    e.preventDefault();
    if ((type === 'voiceUser' || type === 'channelMember' || type === 'stream') && item.id === store.currentUser?.id) return;
    if (type === 'channelMember') {
      const canInvite = store.currentChannelId === store.selectedChannelForMembers?.id;
      const canKick = store.selectedChannelForMembers?.ownerId === store.currentUser?.id;
      if (!canInvite && !canKick) return;
    }
    const menuWidth = 192;
    const menuHeight = 180;
    const x = Math.max(8, Math.min(e.clientX, window.innerWidth - menuWidth - 8));
    const y = Math.max(8, Math.min(e.clientY, window.innerHeight - menuHeight - 8));
    setContextMenu({ visible: true, x, y, type, item });
  }, [store.currentUser?.id, store.currentChannelId, store.selectedChannelForMembers?.id, store.selectedChannelForMembers?.ownerId]);

  const loadDevices = useCallback(async () => {
    try {
      const result = await webrtc.handleAudioDeviceChange();
      setAudioDevices({ inputs: result.inputs, outputs: result.outputs });
      if (result.inputs.length > 0) setSelectedInput(result.inputDeviceId);
      if (result.outputs.length > 0) setSelectedOutput(result.outputDeviceId);
    } catch (error) {
      console.warn('[Audio] Failed to validate audio devices:', error);
    }
  }, []);

  useEffect(() => {
    if (!isAuth) return;
    void loadDevices();
  }, [isAuth, loadDevices]);

  useEffect(() => {
    let deviceChangeTimer: NodeJS.Timeout | null = null;
    let disposed = false;

    const handleDeviceChange = () => {
      if (deviceChangeTimer) clearTimeout(deviceChangeTimer);
      deviceChangeTimer = setTimeout(async () => {
        try {
          const result = await webrtc.handleAudioDeviceChange();
          if (disposed) return;
          setAudioDevices({ inputs: result.inputs, outputs: result.outputs });
          setSelectedInput(result.inputDeviceId);
          setSelectedOutput(result.outputDeviceId);
        } catch (error) {
          console.warn('[Audio] Failed to reconcile changed devices:', error);
        }
      }, 300);
    };

    navigator.mediaDevices?.addEventListener('devicechange', handleDeviceChange);

    const onFocus = () => {
      if (webrtc.isFallbackMic()) {
        void webrtc.retryMicCaptureIfFallback().then(() => {
          if (!disposed) void loadDevices();
        });
      }
    };
    window.addEventListener('focus', onFocus);

    let permissionStatus: PermissionStatus | null = null;
    if (typeof navigator !== 'undefined' && navigator.permissions?.query) {
      navigator.permissions.query({ name: 'microphone' as PermissionName }).then(status => {
        if (disposed) return;
        permissionStatus = status;
        status.onchange = () => {
          if (disposed) return;
          if (status.state === 'granted') {
            void webrtc.retryMicCaptureIfFallback().then(() => {
              if (!disposed) void loadDevices();
            });
          }
        };
      }).catch(() => { });
    }

    return () => {
      disposed = true;
      if (deviceChangeTimer) clearTimeout(deviceChangeTimer);
      navigator.mediaDevices?.removeEventListener('devicechange', handleDeviceChange);
      window.removeEventListener('focus', onFocus);
      if (permissionStatus) permissionStatus.onchange = null;
    };
  }, [loadDevices]);

  const rgbToHsl = useCallback((r: number, g: number, b: number) => {
    r /= 255; g /= 255; b /= 255;
    const max = Math.max(r, g, b), min = Math.min(r, g, b);
    let h = 0, s = 0; const l = (max + min) / 2;
    if (max !== min) {
      const d = max - min; s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
      switch (max) { case r: h = ((g - b) / d + (g < b ? 6 : 0)) / 6; break; case g: h = ((b - r) / d + 2) / 6; break; case b: h = ((r - g) / d + 4) / 6; break; }
    }
    return { h, s, l };
  }, []);

  const hslToRgb = useCallback((h: number, s: number, l: number) => {
    let r: number, g: number, b: number;
    if (s === 0) { r = g = b = l; } else {
      const hue2rgb = (p: number, q: number, t: number) => { if (t < 0) t += 1; if (t > 1) t -= 1; if (t < 1 / 6) return p + (q - p) * 6 * t; if (t < 1 / 2) return q; if (t < 2 / 3) return p + (q - p) * (2 / 3 - t) * 6; return p; };
      const q = l < 0.5 ? l * (1 + s) : l + s - l * s, p = 2 * l - q;
      r = hue2rgb(p, q, h + 1 / 3); g = hue2rgb(p, q, h); b = hue2rgb(p, q, h - 1 / 3);
    }
    return { r: Math.round(r * 255), g: Math.round(g * 255), b: Math.round(b * 255) };
  }, []);

  const getDominantColor = useCallback((ctx: CanvasRenderingContext2D, width: number, height: number): string => {
    try {
      const imageData = ctx.getImageData(0, 0, width, height).data;
      const pixels: { r: number; g: number; b: number; brightness: number; saturation: number }[] = [];
      for (let i = 0; i < imageData.length; i += 16) {
        const r = imageData[i], g = imageData[i + 1], b = imageData[i + 2], a = imageData[i + 3];
        if (a < 128 || (r < 20 && g < 20 && b < 20) || (r > 235 && g > 235 && b > 235)) continue;
        const max = Math.max(r, g, b), min = Math.min(r, g, b);
        const brightness = (max + min) / 2;
        const saturation = max === min ? 0 : (max - min) / (255 - Math.abs(max + min - 255));
        pixels.push({ r, g, b, brightness, saturation });
      }
      if (pixels.length === 0) return '#C81E70';
      const saturatedPixels = pixels.filter(p => p.saturation > 0.3 && p.brightness > 40 && p.brightness < 220);
      const targetPixels = saturatedPixels.length > 0 ? saturatedPixels : pixels;
      const colorClusters = new Map<string, { count: number; r: number; g: number; b: number }>();
      for (const pixel of targetPixels) {
        const key = `${Math.round(pixel.r / 32) * 32},${Math.round(pixel.g / 32) * 32},${Math.round(pixel.b / 32) * 32}`;
        if (!colorClusters.has(key)) colorClusters.set(key, { count: 0, r: 0, g: 0, b: 0 });
        const cluster = colorClusters.get(key)!;
        cluster.count++; cluster.r += pixel.r; cluster.g += pixel.g; cluster.b += pixel.b;
      }
      let maxCount = 0; let dominantCluster: { r: number; g: number; b: number } | null = null;
      for (const cluster of colorClusters.values()) {
        if (cluster.count > maxCount) { maxCount = cluster.count; dominantCluster = { r: Math.round(cluster.r / cluster.count), g: Math.round(cluster.g / cluster.count), b: Math.round(cluster.b / cluster.count) }; }
      }
      if (!dominantCluster) return '#C81E70';
      const hsl = rgbToHsl(dominantCluster.r, dominantCluster.g, dominantCluster.b);
      hsl.s = Math.min(1, hsl.s * 1.2); hsl.l = Math.max(0.45, Math.min(0.65, hsl.l));
      const finalRgb = hslToRgb(hsl.h, hsl.s, hsl.l);
      return `#${finalRgb.r.toString(16).padStart(2, '0')}${finalRgb.g.toString(16).padStart(2, '0')}${finalRgb.b.toString(16).padStart(2, '0')}`;
    } catch { return '#C81E70'; }
  }, [rgbToHsl, hslToRgb]);

  const applyCrop = useCallback(async () => {
    if (!imgRef.current || isCompressingAvatar) return;
    const img = imgRef.current;

    const targetSize = 256;
    const scaleFactor = targetSize / 200;
    const canvas = document.createElement('canvas');
    canvas.width = targetSize;
    canvas.height = targetSize;
    const ctx = canvas.getContext('2d', { willReadFrequently: true });
    if (!ctx) return;
    ctx.imageSmoothingEnabled = true;
    ctx.imageSmoothingQuality = 'high';

    const ratio = Math.min(targetSize / img.naturalWidth, targetSize / img.naturalHeight);
    const baseW = img.naturalWidth * ratio;
    const baseH = img.naturalHeight * ratio;

    ctx.fillStyle = '#000';
    ctx.fillRect(0, 0, targetSize, targetSize);
    ctx.translate(targetSize / 2, targetSize / 2);
    ctx.scale(cropScale, cropScale);
    ctx.translate((cropPos.x * scaleFactor) / cropScale, (cropPos.y * scaleFactor) / cropScale);
    ctx.drawImage(img, -baseW / 2, -baseH / 2, baseW, baseH);

    const hex = getDominantColor(ctx, targetSize, targetSize);

    let base64: string;

    if (cropGifDataUrl) {
      setIsCompressingAvatar(true);
      try {
        const invoke = window.__TAURI__?.core?.invoke;
        let optimized = cropGifDataUrl;
        if (invoke) {
          optimized = await invoke<string>('compress_gif_avatar', { dataUrl: cropGifDataUrl });
        }
        base64 = packGif(optimized, cropScale, cropPos.x, cropPos.y);
      } catch (error) {
        const code = typeof error === 'string' ? error : '';
        alert(code === 'avatar-too-large' ? t('common.avatarTooLarge') : t('common.avatarCompressFailed'));
        return;
      } finally {
        setIsCompressingAvatar(false);
      }
    } else {
      const webp = canvas.toDataURL('image/webp', 0.85);
      base64 = webp.startsWith('data:image/webp') ? webp : canvas.toDataURL('image/png');
    }

    if (base64.length > 1_500_000) {
      alert(t('common.avatarTooLarge'));
      return;
    }

    if (cropContext === 'setup') {
      setAvatarBase64(base64);
      setAvatarColor(hex);
    } else {
      setEditProfileAvatarBase64(base64);
      setEditProfileAvatarColor(hex);
    }
    setCropGifDataUrl(null);
    setShowCropper(false);
  }, [cropScale, cropPos, cropContext, cropGifDataUrl, getDominantColor, isCompressingAvatar, t]);

  const onFileChange = useCallback((e: React.ChangeEvent<HTMLInputElement>, context: 'setup' | 'profile') => {
    if (e.target.files?.[0]) {
      const file = e.target.files[0];
      if (file.size > 5 * 1024 * 1024) { alert(t('common.fileTooLarge')); return; }
      if (!file.type.startsWith('image/')) { alert(t('common.onlyImages')); return; }

      if (file.type === 'image/gif') {
        const reader = new FileReader();
        reader.onload = (ev) => {
          const gifDataUrl = ev.target?.result as string;
          if (gifDataUrl) {
            setCropGifDataUrl(gifDataUrl);
            setCropImageSrc(URL.createObjectURL(file));
            setCropScale(1);
            setCropPos({ x: 0, y: 0 });
            setCropContext(context);
            setShowCropper(true);
          }
        };
        reader.readAsDataURL(file);
        e.target.value = '';
        return;
      }

      setCropGifDataUrl(null);
      setCropImageSrc(URL.createObjectURL(file));
      setCropScale(1);
      setCropPos({ x: 0, y: 0 });
      setCropContext(context);
      setShowCropper(true);
    }
    e.target.value = '';
  }, []);

  const renderModal = useCallback((key: keyof typeof store.modals, content: React.ReactNode) => {
    return (
      <ModalOverlay open={store.modals[key]}>
        {content}
      </ModalOverlay>
    );
  }, [store.modals]);

  const renderCropper = () => {
    if (!showCropper || !cropImageSrc) return null;

    return (
      <div className="fixed inset-0 z-[100005] bg-black/90 flex items-center justify-center p-4 pt-[3.75rem]">
        <div className="glass-modal p-6 flex flex-col items-center w-[360px] max-w-full">
          <div className="w-full flex items-center justify-between mb-6">
            <h2 className="text-white text-xl font-bold">{t('auth.cropTitle')}</h2>
            <button
              onClick={() => {
                setShowCropper(false);
                setCropGifDataUrl(null);
                setCropImageSrc(null);
                setCropScale(1);
                setCropPos({ x: 0, y: 0 });
                setIsDragging(false);
              }}
              className="group text-textMuted hover:text-white transition-colors duration-200 p-1.5 rounded-lg hover:bg-surface/70"
            >
              <X weight="bold" size={24} />
            </button>
          </div>

          <div
            className="w-[200px] h-[200px] rounded-full overflow-hidden relative cursor-move bg-black shrink-0"
            style={{
              WebkitMaskImage: 'radial-gradient(circle closest-side at 50% 50%, #000 calc(100% - 1px), transparent 100%)',
              maskImage: 'radial-gradient(circle closest-side at 50% 50%, #000 calc(100% - 1px), transparent 100%)',
              WebkitBackfaceVisibility: 'hidden',
              WebkitTransform: 'translate3d(0, 0, 0)',
            }}
            onMouseDown={e => {
              setIsDragging(true);
              setDragStart({ x: e.clientX - cropPos.x, y: e.clientY - cropPos.y });
            }}
            onMouseMove={e => {
              if (isDragging) {
                setCropPos({ x: e.clientX - dragStart.x, y: e.clientY - dragStart.y });
              }
            }}
            onMouseUp={() => setIsDragging(false)}
            onMouseLeave={() => setIsDragging(false)}
            onWheel={e => setCropScale(s => Math.max(0.5, Math.min(5, s + (e.deltaY > 0 ? -0.1 : 0.1))))}
          >
            <img
              ref={imgRef}
              src={cropImageSrc}
              draggable={false}
              style={{
                position: 'absolute',
                left: '50%',
                top: '50%',
                transform: `translate(calc(-50% + ${cropPos.x}px), calc(-50% + ${cropPos.y}px)) scale(${cropScale})`,
                maxWidth: '100%',
                maxHeight: '100%',
                objectFit: 'contain'
              }}
            />
          </div>

          <Md3Slider min={0.5} max={3} step={0.05} value={cropScale} onChange={setCropScale} className="mt-6" />

          <div className="flex gap-4 mt-6 w-full">
            <button
              onClick={() => {
                setShowCropper(false);
                setCropGifDataUrl(null);
                setCropImageSrc(null);
                setCropScale(1);
                setCropPos({ x: 0, y: 0 });
                setIsDragging(false);
              }}
              className="flex-1 py-3 text-textMuted hover:bg-surface/70 rounded-xl font-bold transition-colors"
            >
              {t('common.cancel')}
            </button>
            <button
              disabled={isCompressingAvatar}
              onClick={() => { void applyCrop(); }}
              className="flex-1 py-3 bg-primary/90 text-white font-bold rounded-xl hover:opacity-90 disabled:opacity-50 transition-opacity"
            >
              {isCompressingAvatar ? t('common.loading') : t('common.apply')}
            </button>
          </div>
        </div>
      </div>
    );
  };

  const hasInvites = store.channelInvites.length > 0 || store.friendRequests.length > 0;
  const selectedChatFriend = activeTab === 'friends' ? store.friends.find(friend => friend.id === selectedChatFriendId) ?? null : null;
  const chatVisible = Boolean(selectedChatFriend && store.currentUser);
  const callHidden = Boolean(store.currentCallUser && activeTab === 'friends' && callView === 'chat' && chatVisible);

  useEffect(() => {
    const currentCallUserId = store.currentCallUser?.id ?? null;
    if (currentCallUserId && previousCallUserIdRef.current !== currentCallUserId) {
      setCallView('full');
    } else if (!currentCallUserId && previousCallUserIdRef.current) {
      setCallView('full');
    }
    previousCallUserIdRef.current = currentCallUserId;
  }, [store.currentCallUser?.id]);

  const openCallChat = useCallback(() => {
    const callUser = store.currentCallUser;
    if (!callUser) return;
    selectChatFriend(callUser.id);
    setActiveTab('friends');
    setCallView('chat');
  }, [store.currentCallUser, selectChatFriend]);

  useEffect(() => {
    if (store.currentUser?.id && isAuth) void chatPeer.initialize();
  }, [store.currentUser?.id, isAuth]);

  useEffect(() => {
    if (!isAuth) return;
    chatPeer.preconnect(store.friends.filter(friend => friend.isOnline).map(friend => friend.id));
  }, [isAuth, store.friends]);

  return (
    <>
      <div id="mouse-glow" />
      {!isAuth && (
        <AuthScreen
          authStep={authStep}
          setAuthStep={setAuthStep}
          login={login}
          setLogin={setLogin}
          password={password}
          setPassword={setPassword}
          showPassword={showPassword}
          setShowPassword={setShowPassword}
          displayName={displayName}
          setDisplayName={setDisplayName}
          avatarBase64={avatarBase64}
          setAvatarBase64={setAvatarBase64}
          avatarColor={avatarColor}
          setAvatarColor={setAvatarColor}
          captchaData={captchaData}
          captchaAnswer={captchaAnswer}
          setCaptchaAnswer={setCaptchaAnswer}
          isCaptchaLoading={isCaptchaLoading}
          fetchCaptcha={fetchCaptcha}
          error={error}
          setError={setError}
          isLoading={isLoading}
          validateInput={validateInput}
          validateName={validateName}
          onCheckLoginAvailability={handleCheckLoginAvailability}
          onLoginSubmit={handleLoginSubmit}
          onRegisterSubmit={handleRegisterSubmit}
          onAvatarFileChange={e => onFileChange(e, 'setup')}
          renderCropper={renderCropper}
          loginInputRef={loginInputRef}
          passwordInputRef={passwordInputRef}
        />
      )}

      {appLoading && (
        <div className={`fixed inset-0 z-[100000] flex flex-col bg-appBg transition-opacity duration-[600ms] select-none ${loadingFadeOut ? 'opacity-0 pointer-events-none' : 'opacity-100'}`}>
          <TitleBar />
          <div className="flex-1 flex items-center justify-center">
            <div className="flex flex-col items-center">
              <h1 className="text-5xl font-black text-white tracking-widest animate-pulse">ZABOR</h1>
              {showInitConnectionError && (
                <div className="flex flex-col items-center mt-2 animate-fade-in">
                  <p className="text-danger font-bold text-center">
                    {t(signalRService.isClientRejected ? 'main.connection.clientRejectedTitle' : 'main.connection.noConnection')}
                  </p>
                  {signalRService.lastConnectionError && (
                    <p className="text-white/60 text-xs mt-1 text-center max-w-[300px] break-words">
                      {signalRService.lastConnectionError}
                    </p>
                  )}
                </div>
              )}
            </div>
          </div>
        </div>
      )}

      {!appLoading && showReconnectingOverlay && isAuth && (
        <div className="fixed inset-0 z-[100000] flex flex-col bg-appBg select-none">
          <TitleBar />
          <div className="flex-1 flex items-center justify-center">
            <div className="flex flex-col items-center">
              <h1 className="text-5xl font-black text-white tracking-widest animate-pulse">ZABOR</h1>
              {showErrorText && (
                <div className="flex flex-col items-center mt-4 animate-fade-in">
                  <p className="text-danger font-bold text-center">
                    {t(signalRService.isClientRejected ? 'main.connection.clientRejectedTitle' : 'main.connection.reconnecting')}
                  </p>
                  {signalRService.lastConnectionError && (
                    <p className="text-white/60 text-xs mt-1 text-center max-w-[300px] break-words">
                      {signalRService.lastConnectionError}
                    </p>
                  )}
                </div>
              )}
            </div>
          </div>
        </div>
      )}

      <div className="flex flex-col h-screen w-screen bg-appBg text-textMain overflow-hidden relative select-none">
        <TitleBar />
        <div className="flex flex-1 overflow-hidden relative">
          {!store.isStreamFullscreen && (
            <div className="w-[344px] shrink-0 relative flex flex-col p-3 gap-3">
              <div className="glass-panel relative flex flex-col flex-1 min-h-0 overflow-hidden">

                {showInvitesPanel && (
                  <div className="absolute inset-0 bg-panelBg/[0.94] backdrop-blur-2xl z-[60] flex flex-col animate-fade-in">
                    <div className="flex items-center justify-between p-4 border-b border-white/[0.07]">
                      <span className="text-sm font-bold text-white tracking-wider">{t('main.notifications.title')}</span>
                      <button onClick={() => setShowInvitesPanel(false)} className="group text-textMuted hover:text-white transition-colors duration-200 p-1.5 rounded-lg hover:bg-white/[0.06]"><X weight="bold" size={20} /></button>
                    </div>
                    <div className="flex-1 overflow-y-auto p-4 space-y-3">
                      {store.friendRequests.map(req => (
                        <div key={req.id} className="bg-surface/70 p-4 rounded-xl">
                          <div className="flex items-center gap-3 mb-3">
                            <div className="w-[47px] h-[47px] shrink-0 relative">
                              <AvatarImg src={req.avatarBase64} size={47} bgColor={req.avatarColor} />
                            </div>
                            <div className="flex-1 min-w-0">
                              <p className="text-white font-semibold text-sm truncate">{req.displayName}</p>
                              <p className="text-textMuted text-xs font-medium">{t('main.notifications.friendRequest')}</p>
                            </div>
                          </div>
                          <div className="flex gap-2">
                            <button onClick={() => signalRService.acceptFriendRequest(req.id)} className="flex-1 bg-success/20 text-success py-2 rounded-xl text-sm font-bold hover:bg-success/30 transition-colors">{t('main.notifications.accept')}</button>
                            <button onClick={() => signalRService.declineFriendRequest(req.id)} className="flex-1 bg-danger/20 text-danger py-2 rounded-xl text-sm font-bold hover:bg-danger/30 transition-colors">{t('main.notifications.decline')}</button>
                          </div>
                        </div>
                      ))}
                      {store.channelInvites.map(inv => (
                        <div key={inv.channelId} className="bg-surface/70 p-4 rounded-xl">
                          <div className="mb-3">
                            <p className="text-white font-semibold text-sm truncate">{inv.channelName}</p>
                            <p className="text-textMuted text-xs font-medium">{t('main.notifications.channelInvite', { name: inv.senderName })}</p>
                          </div>
                          <div className="flex gap-2">
                            <button onClick={() => { handleAcceptChannelInvite(inv.channelId); setShowInvitesPanel(false); }} className="flex-1 bg-success/20 text-success py-2 rounded-xl text-sm font-bold hover:bg-success/30 transition-colors">{t('main.notifications.join')}</button>
                            <button onClick={() => handleDeclineChannelInvite(inv.channelId)} className="flex-1 bg-danger/20 text-danger py-2 rounded-xl text-sm font-bold hover:bg-danger/30 transition-colors">{t('main.notifications.decline')}</button>
                          </div>
                        </div>
                      ))}
                      {store.friendRequests.length === 0 && store.channelInvites.length === 0 && (
                        <div className="flex flex-col items-center justify-center py-16 text-textMuted">
                          <Mail weight="bold" size={40} className="mb-4 opacity-20" />
                          <p className="font-medium text-sm">{t('main.notifications.none')}</p>
                        </div>
                      )}
                    </div>
                  </div>
                )}

                <div className="flex-1 overflow-y-auto p-4 pb-20">
                  {activeTab === 'channels' && (
                    <div className="animate-fade-in">
                      <div className="flex justify-between items-center mb-4 px-2">
                        <span className="text-xs font-bold text-textMuted tracking-wider">{t('main.voice.voiceChannels')}</span>
                        <button
                          onClick={() => store.setModal('createChannel', true)}
                          className="text-textMuted hover:text-white transition-all duration-200 hover:scale-110 active:scale-95 w-8 h-8 rounded-lg hover:bg-surface/70 flex items-center justify-center"
                          title={t('modals.createChannel.title', 'создать канал')}
                        >
                          <Plus weight="bold" size={18} />
                        </button>
                      </div>
                      {store.channels.map(ch => {
                        const channelUsers = store.channelUsersMap[ch.id] || [];
                        return (
                          <div key={ch.id} className="mb-2">
                            <div
                              onContextMenu={e => handleContextMenu(e, 'channel', ch)}
                              onClick={() => handleChannelClick(ch.id)}
                              role="button"
                              tabIndex={0}
                              onKeyDown={e => {
                                if (e.key === 'Enter' || e.key === ' ') {
                                  e.preventDefault();
                                  handleChannelClick(ch.id);
                                }
                              }}
                              className={`w-full px-2 py-3 rounded-xl flex items-center justify-between group transition-[transform,background-color,color] duration-200 cursor-pointer select-none [&:active:not(:has(button:active))]:scale-[0.99] ${store.currentChannelId === ch.id ? 'bg-[#333]/75' : 'hover:bg-surfaceHover/80'}`}
                            >
                              <div className="flex flex-1 items-center gap-3 overflow-hidden text-left min-w-0 pr-2">
                                <div className={`w-1.5 h-1.5 rounded-full shrink-0 ml-2 transition-all duration-300 ${store.currentChannelId === ch.id ? 'bg-primary/90' : 'bg-textMuted'}`} />
                                <span className="font-medium text-[15px] truncate text-white">{ch.name}</span>
                              </div>
                              <div className="flex items-center gap-1 opacity-0 group-hover:opacity-100 transition-opacity pr-2 shrink-0" onClick={e => e.stopPropagation()}>
                                {store.currentChannelId === ch.id && (
                                  <button
                                    type="button"
                                    disabled={inviteLoadingChannelId !== null}
                                    onClick={e => {
                                      e.stopPropagation();
                                      openInviteToChannel(ch);
                                    }}
                                    className="group/btn w-6 h-6 rounded text-textMuted hover:text-white disabled:cursor-wait flex items-center justify-center"
                                    title={t('common.invite', 'пригласить')}
                                  >
                                    <span className="w-full h-full rounded flex items-center justify-center group-hover/btn:bg-black/20 group-active/btn:scale-90 transition-[transform,background-color] duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] pointer-events-none">
                                      {inviteLoadingChannelId === ch.id
                                      ? <div className="w-3.5 h-3.5 border-2 border-white/30 border-t-white rounded-full animate-spin" />
                                      : <UserPlus weight="bold" size={16} />}
                                    </span>
                                  </button>
                                )}
                                <button
                                  type="button"
                                  onClick={e => {
                                    e.stopPropagation();
                                    openChannelMembers(ch);
                                  }}
                                  className="group/btn w-6 h-6 rounded text-textMuted hover:text-white flex items-center justify-center"
                                  title={t('common.channelMembers', 'участники канала')}
                                >
                                  <span className="w-full h-full rounded flex items-center justify-center group-hover/btn:bg-black/20 group-active/btn:scale-90 transition-[transform,background-color] duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] pointer-events-none">
                                    <Users weight="bold" size={16} />
                                  </span>
                                </button>
                              </div>
                            </div>
                            {channelUsers.length > 0 && (
                              <div className="flex items-center -space-x-2 px-8 mt-1.5 pointer-events-none">
                                {[...channelUsers].sort((a, b) => {
                                  const currentUserId = store.currentUser?.id;
                                  if (a.id === currentUserId) return -1;
                                  if (b.id === currentUserId) return 1;
                                  const nameA = a.displayName.toLowerCase();
                                  const nameB = b.displayName.toLowerCase();
                                  if (nameA < nameB) return -1;
                                  if (nameA > nameB) return 1;
                                  return a.id.localeCompare(b.id);
                                }).map((u, i) => (
                                  <div key={`${ch.id}-${u.id}`} className="w-[31px] h-[31px] rounded-full border-2 border-panelBg bg-panelBg relative shrink-0 overflow-hidden animate-avatar-in" style={{ zIndex: 100 - i }} title={u.displayName}>
                                    <AvatarImg src={u.avatarBase64} size={31} bgColor={u.avatarColor} animate={false} />
                                  </div>
                                ))}
                              </div>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  )}
                  {activeTab === 'friends' && (
                    <div className="animate-fade-in">
                      <div className="flex justify-between items-center mb-4 px-2">
                        <span className="text-xs font-bold text-textMuted tracking-wider">{t('main.tabs.friends')}</span>
                        <button
                          onClick={() => store.setModal('addFriend', true)}
                          className="text-textMuted hover:text-white transition-all duration-200 hover:scale-110 active:scale-95 w-8 h-8 rounded-lg hover:bg-surface/70 flex items-center justify-center"
                          title={t('modals.addFriend.title', 'добавить друга')}
                        >
                          <Plus weight="bold" size={18} />
                        </button>
                      </div>
                      {store.friends.map(f => (
                        <div key={f.id} onContextMenu={e => handleContextMenu(e, 'friend', f)}
                          onClick={() => { selectChatFriend(f.id); void chatPeer.open(f.id); }}
                          className={`px-3 py-2 rounded-xl mb-1 cursor-pointer flex items-center gap-3 transition-all duration-200 hover:scale-[1.02] active:scale-[0.98] ${selectedChatFriendId === f.id ? 'bg-surfaceHover/80' : 'hover:bg-surfaceHover/80'}`}>
                          <div className="relative w-[47px] h-[47px] shrink-0">
                            <div className="w-full h-full relative">
                              <AvatarImg src={f.avatarBase64} size={47} bgColor={f.avatarColor} />
                            </div>
                            <div className={`absolute -bottom-0.5 -right-0.5 w-4 h-4 rounded-full border-[3px] border-panelBg ${f.isOnline ? 'bg-success' : 'bg-gray-500'}`} />
                          </div>
                          <div className="flex flex-col flex-1 min-w-0">
                            <span className={`font-semibold text-[15px] truncate ${f.isOnline ? 'text-white' : 'text-textMuted'}`}>{f.displayName}</span>
                            {!f.isOnline && (
                              <span className="text-xs text-textMuted/70 truncate">{formatLastOnline(f.lastOnline, t, i18n.language)}</span>
                            )}
                          </div>
                          {unreadChats[f.id] && <span className="w-2 h-2 rounded-full bg-primary shrink-0" />}
                        </div>
                      ))}
                    </div>
                  )}
                </div>

                <div className="bg-white/[0.045] rounded-full mx-4 my-2 p-1 flex relative shrink-0">
                  <button onClick={() => { selectChatFriend(null); setActiveTab('channels'); }} className={`flex-1 py-2.5 rounded-full font-bold text-sm z-10 transition-all duration-200 hover:scale-[1.02] active:scale-[0.98] ${activeTab === 'channels' ? 'text-white' : 'text-textMuted hover:text-white'}`}><span ref={tabChannelsLabelRef} className="inline-block" style={{ willChange: 'transform' }}>{t('main.tabs.channels')}</span></button>
                  <button onClick={() => setActiveTab('friends')} className={`flex-1 py-2.5 rounded-full font-bold text-sm z-10 transition-all duration-200 hover:scale-[1.02] active:scale-[0.98] flex items-center justify-center gap-2 ${activeTab === 'friends' ? 'text-white' : 'text-textMuted hover:text-white'}`}>
                    <span ref={tabFriendsLabelRef} className="inline-block" style={{ willChange: 'transform' }}>{t('main.tabs.friends')}</span>
                    {hasUnreadChats && <span className="w-2 h-2 rounded-full bg-primary shrink-0" />}
                  </button>
                  <div
                    ref={tabIndicatorRef}
                    className="absolute top-1 bottom-1 left-1 w-[calc(50%-6px)] pointer-events-none"
                    style={{ willChange: 'transform' }}
                  >
                    <div
                      ref={tabFillRef}
                      className="relative w-full h-full bg-white/[0.09] rounded-full border border-primary/40"
                      style={{ willChange: 'transform' }}
                    >
                      <span
                        ref={tabRingRef}
                        className="absolute inset-0 rounded-full border border-primary pointer-events-none"
                        style={{ opacity: 0 }}
                      />
                    </div>
                  </div>
                </div>
              </div>

              <div className={`absolute bottom-[154px] right-9 transition-all duration-500 ${hasInvites && !showInvitesPanel ? 'translate-y-0 opacity-100 pointer-events-auto' : 'translate-y-[150%] opacity-0 pointer-events-none'}`}>
                <button onClick={() => setShowInvitesPanel(true)} className="w-14 h-14 bg-primary/90 backdrop-blur-md border border-white/10 rounded-full flex items-center justify-center hover:scale-105 transition-transform relative">
                  <Mail weight="bold" size={24} color="white" />
                  <div className="absolute top-0 right-0 w-4 h-4 bg-danger rounded-full border-2 border-panelBg animate-pulse" />
                </button>
              </div>

              <div className="glass-slab h-[75px] flex items-center px-4 shrink-0">
                <div onClick={() => { store.setSelectedProfileUser(store.currentUser, 'none'); setEditProfileDisplayName(store.currentUser!.displayName); setEditProfileAboutMe(store.currentUser!.aboutMe || ''); setEditProfileAvatarBase64(null); setIsEditingProfile(false); store.setModal('profile', true); }}
                  className="relative w-[51px] h-[51px] mr-3 cursor-pointer shrink-0 hover:opacity-80 transition-opacity">
                  <AvatarImg src={store.currentUser?.avatarBase64} size={51} bgColor={store.currentUser?.avatarColor} />
                  <div className={`absolute -bottom-0.5 -right-0.5 w-4 h-4 rounded-full border-[3px] border-[#09090B] ${serverConnected ? 'bg-success' : 'bg-gray-500'}`} />
                </div>
                <div className="flex-1 min-w-0 flex flex-col justify-center">
                  <div className="font-bold text-sm truncate text-white">{store.currentUser?.displayName}</div>
                  <div onClick={handleCopyUsername} className="text-xs font-semibold text-textMuted truncate cursor-pointer hover:text-white transition-colors mt-0.5" title={t('main.user.copyUsername')}>
                    {isCopied ? <span className="text-success">{t('main.user.copied')}</span> : store.currentUser?.username}
                  </div>
                </div>
                <div className="flex items-center gap-1 shrink-0">

                  <button
                    onClick={() => {
                      store.setModal('settings', true);
                      loadDevices();
                      window.windowControls.getAutoLaunch().then(setAutoLaunch).catch(() => { });
                      window.windowControls.getMinimizeToTray().then(setMinimizeToTray).catch(() => { });
                    }}
                    className="group text-textMuted hover:text-white p-2 hover:bg-surface/70 rounded-xl transition-colors"
                  >
                    <div className="transition-transform duration-500 group-hover:rotate-90 group-hover:scale-110 group-active:scale-95">
                      <Settings weight="bold" size={20} />
                    </div>
                  </button>
                </div>
              </div>
            </div>
          )}

          <div className="flex-1 flex flex-col relative">
            {chatVisible && store.currentUser && selectedChatFriend && (!store.currentCallUser || callHidden) && (
              <ChatPanel
                currentUser={store.currentUser}
                friend={selectedChatFriend}
                onCall={async () => {
                  setCallView('full');
                  const started = await signalRService.startCall(selectedChatFriend.id);
                  if (!started) setCallView('chat');
                }}
                onOpenProfile={() => {
                  store.setSelectedProfileUser(selectedChatFriend, 'friends');
                  store.setModal('profile', true);
                }}
              />
            )}
            {callHidden && store.currentCallUser && (
              <ActiveSessionPip
                callUser={store.currentCallUser}
                onOpen={() => setCallView('full')}
              />
            )}

            {store.currentCallUser && (
              <div className={`absolute top-0 left-0 right-0 bottom-[120px] p-3 flex items-center justify-center overflow-hidden ${callHidden ? 'invisible pointer-events-none' : ''}`}>
                {(() => {
                  const callUser = store.currentCallUser!;
                  const currentUser = store.currentUser;
                  const isRemoteStreaming = Boolean(callUser.isStreaming || store.remoteVideoStreams[callUser.id]);
                  const remoteStream = isRemoteStreaming ? (store.remoteVideoStreams[callUser.id] ?? null) : null;
                  const localStream = (currentUser?.isStreaming || !!webrtc.localVideoStream) ? webrtc.localVideoStream : null;

                  const hasStreams = Boolean(isRemoteStreaming || localStream);

                  if (!hasStreams) {
                    return (
                      <div ref={containerRef} className="w-full h-full p-6 flex items-center justify-center overflow-hidden">
                        <CallUserCard
                          currentCallUser={callUser}
                          callStatus={store.callStatus}
                          cardSize={cardSize}
                          webrtcConnections={store.webrtcConnections}
                          handleContextMenu={handleContextMenu}
                          t={t}
                          isIdle={isIdle}
                        />
                      </div>
                    );
                  }

                  const callUsersList = currentUser ? [callUser, currentUser] : [callUser];
                  const items: any[] = [
                    { type: 'user', id: `calluser-${callUser.id}`, user: callUser }
                  ];

                  if (isRemoteStreaming) {
                    items.push({ type: 'stream', id: `stream-${callUser.id}`, user: callUser, stream: remoteStream });
                  }
                  if (localStream && currentUser) {
                    items.push({ type: 'stream', id: `stream-${currentUser.id}`, user: currentUser, stream: localStream });
                  }

                  const activeStream = items.find(item => item.type === 'stream' && store.activeStreamId === item.user.id);

                  if (activeStream && store.isStreamFullscreen) {
                    const streamerUser = activeStream.user;
                    const isRcPermitted = streamerUser && streamerUser.streamQuality !== 'camera' && (
                      streamerUser.allowRemoteControl === true ||
                      (streamerUser.allowRemoteControl !== false && streamerUser.streamQuality === 'medium') ||
                      store.remoteStreamsAllowControl?.[streamerUser.id] === true
                    );
                    const normalMaxW = windowSize.width - 40;
                    const normalMaxH = windowSize.height - 140;
                    let normalW = normalMaxW;
                    let normalH = normalW / streamRatio;
                    if (normalH > normalMaxH) {
                      normalH = normalMaxH;
                      normalW = normalH * streamRatio;
                    }

                    const normalTop = 40 + (normalMaxH - normalH) / 2;
                    const normalLeft = (windowSize.width - normalW) / 2;

                    const expMarginX = 8;
                    const expMarginTop = 38;
                    const expMarginBottom = 8;
                    const expMaxW = windowSize.width - expMarginX * 2;
                    const expMaxH = windowSize.height - expMarginTop - expMarginBottom;
                    let expW = expMaxW;
                    let expH = expW / streamRatio;
                    if (expH > expMaxH) {
                      expH = expMaxH;
                      expW = expH * streamRatio;
                    }

                    const expTop = expMarginTop + (expMaxH - expH) / 2;
                    const expLeft = (windowSize.width - expW) / 2;

                    const overlaysActive = showOverlays;

                    const currentW = overlaysActive ? normalW : expW;
                    const currentH = overlaysActive ? normalH : expH;
                    const currentTop = overlaysActive ? normalTop : expTop;
                    const currentLeft = overlaysActive ? normalLeft : expLeft;

                    return (
                      <div className="fixed inset-0 bg-black z-[9999] cursor-default">
                        <div
                          style={{
                            position: 'absolute',
                            width: `${currentW}px`,
                            height: `${currentH}px`,
                            top: `${currentTop}px`,
                            left: `${currentLeft}px`,
                            transition: 'all 300ms cubic-bezier(0.4, 0, 0.2, 1)'
                          }}
                          className="rounded-xl overflow-hidden border border-[#303035]/70"
                        >
                          <StreamCard
                            user={activeStream.user}
                            stream={activeStream.stream}
                            cardSize={{ w: currentW, h: currentH }}
                            isFocused={true}
                            isFullscreen={true}
                            showOverlays={overlaysActive}
                            onClick={() => { }}
                            onContextMenu={e => handleContextMenu(e, 'stream', activeStream.user)}
                            onRatioChange={setStreamRatio}
                          />
                        </div>

                        <div className={`absolute left-6 top-1/2 -translate-y-1/2 flex flex-col gap-3 justify-center items-center transition-all duration-300 z-50 ${overlaysActive ? 'translate-x-0 opacity-100' : '-translate-x-20 opacity-0 pointer-events-none'}`}>
                          {callUsersList.map(user => (
                            <SpeakingAvatar key={user.id} user={user} handleContextMenu={handleContextMenu} />
                          ))}
                        </div>

                        <div className={`absolute bottom-6 left-1/2 -translate-x-1/2 bg-panelBg/80 backdrop-blur-2xl px-6 py-4 rounded-full flex gap-4 items-center border border-white/[0.07] border-t-white/[0.14] transition-all duration-300 z-50 ${overlaysActive ? 'translate-y-0 opacity-100' : 'translate-y-28 opacity-0 pointer-events-none'}`}>
                          <button
                            onClick={() => store.setStreamFullscreen(false)}
                            className="group/mode-button relative w-14 h-14 rounded-full flex items-center justify-center bg-surface/70 hover:bg-surfaceHover/80 text-white transition-colors"
                            aria-label={t('stream.exitFullscreenHint')}
                          >
                            <span
                              role="tooltip"
                              className="absolute bottom-full left-1/2 mb-3 -translate-x-1/2 pointer-events-none whitespace-nowrap opacity-0 group-hover/mode-button:opacity-100 delay-0 group-hover/mode-button:delay-[2000ms] transition-opacity duration-150 bg-[#09090B]/95 border border-[#303035]/70 rounded-md px-2.5 py-1.5 text-[10px] font-bold text-white"
                            >
                              {t('stream.exitFullscreenHint')}
                            </span>
                            <div className="flex items-center justify-center transition-transform duration-200 group-hover/mode-button:scale-110">
                              <CornersIn weight="bold" size={24} />
                            </div>
                          </button>
                          {store.activeStreamId && store.activeStreamId !== store.currentUser?.id && isRcPermitted && (
                            <button
                              onClick={handleToggleRemoteControl}
                              className={`group/rc-btn relative w-14 h-14 rounded-full flex items-center justify-center transition-all duration-200 ${store.isRemoteControlling ? (store.isHostActive ? "bg-white/20 text-white ring-2 ring-white/30" : "bg-primaryHover text-white ring-2 ring-primary active:scale-95") : "bg-surface/70 hover:bg-surfaceHover/80 text-white hover:scale-105 active:scale-95"}`}
                              aria-label={store.isRemoteControlling ? t("stream.remoteControlRelease") : t("stream.remoteControlCapture")}
                            >
                              <span
                                role="tooltip"
                                className="absolute bottom-full left-1/2 mb-3 -translate-x-1/2 pointer-events-none whitespace-nowrap opacity-0 group-hover/rc-btn:opacity-100 delay-0 group-hover/rc-btn:delay-[1000ms] transition-opacity duration-150 bg-[#09090B]/95 border border-[#303035]/70 rounded-md px-2.5 py-1.5 text-[10px] font-bold text-white lowercase"
                              >
                                {store.isRemoteControlling ? t("stream.remoteControlRelease") : t("stream.remoteControlCapture")}
                              </span>
                              <div className="flex items-center justify-center transition-transform duration-200 group-hover/rc-btn:scale-110">
                                <CursorClick weight="bold" size={24} />
                              </div>
                            </button>
                          )}
                          <button
                            onClick={toggleMute}
                            className={`group w-14 h-14 rounded-full flex items-center justify-center relative transition-colors ${(store.currentUser?.isMuted || store.currentUser?.isServerMuted || store.currentUser?.isServerDeafened)
                              ? 'bg-[#2B2D31] text-white'
                              : 'bg-surface/70 hover:bg-surfaceHover/80 text-white'
                              }`}
                          >
                            <div className="flex items-center justify-center transition-transform duration-200 group-active:scale-95 group-hover:scale-110">
                              <Mic weight="bold" size={24} />
                              <div className={`absolute w-[30px] h-[3px] bg-danger rounded-full transition-all duration-300 origin-center ${(store.currentUser?.isMuted || store.currentUser?.isServerMuted || store.currentUser?.isServerDeafened) ? 'scale-100 opacity-100 rotate-45' : 'scale-0 opacity-0 rotate-45'}`} />
                            </div>
                          </button>
                          <button
                            onClick={toggleDeafen}
                            className={`group w-14 h-14 rounded-full flex items-center justify-center relative transition-colors ${(store.currentUser?.isDeafened || store.currentUser?.isServerDeafened)
                              ? 'bg-[#2B2D31] text-white'
                              : 'bg-surface/70 hover:bg-surfaceHover/80 text-white'
                              }`}
                          >
                            <div className="flex items-center justify-center transition-transform duration-200 group-active:scale-95 group-hover:scale-110">
                              <Headphones weight="bold" size={24} />
                              <div className={`absolute w-[30px] h-[3px] bg-danger rounded-full transition-all duration-300 origin-center ${(store.currentUser?.isDeafened || store.currentUser?.isServerDeafened) ? 'scale-100 opacity-100 rotate-45' : 'scale-0 opacity-0 rotate-45'}`} />
                            </div>
                          </button>
                          {(store.currentUser?.isStreaming || !!webrtc.localVideoStream) && (
                            <button
                              onClick={handleStopStream}
                              className="group w-14 h-14 rounded-full flex items-center justify-center bg-primaryHover text-white hover:bg-primaryActive transition-colors"
                              title={t('stream.stopHint')}
                            >
                              <div className="flex items-center justify-center transition-transform duration-200 group-hover:scale-110">
                                <Desktop weight="bold" size={24} />
                              </div>
                            </button>
                          )}
                          <button onClick={handleEndCall} className="group bg-danger hover:bg-red-600 text-white font-bold py-3.5 px-8 rounded-full flex items-center gap-3 transition-colors text-[15px]">
                            <div className="transition-transform duration-300 group-hover:-rotate-12 group-hover:scale-110">
                              <PhoneOff weight="bold" size={20} />
                            </div>
                            {t('main.voice.endCall')}
                          </button>
                        </div>
                      </div>
                    );
                  }

                  if (activeStream) {
                    const sideItems = items.filter(item => item.id !== activeStream.id);
                    const hasSideItems = sideItems.length > 0;
                    const bottomReserve = hasSideItems ? 122 : 0;
                    const effW = containerSize.width > 0 ? containerSize.width : Math.max(300, windowSize.width - 344 - 24);
                    const effH = containerSize.height > 0 ? containerSize.height : Math.max(200, windowSize.height - 36 - 120 - 24);
                    const maxH = Math.max(100, effH - bottomReserve);
                    const maxW = effW;
                    let streamW = maxW;
                    let streamH = streamW / streamRatio;
                    if (streamH > maxH) {
                      streamH = maxH;
                      streamW = streamH * streamRatio;
                    }

                    return (
                      <div ref={containerRef} className="w-full h-full flex flex-col items-center justify-center gap-3">
                        <div
                          style={{ width: `${streamW}px`, height: `${streamH}px` }}
                          className="relative overflow-hidden flex items-center justify-center shrink-0"
                        >
                          <StreamCard
                            user={activeStream.user}
                            stream={activeStream.stream}
                            cardSize={{ w: streamW, h: streamH }}
                            isFocused={true}
                            onClick={() => store.setActiveStreamId(null)}
                            onContextMenu={e => handleContextMenu(e, 'stream', activeStream.user)}
                            onToggleFullscreen={() => store.setStreamFullscreen(true)}
                            onRatioChange={setStreamRatio}
                          />
                        </div>
                        {hasSideItems && (
                          <div className="w-full h-[105px] shrink-0 flex items-center justify-center gap-4 overflow-x-auto px-4 pr-1">
                            {sideItems.map(item => {
                              if (item.type === 'user') {
                                return (
                                  <CallUserCard
                                    key={`call-${item.id}`}
                                    currentCallUser={item.user}
                                    callStatus={store.callStatus}
                                    cardSize={{ w: 180, h: 101, avatarSize: 40 }}
                                    webrtcConnections={store.webrtcConnections}
                                    handleContextMenu={handleContextMenu}
                                    t={t}
                                    isIdle={isIdle}
                                  />
                                );
                              } else {
                                return (
                                  <StreamCard
                                    key={item.id}
                                    user={item.user}
                                    stream={item.stream}
                                    cardSize={{ w: 180, h: 101 }}
                                    isFocused={false}
                                    onClick={() => store.setActiveStreamId(item.user.id)}
                                    onContextMenu={e => handleContextMenu(e, 'stream', item.user)}
                                  />
                                );
                              }
                            })}
                          </div>
                        )}
                      </div>
                    );
                  }

                  return (
                    <div ref={containerRef} className="w-full h-full flex flex-wrap items-center justify-center gap-6" style={{ alignContent: 'center' }}>
                      {items.map(item => {
                        if (item.type === 'user') {
                          return (
                            <CallUserCard
                              key={`call-${item.id}`}
                              currentCallUser={item.user}
                              callStatus={store.callStatus}
                              cardSize={cardSize}
                              webrtcConnections={store.webrtcConnections}
                              handleContextMenu={handleContextMenu}
                              t={t}
                              isIdle={isIdle}
                            />
                          );
                        } else {
                          return (
                            <StreamCard
                              key={item.id}
                              user={item.user}
                              stream={item.stream}
                              cardSize={cardSize}
                              isFocused={false}
                              onClick={() => store.setActiveStreamId(item.user.id)}
                              onContextMenu={e => handleContextMenu(e, 'stream', item.user)}
                            />
                          );
                        }
                      })}
                    </div>
                  );
                })()}
              </div>
            )}

            {!store.currentCallUser && !store.currentChannelId && !chatVisible && (
              <div className="flex-1 flex flex-col items-center justify-center px-16">
                <div className="max-w-lg text-center">
                  {joke ? (
                    <>
                      <p className="text-xs text-white/20 mb-3 font-semibold tracking-wider">{t('joke.title', 'шутейка:')}</p>
                      <p className="text-lg text-white/50 font-medium leading-relaxed whitespace-pre-line">
                        {joke === '__NO_JOKE__' ? t('joke.fallback', 'сегодня сервер шутит молча.') : joke}
                      </p>
                    </>
                  ) : (
                    <div className="w-6 h-6 border-2 border-white/10 border-t-white/30 rounded-full animate-spin mx-auto" />
                  )}
                </div>
              </div>
            )}

            {!store.currentCallUser && store.currentChannelId && activeTab === 'channels' && (
              <div className="absolute top-0 left-0 right-0 bottom-[120px] p-3 flex items-center justify-center overflow-hidden">
                {(() => {
                  const sorted = [...store.voiceUsers].sort((a, b) => {
                    const currentUserId = store.currentUser?.id;
                    if (a.id === currentUserId) return -1;
                    if (b.id === currentUserId) return 1;
                    const nameA = a.displayName.toLowerCase();
                    const nameB = b.displayName.toLowerCase();
                    if (nameA < nameB) return -1;
                    if (nameA > nameB) return 1;
                    return a.id.localeCompare(b.id);
                  });
                  const items: any[] = [];
                  sorted.forEach(user => {
                    items.push({ type: 'user', id: `user-${user.id}`, user });
                    const isStreaming = user.isStreaming || (user.id === store.currentUser?.id && !!webrtc.localVideoStream) || Boolean(store.remoteVideoStreams[user.id]);
                    if (isStreaming) {
                      const stream = user.id === store.currentUser?.id ? webrtc.localVideoStream : (store.remoteVideoStreams[user.id] ?? null);
                      items.push({ type: 'stream', id: `stream-${user.id}`, user, stream });
                    }
                  });

                  const activeStream = items.find(item => item.type === 'stream' && store.activeStreamId === item.user.id);

                  if (activeStream && store.isStreamFullscreen) {
                    const streamerUser = activeStream.user;
                    const isRcPermitted = streamerUser && streamerUser.streamQuality !== 'camera' && (
                      streamerUser.allowRemoteControl === true ||
                      (streamerUser.allowRemoteControl !== false && streamerUser.streamQuality === 'medium') ||
                      store.remoteStreamsAllowControl?.[streamerUser.id] === true
                    );
                    const normalMaxW = windowSize.width - 40;
                    const normalMaxH = windowSize.height - 140;
                    let normalW = normalMaxW;
                    let normalH = normalW / streamRatio;
                    if (normalH > normalMaxH) {
                      normalH = normalMaxH;
                      normalW = normalH * streamRatio;
                    }

                    const normalTop = 40 + (normalMaxH - normalH) / 2;
                    const normalLeft = (windowSize.width - normalW) / 2;

                    const expMarginX = 8;
                    const expMarginTop = 38;
                    const expMarginBottom = 8;
                    const expMaxW = windowSize.width - expMarginX * 2;
                    const expMaxH = windowSize.height - expMarginTop - expMarginBottom;
                    let expW = expMaxW;
                    let expH = expW / streamRatio;
                    if (expH > expMaxH) {
                      expH = expMaxH;
                      expW = expH * streamRatio;
                    }

                    const expTop = expMarginTop + (expMaxH - expH) / 2;
                    const expLeft = (windowSize.width - expW) / 2;

                    const overlaysActive = showOverlays;

                    const currentW = overlaysActive ? normalW : expW;
                    const currentH = overlaysActive ? normalH : expH;
                    const currentTop = overlaysActive ? normalTop : expTop;
                    const currentLeft = overlaysActive ? normalLeft : expLeft;

                    return (
                      <div className="fixed inset-0 bg-black z-[9999] cursor-default">
                        <div
                          style={{
                            position: 'absolute',
                            width: `${currentW}px`,
                            height: `${currentH}px`,
                            top: `${currentTop}px`,
                            left: `${currentLeft}px`,
                            transition: 'all 300ms cubic-bezier(0.4, 0, 0.2, 1)'
                          }}
                          className="rounded-xl overflow-hidden border border-[#303035]/70"
                        >
                          <StreamCard
                            user={activeStream.user}
                            stream={activeStream.stream}
                            cardSize={{ w: currentW, h: currentH }}
                            isFocused={true}
                            isFullscreen={true}
                            showOverlays={overlaysActive}
                            onClick={() => { }}
                            onContextMenu={e => handleContextMenu(e, 'stream', activeStream.user)}
                            onRatioChange={setStreamRatio}
                          />
                        </div>

                        <div className={`absolute left-6 top-1/2 -translate-y-1/2 flex flex-col gap-3 justify-center items-center transition-all duration-300 z-50 ${overlaysActive ? 'translate-x-0 opacity-100' : '-translate-x-20 opacity-0 pointer-events-none'}`}>
                          {sorted.map(user => (
                            <SpeakingAvatar key={user.id} user={user} handleContextMenu={handleContextMenu} />
                          ))}
                        </div>

                        <div className={`absolute bottom-6 left-1/2 -translate-x-1/2 bg-panelBg/80 backdrop-blur-2xl px-6 py-4 rounded-full flex gap-4 items-center border border-white/[0.07] border-t-white/[0.14] transition-all duration-300 z-50 ${overlaysActive ? 'translate-y-0 opacity-100' : 'translate-y-28 opacity-0 pointer-events-none'}`}>
                          <button
                            onClick={() => store.setStreamFullscreen(false)}
                            className="group/mode-button relative w-14 h-14 rounded-full flex items-center justify-center bg-surface/70 hover:bg-surfaceHover/80 text-white transition-colors"
                            aria-label={t('stream.exitFullscreenHint')}
                          >
                            <span
                              role="tooltip"
                              className="absolute bottom-full left-1/2 mb-3 -translate-x-1/2 pointer-events-none whitespace-nowrap opacity-0 group-hover/mode-button:opacity-100 delay-0 group-hover/mode-button:delay-[2000ms] transition-opacity duration-150 bg-[#09090B]/95 border border-[#303035]/70 rounded-md px-2.5 py-1.5 text-[10px] font-bold text-white"
                            >
                              {t('stream.exitFullscreenHint')}
                            </span>
                            <div className="flex items-center justify-center transition-transform duration-200 group-hover/mode-button:scale-110">
                              <CornersIn weight="bold" size={24} />
                            </div>
                          </button>
                          {store.activeStreamId && store.activeStreamId !== store.currentUser?.id && isRcPermitted && (
                            <button
                              onClick={handleToggleRemoteControl}
                              className={`group/rc-btn relative w-14 h-14 rounded-full flex items-center justify-center transition-all duration-200 ${store.isRemoteControlling ? (store.isHostActive ? "bg-white/20 text-white ring-2 ring-white/30" : "bg-primaryHover text-white ring-2 ring-primary active:scale-95") : "bg-surface/70 hover:bg-surfaceHover/80 text-white hover:scale-105 active:scale-95"}`}
                              aria-label={store.isRemoteControlling ? t("stream.remoteControlRelease") : t("stream.remoteControlCapture")}
                            >
                              <span
                                role="tooltip"
                                className="absolute bottom-full left-1/2 mb-3 -translate-x-1/2 pointer-events-none whitespace-nowrap opacity-0 group-hover/rc-btn:opacity-100 delay-0 group-hover/rc-btn:delay-[1000ms] transition-opacity duration-150 bg-[#09090B]/95 border border-[#303035]/70 rounded-md px-2.5 py-1.5 text-[10px] font-bold text-white lowercase"
                              >
                                {store.isRemoteControlling ? t("stream.remoteControlRelease") : t("stream.remoteControlCapture")}
                              </span>
                              <div className="flex items-center justify-center transition-transform duration-200 group-hover/rc-btn:scale-110">
                                <CursorClick weight="bold" size={24} />
                              </div>
                            </button>
                          )}
                          <button
                            onClick={toggleMute}
                            className={`group w-14 h-14 rounded-full flex items-center justify-center relative transition-colors ${(store.currentUser?.isMuted || store.currentUser?.isServerMuted || store.currentUser?.isServerDeafened)
                              ? 'bg-[#2B2D31] text-white'
                              : 'bg-surface/70 hover:bg-surfaceHover/80 text-white'
                              }`}
                          >
                            <div className="flex items-center justify-center transition-transform duration-200 group-active:scale-95 group-hover:scale-110">
                              <Mic weight="bold" size={24} />
                              <div className={`absolute w-[30px] h-[3px] bg-danger rounded-full transition-all duration-300 origin-center ${(store.currentUser?.isMuted || store.currentUser?.isServerMuted || store.currentUser?.isServerDeafened) ? 'scale-100 opacity-100 rotate-45' : 'scale-0 opacity-0 rotate-45'}`} />
                            </div>
                          </button>
                          <button
                            onClick={toggleDeafen}
                            className={`group w-14 h-14 rounded-full flex items-center justify-center relative transition-colors ${(store.currentUser?.isDeafened || store.currentUser?.isServerDeafened)
                              ? 'bg-[#2B2D31] text-white'
                              : 'bg-surface/70 hover:bg-surfaceHover/80 text-white'
                              }`}
                          >
                            <div className="flex items-center justify-center transition-transform duration-200 group-active:scale-95 group-hover:scale-110">
                              <Headphones weight="bold" size={24} />
                              <div className={`absolute w-[30px] h-[3px] bg-danger rounded-full transition-all duration-300 origin-center ${(store.currentUser?.isDeafened || store.currentUser?.isServerDeafened) ? 'scale-100 opacity-100 rotate-45' : 'scale-0 opacity-0 rotate-45'}`} />
                            </div>
                          </button>
                          {(store.currentUser?.isStreaming || !!webrtc.localVideoStream) && (
                            <button
                              onClick={handleStopStream}
                              className="group w-14 h-14 rounded-full flex items-center justify-center bg-primaryHover text-white hover:bg-primaryActive transition-colors"
                              title={t('stream.stopHint')}
                            >
                              <div className="flex items-center justify-center transition-transform duration-200 group-hover:scale-110">
                                <Desktop weight="bold" size={24} />
                              </div>
                            </button>
                          )}
                          <button onClick={store.currentCallUser ? handleEndCall : () => signalRService.leaveChannel()} className="group bg-danger hover:bg-red-600 text-white font-bold py-3.5 px-8 rounded-full flex items-center gap-3 transition-colors text-[15px]">
                            <div className="transition-transform duration-300 group-hover:-rotate-12 group-hover:scale-110">
                              <PhoneOff weight="bold" size={20} />
                            </div>
                            {t('main.voice.endCall')}
                          </button>
                        </div>
                      </div>
                    );
                  }

                  if (activeStream) {
                    const sideItems = items.filter(item => item.id !== activeStream.id);
                    const hasSideItems = sideItems.length > 0;
                    const bottomReserve = hasSideItems ? 122 : 0;
                    const effW = containerSize.width > 0 ? containerSize.width : Math.max(300, windowSize.width - 344 - 24);
                    const effH = containerSize.height > 0 ? containerSize.height : Math.max(200, windowSize.height - 36 - 120 - 24);
                    const maxH = Math.max(100, effH - bottomReserve);
                    const maxW = effW;
                    let streamW = maxW;
                    let streamH = streamW / streamRatio;
                    if (streamH > maxH) {
                      streamH = maxH;
                      streamW = streamH * streamRatio;
                    }

                    return (
                      <div ref={containerRef} className="w-full h-full flex flex-col items-center justify-center gap-3">
                        <div
                          style={{ width: `${streamW}px`, height: `${streamH}px` }}
                          className="relative overflow-hidden flex items-center justify-center shrink-0"
                        >
                          <StreamCard
                            user={activeStream.user}
                            stream={activeStream.stream}
                            cardSize={{ w: streamW, h: streamH }}
                            isFocused={true}
                            onClick={() => store.setActiveStreamId(null)}
                            onContextMenu={e => handleContextMenu(e, 'stream', activeStream.user)}
                            onToggleFullscreen={() => store.setStreamFullscreen(true)}
                            onRatioChange={setStreamRatio}
                          />
                        </div>
                        {hasSideItems && (
                          <div className="w-full h-[105px] shrink-0 flex items-center justify-center gap-4 overflow-x-auto px-4 pr-1">
                            {sideItems.map(item => {
                              if (item.type === 'user') {
                                return (
                                  <VoiceUserCard
                                    key={`${store.currentChannelId}-${item.id}`}
                                    user={item.user}
                                    cardSize={{ w: 180, h: 101, avatarSize: 40 }}
                                    isIdle={isIdle}
                                    t={t}
                                    handleContextMenu={handleContextMenu}
                                    webrtcConnections={store.webrtcConnections}
                                    currentUserId={store.currentUser?.id}
                                  />
                                );
                              } else {
                                return (
                                  <StreamCard
                                    key={item.id}
                                    user={item.user}
                                    stream={item.stream}
                                    cardSize={{ w: 180, h: 101 }}
                                    isFocused={false}
                                    onClick={() => store.setActiveStreamId(item.user.id)}
                                    onContextMenu={e => handleContextMenu(e, 'stream', item.user)}
                                  />
                                );
                              }
                            })}
                          </div>
                        )}
                      </div>
                    );
                  }

                  return (
                    <div ref={containerRef} className="w-full h-full flex flex-wrap items-center justify-center gap-6" style={{ alignContent: 'center' }}>
                      {items.map(item => {
                        if (item.type === 'user') {
                          return (
                            <VoiceUserCard
                              key={`${store.currentChannelId}-${item.id}`}
                              user={item.user}
                              cardSize={cardSize}
                              isIdle={isIdle}
                              t={t}
                              handleContextMenu={handleContextMenu}
                              webrtcConnections={store.webrtcConnections}
                              currentUserId={store.currentUser?.id}
                            />
                          );
                        } else {
                          return (
                            <StreamCard
                              key={item.id}
                              user={item.user}
                              stream={item.stream}
                              cardSize={cardSize}
                              isFocused={false}
                              onClick={() => store.setActiveStreamId(item.user.id)}
                              onContextMenu={e => handleContextMenu(e, 'stream', item.user)}
                            />
                          );
                        }
                      })}
                    </div>
                  );
                })()}
              </div>
            )}

            {store.currentCallUser && !store.isStreamFullscreen && !callHidden && (
              <div className={[
                "absolute bottom-10 left-1/2 -translate-x-1/2 bg-panelBg/70 backdrop-blur-xl px-6 py-4 rounded-full flex gap-4 items-center border border-white/[0.07] border-t-white/[0.14] z-50",
                controlsShake ? "animate-shake" : ""
              ].join(" ")}>
                <button onClick={openCallChat} className="group w-14 h-14 rounded-full flex items-center justify-center bg-surface/70 hover:bg-surfaceHover/80 text-white transition-colors active:scale-95" title={t('chat.open')}><ChatCircle weight="bold" size={24} /></button>
                {Boolean(store.activeStreamId) && (
                  <button
                    onClick={() => store.setActiveStreamId(null)}
                    className="group group/mode-button relative w-14 h-14 rounded-full flex items-center justify-center bg-surface/70 hover:bg-surfaceHover/80 text-white transition-colors active:scale-95"
                    aria-label={t('stream.minimizeHint')}
                  >
                    <span
                      role="tooltip"
                      className="absolute bottom-full left-1/2 mb-3 -translate-x-1/2 pointer-events-none whitespace-nowrap opacity-0 group-hover/mode-button:opacity-100 delay-0 group-hover/mode-button:delay-[2000ms] transition-opacity duration-150 bg-[#09090B]/95 border border-[#303035]/70 rounded-md px-2.5 py-1.5 text-[10px] font-bold text-white lowercase"
                    >
                      {t('stream.minimizeHint')}
                    </span>
                    <div className="flex items-center justify-center transition-transform duration-200 group-active:scale-95 group-hover/mode-button:scale-110">
                      <CornersIn weight="bold" size={24} />
                    </div>
                  </button>
                )}
                <button
                  onClick={toggleMute}
                  className={`group w-14 h-14 rounded-full flex items-center justify-center relative transition-colors ${(store.currentUser?.isMuted || store.currentUser?.isServerMuted || store.currentUser?.isServerDeafened)
                    ? 'bg-[#2B2D31] text-white'
                    : 'bg-surface/70 hover:bg-surfaceHover/80 text-white'
                    }`}
                >
                  <div className="flex items-center justify-center transition-transform duration-200 group-active:scale-95 group-hover:scale-110">
                    <Mic weight="bold" size={24} />
                    <div className={`absolute w-[30px] h-[3px] bg-danger rounded-full transition-all duration-300 origin-center ${(store.currentUser?.isMuted || store.currentUser?.isServerMuted || store.currentUser?.isServerDeafened) ? 'scale-100 opacity-100 rotate-45' : 'scale-0 opacity-0 rotate-45'}`} />
                  </div>
                </button>
                <button
                  onClick={toggleDeafen}
                  className={`group w-14 h-14 rounded-full flex items-center justify-center relative transition-colors ${(store.currentUser?.isDeafened || store.currentUser?.isServerDeafened)
                    ? 'bg-[#2B2D31] text-white'
                    : 'bg-surface/70 hover:bg-surfaceHover/80 text-white'
                    }`}
                >
                  <div className="flex items-center justify-center transition-transform duration-200 group-active:scale-95 group-hover:scale-110">
                    <Headphones weight="bold" size={24} />
                    <div className={`absolute w-[30px] h-[3px] bg-danger rounded-full transition-all duration-300 origin-center ${(store.currentUser?.isDeafened || store.currentUser?.isServerDeafened) ? 'scale-100 opacity-100 rotate-45' : 'scale-0 opacity-0 rotate-45'}`} />
                  </div>
                </button>
                <button
                  onClick={store.currentUser?.isStreaming || !!webrtc.localVideoStream ? handleStopStream : () => setShowStreamPicker(true)}
                  className={`group w-14 h-14 rounded-full flex items-center justify-center relative transition-colors ${store.currentUser?.isStreaming || !!webrtc.localVideoStream
                    ? 'bg-primaryHover text-white hover:bg-primaryActive'
                    : 'bg-surface/70 hover:bg-surfaceHover/80 text-white'
                    }`}
                  title={store.currentUser?.isStreaming || !!webrtc.localVideoStream ? t('stream.stopHint') : t('stream.startHint')}
                >
                  <div className="flex items-center justify-center transition-transform duration-200 group-active:scale-95 group-hover:scale-110">
                    <Desktop weight="bold" size={24} />
                  </div>
                </button>
                <button onClick={handleEndCall} className="group bg-danger hover:bg-red-600 text-white font-bold py-3.5 px-8 rounded-full flex items-center gap-3 transition-colors text-[15px]">
                  <div className="transition-transform duration-300 group-hover:-rotate-12 group-hover:scale-110">
                    <PhoneOff weight="bold" size={20} />
                  </div>
                  {t('main.voice.endCall')}
                </button>
              </div>
            )}

            {store.currentChannelId && activeTab === 'channels' && !store.currentCallUser && !store.isStreamFullscreen && (
              <div className={[
                "absolute bottom-10 left-1/2 -translate-x-1/2 bg-panelBg/70 backdrop-blur-xl px-6 py-4 rounded-full flex gap-4 items-center border border-white/[0.07] border-t-white/[0.14] z-50",
                controlsShake ? "animate-shake" : ""
              ].join(" ")}>
                {Boolean(store.activeStreamId) && (
                  <button
                    onClick={() => store.setActiveStreamId(null)}
                    className="group group/mode-button relative w-14 h-14 rounded-full flex items-center justify-center bg-surface/70 hover:bg-surfaceHover/80 text-white transition-colors active:scale-95"
                    aria-label={t('stream.minimizeHint')}
                  >
                    <span
                      role="tooltip"
                      className="absolute bottom-full left-1/2 mb-3 -translate-x-1/2 pointer-events-none whitespace-nowrap opacity-0 group-hover/mode-button:opacity-100 delay-0 group-hover/mode-button:delay-[2000ms] transition-opacity duration-150 bg-[#09090B]/95 border border-[#303035]/70 rounded-md px-2.5 py-1.5 text-[10px] font-bold text-white lowercase"
                    >
                      {t('stream.minimizeHint')}
                    </span>
                    <div className="flex items-center justify-center transition-transform duration-200 group-active:scale-95 group-hover/mode-button:scale-110">
                      <CornersIn weight="bold" size={24} />
                    </div>
                  </button>
                )}
                <button
                  onClick={toggleMute}
                  className={`group w-14 h-14 rounded-full flex items-center justify-center relative transition-colors ${(store.currentUser?.isMuted || store.currentUser?.isServerMuted || store.currentUser?.isServerDeafened)
                    ? 'bg-[#2B2D31] text-white'
                    : 'bg-surface/70 hover:bg-surfaceHover/80 text-white'
                    }`}
                >
                  <div className="flex items-center justify-center transition-transform duration-200 group-active:scale-95 group-hover:scale-110">
                    <Mic weight="bold" size={24} />
                    <div className={`absolute w-[30px] h-[3px] bg-danger rounded-full transition-all duration-300 origin-center ${(store.currentUser?.isMuted || store.currentUser?.isServerMuted || store.currentUser?.isServerDeafened) ? 'scale-100 opacity-100 rotate-45' : 'scale-0 opacity-0 rotate-45'}`} />
                  </div>
                </button>
                <button
                  onClick={toggleDeafen}
                  className={`group w-14 h-14 rounded-full flex items-center justify-center relative transition-colors ${(store.currentUser?.isDeafened || store.currentUser?.isServerDeafened)
                    ? 'bg-[#2B2D31] text-white'
                    : 'bg-surface/70 hover:bg-surfaceHover/80 text-white'
                    }`}
                >
                  <div className="flex items-center justify-center transition-transform duration-200 group-active:scale-95 group-hover:scale-110">
                    <Headphones weight="bold" size={24} />
                    <div className={`absolute w-[30px] h-[3px] bg-danger rounded-full transition-all duration-300 origin-center ${(store.currentUser?.isDeafened || store.currentUser?.isServerDeafened) ? 'scale-100 opacity-100 rotate-45' : 'scale-0 opacity-0 rotate-45'}`} />
                  </div>
                </button>
                <button
                  onClick={store.currentUser?.isStreaming || !!webrtc.localVideoStream ? handleStopStream : () => setShowStreamPicker(true)}
                  className={`group w-14 h-14 rounded-full flex items-center justify-center relative transition-colors ${store.currentUser?.isStreaming || !!webrtc.localVideoStream
                    ? 'bg-primaryHover text-white hover:bg-primaryActive'
                    : 'bg-surface/70 hover:bg-surfaceHover/80 text-white'
                    }`}
                  title={store.currentUser?.isStreaming || !!webrtc.localVideoStream ? t('stream.stopHint') : t('stream.startHint')}
                >
                  <div className="flex items-center justify-center transition-transform duration-200 group-active:scale-95 group-hover:scale-110">
                    <Desktop weight="bold" size={24} />
                  </div>
                </button>
                <button onClick={() => signalRService.leaveChannel()} className="group bg-danger hover:bg-red-600 text-white font-bold py-3.5 px-8 rounded-full flex items-center gap-3 transition-colors text-[15px]">
                  <div className="transition-transform duration-300 group-hover:-rotate-12 group-hover:scale-110">
                    <Phone weight="bold" size={20} />
                  </div>
                  {t('main.voice.endCall')}
                </button>
              </div>
            )}

            <PingIndicator />
          </div>

        </div>
      </div>

      {renderModal('createChannel',
        <div className="glass-modal p-8 w-[400px]">
          <h2 className="text-xl font-bold mb-6 text-white">{t('modals.createChannel.title')}</h2>
          <label className="text-xs font-bold text-textMuted mb-2 block tracking-wider">{t('modals.createChannel.label')}</label>
          <input type="text" value={newChannelName} onChange={e => setNewChannelName(e.target.value)} maxLength={25} onKeyDown={e => e.key === 'Enter' && handleCreateChannel()} placeholder={t('modals.createChannel.placeholder')} className="w-full glass-field text-white rounded-xl p-3 mb-6 outline-none focus:ring-2 focus:ring-primary" />
          {error && <p className="text-danger text-sm mb-4 font-medium">{error}</p>}
          <div className="flex gap-4">
            <button onClick={closeAndResetModals} className="flex-1 bg-surface/70 text-white py-3 rounded-xl font-bold hover:bg-surfaceHover/80 transition-colors">{t('common.cancel')}</button>
            <button onClick={handleCreateChannel} className="flex-1 bg-primary/90 text-white py-3 rounded-xl font-bold hover:opacity-90 transition-opacity">{t('modals.createChannel.submit')}</button>
          </div>
        </div>
      )}

      {renderModal('channelEdit',
        <div className="glass-modal p-8 w-[400px]">
          <h2 className="text-xl font-bold mb-6 text-white">{t('modals.renameChannel.title')}</h2>
          <label className="text-xs font-bold text-textMuted mb-2 block tracking-wider">{t('modals.renameChannel.label')}</label>
          <input type="text" value={editChannelName} onChange={e => setEditChannelName(e.target.value)} maxLength={25} onKeyDown={e => e.key === 'Enter' && saveChannelEdit()} className="w-full glass-field text-white rounded-xl p-3 mb-6 outline-none focus:ring-2 focus:ring-primary" />
          {error && <p className="text-danger text-sm mb-4 font-medium">{error}</p>}
          <div className="flex gap-4">
            <button onClick={closeAndResetModals} className="flex-1 bg-surface/70 text-white py-3 rounded-xl font-bold hover:bg-surfaceHover/80 transition-colors">{t('common.cancel')}</button>
            <button onClick={saveChannelEdit} className="flex-1 bg-primary/90 text-white py-3 rounded-xl font-bold hover:opacity-90 transition-opacity">{t('modals.renameChannel.submit')}</button>
          </div>
        </div>
      )}

      {renderModal('addFriend',
        <div className="glass-modal p-8 w-[400px]">
          <h2 className="text-xl font-bold mb-2 text-white">{t('modals.addFriend.title')}</h2>
          <p className="text-textMuted text-sm mb-6 font-medium">{t('modals.addFriend.desc')}</p>
          <input
            type="text"
            value={friendName}
            onChange={e => { setFriendName(e.target.value); if (friendRequestStatus === 'notfound' || friendRequestStatus === 'alreadyfriend') setFriendRequestStatus('idle'); }}
            maxLength={25}
            onKeyDown={e => e.key === 'Enter' && handleAddFriend()}
            placeholder={t('modals.addFriend.placeholder')}
            className={`w-full glass-field text-white rounded-xl p-3 outline-none focus:ring-2 ${friendRequestStatus === 'notfound' ? 'glass-field-danger focus:ring-danger' :
              friendRequestStatus === 'alreadyfriend' ? 'glass-field-warning focus:ring-yellow-400' :
                'focus:ring-primary'
              }`}
          />
          {friendRequestStatus === 'notfound' && (
            <p className="text-danger text-sm mt-2 mb-0 font-medium">{t('modals.addFriend.errorNotFound')}</p>
          )}
          {friendRequestStatus === 'alreadyfriend' && (
            <p className="text-yellow-400 text-sm mt-2 mb-0 font-medium">{t('modals.addFriend.errorAlreadyFriend')}</p>
          )}
          <div className="flex gap-4 mt-4">
            <button
              onClick={() => { closeAndResetModals(); setFriendRequestStatus('idle'); }}
              className="flex-1 bg-surface/70 text-white py-3 rounded-xl font-bold hover:bg-surfaceHover/80 transition-colors"
            >{t('common.cancel')}</button>
            <button
              onClick={handleAddFriend}
              disabled={friendRequestStatus === 'loading' || friendRequestStatus === 'sent'}
              className={`flex-1 py-3 rounded-xl font-bold transition-all ${friendRequestStatus === 'sent'
                ? 'bg-green-600 text-white cursor-default scale-105'
                : friendRequestStatus === 'loading'
                  ? 'bg-primary/60 text-white cursor-wait'
                  : 'bg-primary/90 text-white hover:opacity-90'
                }`}
            >
              {friendRequestStatus === 'sent' ? `✓ ${t('modals.addFriend.sent')}` : friendRequestStatus === 'loading' ? '...' : t('modals.addFriend.submit')}
            </button>
          </div>
        </div>
      )}

      {renderModal('settings',
        <>
          <div className="relative transition-[margin] duration-[420ms] ease-[cubic-bezier(0.16,1,0.3,1)]" style={{ marginBottom: micTestPanelReserve }}>
          <MicTestPanel isEnabled={noiseSuppression} isActive={settingsTab === 'audio'} onHeightChange={setMicTestPanelHeight} />
          <div
            className="relative z-10 glass-modal w-[500px] flex flex-col overflow-hidden transition-[max-height] duration-[420ms] ease-[cubic-bezier(0.16,1,0.3,1)]"
            style={{ maxHeight: `min(90vh, calc(100vh - 4.5rem - ${micTestPanelReserve}px))` }}
          >
          <div className="flex items-center justify-between p-6 pb-0">
            <h2 className="text-xl font-bold text-white">{t('settings.title', 'настройки')}</h2>
            <button onClick={closeAndResetModals} className="group text-textMuted hover:text-white transition-colors duration-200 p-1.5 rounded-lg hover:bg-surface/70"><X weight="bold" size={24} /></button>
          </div>
          <div className="flex gap-2 px-6 pt-4 pb-4 border-b border-[#303035]/30">
            <button onClick={() => setSettingsTab('general')} className={`px-4 py-2 rounded-xl font-bold text-sm transition-colors ${settingsTab === 'general' ? 'bg-primary/90 text-white' : 'bg-surface/70 text-textMuted hover:text-white'}`}>{t('settings.tabs.general')}</button>
            <button onClick={() => setSettingsTab('audio')} className={`px-4 py-2 rounded-xl font-bold text-sm transition-colors ${settingsTab === 'audio' ? 'bg-primary/90 text-white' : 'bg-surface/70 text-textMuted hover:text-white'}`}>{t('settings.tabs.audio')}</button>
            <button onClick={() => setSettingsTab('privacy')} className={`px-4 py-2 rounded-xl font-bold text-sm transition-colors ${settingsTab === 'privacy' ? 'bg-primary/90 text-white' : 'bg-surface/70 text-textMuted hover:text-white'}`}>{t('settings.tabs.privacy')}</button>
            <button onClick={() => setSettingsTab('account')} className={`px-4 py-2 rounded-xl font-bold text-sm transition-colors ${settingsTab === 'account' ? 'bg-primary/90 text-white' : 'bg-surface/70 text-textMuted hover:text-white'}`}>{t('settings.tabs.account')}</button>
          </div>
          <div className="p-6 overflow-y-auto flex-1" style={{ scrollbarGutter: 'stable' }}>
            {settingsTab === 'general' && (
              <div className="space-y-6">
                <div>
                  <label className="text-xs font-bold text-textMuted mb-3 block tracking-wider">{t('settings.general.system')}</label>

                  <div className="flex items-center justify-between glass-row p-4 rounded-xl mb-3">
                    <div className="mr-4">
                      <span className="font-semibold text-white text-[15px]">{t('settings.general.language')}</span>
                      <p className="text-xs text-textMuted mt-1">{t('settings.general.languageDesc')}</p>
                    </div>
                    <GlassSelect
                      value={language}
                      onChange={(newLang) => {
                        setLanguage(newLang);
                        i18n.changeLanguage(newLang);
                      }}
                      options={[
                        { value: 'ru', label: 'русский' },
                        { value: 'en', label: 'english' }
                      ]}
                      compact
                    />
                  </div>

                  <div className="flex items-center justify-between glass-row p-4 rounded-xl">
                    <div className="mr-4">
                      <span className="font-semibold text-white text-[15px]">{t('settings.general.autoLaunch')}</span>
                      <p className="text-xs text-textMuted mt-1">{t('settings.general.autoLaunchDesc')}</p>
                    </div>
                    <span className={desktopSettingsLoaded ? 'inline-flex shrink-0' : 'inline-flex shrink-0 opacity-0 pointer-events-none'}>
                      <Md3Switch key={desktopSettingsLoaded ? 'ready' : 'loading'} checked={autoLaunch} onChange={handleAutoLaunchToggle} />
                    </span>
                  </div>

                  <div className="flex items-center justify-between glass-row p-4 rounded-xl mt-3">
                    <div className="mr-4">
                      <span className="font-semibold text-white text-[15px]">{t('settings.general.minimizeToTray')}</span>
                      <p className="text-xs text-textMuted mt-1">{t('settings.general.minimizeToTrayDesc')}</p>
                    </div>
                    <span className={desktopSettingsLoaded ? 'inline-flex shrink-0' : 'inline-flex shrink-0 opacity-0 pointer-events-none'}>
                      <Md3Switch key={desktopSettingsLoaded ? 'ready' : 'loading'} checked={minimizeToTray} onChange={(v) => {
                        setMinimizeToTray(v);
                        window.windowControls.setMinimizeToTray(v).catch(() => { });
                      }} />
                    </span>
                  </div>

                  <div className="flex items-center justify-between glass-row p-4 rounded-xl mt-3">
                    <div className="mr-4 flex-1">
                      <span className="font-semibold text-white text-[15px]">{t('settings.general.updates', 'обновления приложения')}</span>
                      <p className="text-xs text-textMuted mt-1">
                        {manualUpdateStatus || (appVersion ? `${t('settings.general.currentVersion', 'текущая версия')}: v${appVersion}` : '')}
                      </p>
                    </div>
                    <button
                      onClick={handleManualCheckUpdates}
                      disabled={manualUpdateChecking}
                      className="px-3.5 py-2 rounded-xl text-xs font-bold text-white bg-primary/90 hover:opacity-90 transition-all flex items-center gap-1.5 shrink-0 active:scale-[0.98] disabled:opacity-50"
                    >
                      <Sparkle weight="bold" size={14} />
                      <span>{manualUpdateChecking ? t('settings.general.checkingUpdates', 'проверка...') : t('settings.general.checkUpdates', 'проверить')}</span>
                    </button>
                  </div>

                </div>
              </div>
            )}
            {settingsTab === 'audio' && (
              <div className="space-y-6">
                <div>
                  <label className="text-xs font-bold text-textMuted mb-2 block tracking-wider">{t('settings.audio.inputDevice')}</label>
                  <GlassSelect
                    value={selectedInput}
                    onChange={(val) => {
                      setSelectedInput(val);
                      webrtc.updateSettings(val, noiseSuppression);
                    }}
                    options={[
                      { value: 'default', label: t('settings.audio.default') },
                      ...(audioDevices.inputs.length === 0 && selectedInput !== 'default'
                        ? [{ value: selectedInput, label: t('common.loading') }]
                        : []),
                      ...audioDevices.inputs.map((d) => ({
                        value: d.deviceId,
                        label: d.label || t('settings.audio.micFallback')
                      }))
                    ]}
                  />
                </div>
                <div>
                  <label className="text-xs font-bold text-textMuted mb-2 block tracking-wider">{t('settings.audio.outputDevice')}</label>
                  <GlassSelect
                    value={selectedOutput}
                    onChange={(val) => {
                      setSelectedOutput(val);
                      webrtc.setOutputDevice(val);
                    }}
                    options={[
                      { value: 'default', label: t('settings.audio.default') },
                      ...(audioDevices.outputs.length === 0 && selectedOutput !== 'default'
                        ? [{ value: selectedOutput, label: t('common.loading') }]
                        : []),
                      ...audioDevices.outputs.map((d) => ({
                        value: d.deviceId,
                        label: d.label || t('settings.audio.speakerFallback')
                      }))
                    ]}
                  />
                </div>
                <div>
                  <Md3Slider
                    min={0}
                    max={200}
                    step={5}
                    value={inputVolume}
                    label={t('settings.audio.inputVolume')}
                    showPercentage
                    onChange={v => webrtc.setInputVolume(v)}
                    onChangeEnd={setInputVolume}
                  />
                </div>
                <div>
                  <Md3Slider
                    min={0}
                    max={200}
                    step={5}
                    value={outputVolume}
                    label={t('settings.audio.outputVolume')}
                    showPercentage
                    onChange={v => webrtc.setOutputVolume(v)}
                    onChangeEnd={setOutputVolume}
                  />
                </div>
                <NoiseSuppressionSettings
                  isEnabled={noiseSuppression}
                  onEnabledChange={v => {
                    setNoiseSuppression(v);
                    webrtc.setNoiseSuppression(v);
                    settingsRef.current = { ...settingsRef.current, noiseSuppression: v };
                  }}
                  ultraLowLatency={ultraLowLatency}
                  onUltraLowLatencyChange={handleUltraLowLatencyToggle}
                  mode={micThresholdMode === 'auto' ? 'smart' : 'manual'}
                  onModeChange={m => {
                    const nextMode = m === 'smart' ? 'auto' : 'manual';
                    setMicThresholdMode(nextMode);
                    void webrtc.setNoiseSuppressionMode(nextMode);
                    settingsRef.current = { ...settingsRef.current, micThresholdMode: nextMode };
                  }}
                  manualThreshold={manualThresholdValue}
                  onManualThresholdChange={v => {
                    setManualThresholdValue(v);
                    webrtc.setMicThresholdParams('manual', v);
                    settingsRef.current = { ...settingsRef.current, manualThresholdValue: v };
                  }}
                  smartModel={smartNoiseModel}
                  onSmartModelChange={m => {
                    setSmartNoiseModel(m);
                    webrtc.setSmartNoiseModel(m);
                    settingsRef.current = { ...settingsRef.current, smartNoiseModel: m };
                  }}
                  speechAnalyzer={speechAnalyzerEnabled}
                  onSpeechAnalyzerChange={v => {
                    setSpeechAnalyzerEnabled(v);
                    webrtc.setSpeechAnalyzerEnabled(v);
                    settingsRef.current = { ...settingsRef.current, speechAnalyzer: v };
                  }}
                  echoCancellation={echoCancellationEnabled}
                  onEchoCancellationChange={v => {
                    setEchoCancellationEnabled(v);
                    webrtc.setEchoCancellationEnabled(v);
                    settingsRef.current = { ...settingsRef.current, echoCancellation: v };
                  }}
                  suppressionStrength={suppressionStrength}
                  onSuppressionStrengthChange={v => {
                    setSuppressionStrength(v);
                    webrtc.setSuppressionStrength(v);
                    settingsRef.current = { ...settingsRef.current, suppressionStrength: v };
                  }}
                  onStartCalibration={handleManualCalibration}
                  isCalibrating={isCalibrating}
                  calibrationCountdown={calibrationCountdown}
                  calibrationPhase={calibrationPhase}
                  calibrationSuccess={calibrationSuccess}
                />
              </div>
            )}
            {settingsTab === 'privacy' && (
              <div className="space-y-6">
                <div>
                  <label className="text-xs font-bold text-textMuted mb-3 block tracking-wider">{t('settings.privacy.network', 'сеть')}</label>
                  <div className="flex items-center justify-between glass-row p-4 rounded-xl">
                    <div className="mr-4">
                      <span className="font-semibold text-white text-[15px]">{t('settings.privacy.hideIp', 'скрывать мой IP-адрес')}</span>
                      <p className="text-xs text-textMuted mt-1">{t('settings.privacy.hideIpDesc', 'весь голос идёт через сервер ретрансляции, собеседники не видят ваш IP. задержка чуть выше. полностью применяется после перезапуска.')}</p>
                    </div>
                    <Md3Switch checked={relayOnlyIce} onChange={(v) => {
                      setRelayOnlyIce(v);
                      webrtc.setRelayOnlyIce(v);
                      const restartMsg = t('toasts.ipPolicyRestart', 'настройка ip полностью применится после перезапуска zabor.');
                      store.setSystemToast(restartMsg);
                      setTimeout(() => {
                        if (useAppStore.getState().systemToast === restartMsg) useAppStore.getState().setSystemToast(null);
                      }, 5000);
                    }} />
                  </div>
                </div>
                <div>
                  <label className="text-xs font-bold text-textMuted mb-3 block tracking-wider">{t('settings.privacy.visibility', 'видимость')}</label>
                  <div className="flex items-center justify-between glass-row p-4 rounded-xl">
                    <div className="mr-4">
                      <span className="font-semibold text-white text-[15px]">{t('settings.privacy.showLastOnline', 'показывать время последнего входа')}</span>
                    </div>
                    <Md3Switch checked={store.currentUser?.showLastOnline ?? true} onChange={(v) => {
                      void signalRService.setShowLastOnline(v);
                      if (store.currentUser) store.updateUserStatus(store.currentUser.id, { showLastOnline: v });
                    }} />
                  </div>
                </div>
              </div>
            )}
            {settingsTab === 'account' && (
              <AccountSettingsTab
                user={store.currentUser}
                serverConnected={serverConnected}
                onEditProfile={() => {
                  if (!store.currentUser) return;
                  closeAndResetModals();
                  store.setSelectedProfileUser(store.currentUser, 'none');
                  setEditProfileDisplayName(store.currentUser.displayName);
                  setEditProfileAvatarBase64(null);
                  setEditProfileAvatarColor(store.currentUser.avatarColor);
                  setEditProfileAboutMe(store.currentUser.aboutMe || '');
                  setIsEditingProfile(true);
                  store.setModal('profile', true);
                }}
                onChangePassword={() => store.setModal('privacy', true)}
                onDeleteAccount={() => {
                  setDeleteConfirmText('');
                  setDeleteAccountError('');
                  setShowDeleteAccountModal(true);
                }}
                onLogout={handleLogout}
              />
            )}
          </div>
          </div>
        </div>
        <button
          type="button"
          onClick={() => { setDiagnosticsStatus(null); setBugReportNote(''); setShowBugReportModal(true); }}
          title={t('bugReport.tooltip')}
          aria-label={t('bugReport.tooltip')}
          className="fixed bottom-2.5 left-2.5 z-20 w-7 h-7 rounded-full flex items-center justify-center bg-panelBg/80 backdrop-blur-md border border-white/[0.07] border-t-white/[0.14] text-textMuted/70 hover:text-white hover:bg-surfaceHover/80 transition-colors active:scale-95"
        >
          <Bug weight="bold" size={14} />
        </button>
        </>
      )}

      {store.pendingChannelSwitch && (
        <div className="fixed inset-0 z-[999] bg-black/70 backdrop-blur-md flex items-center justify-center p-4">
          <div className="glass-modal p-8 w-[400px] text-center">
            <div className="flex items-center justify-between mb-4">
              <h2 className="text-xl font-bold text-white">{t('modals.switchChannel.title', 'сменить канал?')}</h2>
              <button
                onClick={cancelChannelSwitch}
                className="group text-textMuted hover:text-white transition-colors duration-200 p-1.5 rounded-lg hover:bg-surface/70"
              >
                <X weight="bold" size={24} />
              </button>
            </div>

            <p className="text-textMuted mb-8 font-medium">
              {t('modals.switchChannel.desc', 'вы покинете текущий канал и перейдёте в другой.')}
            </p>

            <div className="flex gap-4">
              <button
                onClick={cancelChannelSwitch}
                className="flex-1 bg-surface/70 text-white py-3 rounded-xl font-bold hover:bg-surfaceHover/80 transition-colors"
              >
                {t('modals.switchChannel.stay', 'остаться')}
              </button>
              <button
                onClick={confirmChannelSwitch}
                disabled={isSwitchingChannel}
                className="flex-1 bg-primary/90 text-white py-3 rounded-xl font-bold hover:opacity-90 transition-opacity"
              >
                {isSwitchingChannel ? t('modals.switchChannel.switching', 'переход...') : t('modals.switchChannel.switch', 'перейти')}
              </button>
            </div>
          </div>
        </div>
      )}

      {renderModal('inviteToChannel',
        <div className="glass-modal p-8 w-[400px]">
          <h2 className="text-xl font-bold mb-2 text-white">{t('modals.inviteToChannel.title', 'пригласить в канал')}</h2>
          <p className="text-textMuted text-sm mb-6">{store.selectedChannelForInvite?.name}</p>
          <input type="text" value={inviteFriendSearch} onChange={e => setInviteFriendSearch(e.target.value)} placeholder={t('modals.inviteToChannel.searchPlaceholder', 'поиск среди друзей...')} className="w-full glass-field text-white rounded-xl p-3 mb-4 outline-none focus:ring-2 focus:ring-primary" />
          <div className="max-h-[300px] overflow-y-auto space-y-2">
            {invitableFriends.map(f => (
              <div key={f.id} className="flex items-center gap-3 p-3 glass-row glass-row-hover rounded-xl transition-colors">
                <div className="w-[47px] h-[47px] shrink-0 relative"><AvatarImg src={f.avatarBase64} size={47} bgColor={f.avatarColor} /></div>
                <span className="flex-1 font-semibold text-white truncate">{f.displayName}</span>
                <button
                  onClick={() => handleInviteToChannel(f.id)}
                  disabled={sentInvites.has(f.id) || inviteCapacity.isFull}
                  className={`py-2 px-4 rounded-xl text-sm font-bold transition-all shrink-0 ${sentInvites.has(f.id)
                    ? 'bg-success/20 text-success cursor-default'
                    : inviteCapacity.isFull
                      ? 'bg-surface/70 text-textMuted cursor-not-allowed'
                      : 'bg-success hover:bg-green-600 text-white hover:opacity-90'
                    }`}
                >
                  {sentInvites.has(f.id)
                    ? t('modals.inviteToChannel.sent', '✓ отправлено')
                    : inviteCapacity.isFull
                      ? t('modals.inviteToChannel.full', 'канал заполнен')
                      : t('common.invite', 'пригласить')}
                </button>
              </div>
            ))}
            {invitableFriends.length === 0 && (
              <p className="text-textMuted text-center py-4 font-medium">{t('modals.inviteToChannel.noFriends', 'друзья не найдены')}</p>
            )}
          </div>
          <button onClick={closeAndResetModals} className="w-full mt-4 bg-surface/70 text-white py-3 rounded-xl font-bold hover:bg-surfaceHover/80 transition-colors">{t('common.close', 'закрыть')}</button>
        </div>
      )}

      {renderModal('channelMembers',
        <div className="glass-modal p-8 w-[420px]">
          <div className="flex items-center justify-between mb-2">
            <div className="flex items-center gap-3 min-w-0">
              <h2 className="text-xl font-bold text-white flex items-center gap-3"><Users weight="bold" size={24} /> {t('modals.members.title', 'участники')}</h2>
              <span className="text-xs font-bold bg-surface/70 px-2.5 py-1 rounded-full shrink-0">
                <span className="text-white">{membersCapacity.count}</span>
                <span className="text-textMuted"> / {membersCapacity.max}</span>
              </span>
            </div>
            <button onClick={closeAndResetModals} className="group text-textMuted hover:text-white transition-colors duration-200 p-1.5 rounded-lg hover:bg-surface/70"><X weight="bold" size={24} /></button>
          </div>
          <p className="text-textMuted text-sm mb-6 truncate">{store.selectedChannelForMembers?.name}</p>
          <div className="max-h-[350px] overflow-y-auto space-y-2 pr-2">
            {isChannelMembersLoading && store.channelMembers.length === 0 && (
              <div className="flex justify-center py-8">
                <div className="w-6 h-6 border-2 border-white/30 border-t-white rounded-full animate-spin" />
              </div>
            )}
            {!isChannelMembersLoading && channelMembersError && store.channelMembers.length === 0 && (
              <div className="flex flex-col items-center justify-center gap-3 py-8 text-center">
                <p className="text-textMuted text-sm">{t('validation.connectionError')}</p>
                {store.selectedChannelForMembers && (
                  <button
                    onClick={() => openChannelMembers(store.selectedChannelForMembers!)}
                    className="px-4 py-2 rounded-xl bg-surface/70 hover:bg-surfaceHover/80 text-white text-sm font-bold transition-colors active:scale-[0.98]"
                  >
                    {t('common.retry', 'повторить')}
                  </button>
                )}
              </div>
            )}
            {store.channelMembers.map(m => (
              <div
                key={m.id}
                onClick={() => {
                  setContextMenu(null);
                  store.setSelectedProfileUser(m, 'channelMembers');
                  store.setModal('profile', true);
                }}
                onContextMenu={e => handleContextMenu(e, 'channelMember', m)}
                className="flex items-center gap-3 p-3 glass-row glass-row-hover rounded-xl transition-colors cursor-pointer animate-fade-in"
              >
                <div className="relative w-[47px] h-[47px] shrink-0">
                  <AvatarImg src={m.avatarBase64} size={47} bgColor={m.avatarColor} />
                  <div className={`absolute -bottom-0.5 -right-0.5 w-3.5 h-3.5 rounded-full border-[3px] border-surface ${m.isOnline ? 'bg-success' : 'bg-gray-500'}`} />
                </div>
                <div className="flex-1 min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="font-semibold text-white truncate">{m.displayName}</span>
                    {store.selectedChannelForMembers?.ownerId === m.id && (
                      <span className="text-[10px] font-bold bg-yellow-500/20 text-yellow-500 px-2 py-0.5 rounded-md flex items-center gap-1 shrink-0"><Crown weight="bold" size={12} /> {t('modals.members.creator', 'создатель')}</span>
                    )}
                  </div>
                  <p className="text-xs text-textMuted truncate">@{m.username}</p>
                </div>

              </div>
            ))}
          </div>
        </div>
      )}

      {renderModal('kickConfirm',
        <div className="glass-modal p-8 w-[400px] text-center">
          <div className="w-16 h-16 bg-danger/20 rounded-full flex items-center justify-center mx-auto mb-4"><UserX weight="bold" size={32} className="text-danger" /></div>
          <h2 className="text-xl font-bold mb-2 text-white">{t('modals.kick.title')}</h2>
          <p className="text-textMuted mb-8">
            <Trans i18nKey="modals.kick.desc" values={{ name: store.userToKick?.displayName }}>
              Вы уверены, что хотите лишить пользователя <span className="text-white font-bold">{store.userToKick?.displayName}</span> доступа к каналу?
            </Trans>
          </p>
          <div className="flex gap-4">
            <button onClick={() => { store.setModal('kickConfirm', false); store.setUserToKick(null); }} className="flex-1 bg-surface/70 text-white py-3 rounded-xl font-bold hover:bg-surfaceHover/80 transition-colors">{t('common.cancel')}</button>
            <button onClick={handleKickConfirm} className="flex-1 bg-danger text-white py-3 rounded-xl font-bold hover:bg-red-600 transition-colors">{t('modals.kick.submit')}</button>
          </div>
        </div>
      )}

      {renderModal('channelFull',
        <div className="glass-modal p-8 w-[400px] text-center border-danger/30">
          <div className="w-20 h-20 bg-danger/20 rounded-full flex items-center justify-center mx-auto mb-4"><Users weight="bold" size={40} className="text-danger" /></div>
          <h2 className="text-xl font-bold mb-4 text-white">{t('modals.channelFull.title', 'канал переполнен')}</h2>
          <p className="text-textMuted mb-8">{t('modals.channelFull.desc', { max: channelFullMax })}</p>
          <button onClick={closeAndResetModals} className="w-full bg-surface/70 text-white py-3 rounded-xl font-bold hover:bg-surfaceHover/80 transition-colors">{t('modals.channelFull.gotIt', 'понятно')}</button>
        </div>
      )}

      {renderModal('channelInviteFull',
        <div className="glass-modal p-8 w-[400px] text-center border-warning/30">
          <div className="w-20 h-20 bg-warning/20 rounded-full flex items-center justify-center mx-auto mb-4"><UserPlus weight="bold" size={40} className="text-warning" /></div>
          <h2 className="text-xl font-bold mb-4 text-white">{t('modals.channelInviteFull.title', 'нельзя пригласить')}</h2>
          <p className="text-textMuted mb-8">{t('modals.channelInviteFull.desc', { count: inviteCapacity.count, max: inviteCapacity.max })}</p>
          <button onClick={closeAndResetModals} className="w-full bg-surface/70 text-white py-3 rounded-xl font-bold hover:bg-surfaceHover/80 transition-colors">{t('modals.channelInviteFull.gotIt', 'понятно')}</button>
        </div>
      )}

      {renderModal('userVolume',
        <div className="glass-modal p-8 w-[400px]">
          <h2 className="text-xl font-bold mb-2 text-white">
            {volumeType === 'stream' ? t('modals.streamVolume.title', 'громкость трансляции') : t('modals.userVolume.title', 'громкость пользователя')}
          </h2>
          <p className="text-textMuted text-sm mb-6 font-medium">
            {volumeType === 'stream' ? t('stream.streamLabel', 'трансляция {{name}}', { name: volumeUser?.displayName }) : volumeUser?.displayName}
          </p>
          <div>
            <Md3Slider
              min={0}
              max={200}
              step={5}
              value={volumeUserValue}
              label={t('modals.userVolume.label', 'громкость')}
              showPercentage
              showMuteButton
              onChange={v => {
                if (volumeUser) {
                  if (volumeType === 'stream') {
                    webrtc.setStreamVolumeRealtime(volumeUser.id, v)
                  } else {
                    webrtc.setUserVolumeRealtime(volumeUser.id, v)
                  }
                }
              }}
              onChangeEnd={v => {
                setVolumeUserValue(v)
                if (volumeUser) {
                  if (volumeType === 'stream') {
                    store.setStreamVolume(volumeUser.id, v)
                    webrtc.updateRemoteStreamVolume(volumeUser.id)
                  } else {
                    webrtc.setUserVolume(volumeUser.id, v)
                  }
                }
              }}
            />
          </div>
          <button onClick={closeAndResetModals} className="w-full mt-6 bg-surface/70 text-white py-3 rounded-xl font-bold hover:bg-surfaceHover/80 transition-colors">{t('common.close', 'закрыть')}</button>
        </div>
      )}

      {renderModal('incomingCall',
        <div className="glass-modal p-8 w-[350px] text-center">
          <div className="w-[87px] h-[87px] mx-auto mb-4 relative">
            <AvatarImg src={store.incomingCall?.callerAvatarBase64 || null} size={87} bgColor={store.incomingCall?.callerAvatarColor} />
          </div>
          <h2 className="text-xl font-bold mb-2 text-white">{store.incomingCall?.callerName}</h2>
          <p className="text-textMuted mb-8 font-medium">{t('toasts.incomingCall', 'входящий звонок...')}</p>
          <div className="flex gap-4">
            <button onClick={handleDeclineCall} className="flex-1 bg-danger text-white py-3 rounded-xl font-bold hover:bg-red-600 active:scale-95 transition-all flex items-center justify-center gap-2"><PhoneOff weight="bold" size={18} /> {t('main.notifications.decline', 'отклонить')}</button>
            <button onClick={handleAcceptCall} className="flex-1 bg-success text-white py-3 rounded-xl font-bold hover:bg-green-600 active:scale-95 transition-all flex items-center justify-center gap-2"><Phone weight="bold" size={18} /> {t('main.notifications.accept', 'принять')}</button>
          </div>
        </div>
      )}

      {renderModal('incomingChannelInvite',
        <div className="glass-modal p-8 w-[350px] text-center">
          {(() => {
            const invite = store.incomingChannelInvite;
            if (!invite) return null;
            const users = store.channelUsersMap[invite.channelId] || [];
            const displayUsers = users.length > 0 ? users : [{ id: invite.senderId, displayName: invite.senderName, avatarBase64: null, avatarColor: '#C81E70', username: '', isOnline: true, isMuted: false, isDeafened: false, isSpeaking: false }];
            return (
              <>
                <div className="flex justify-center mb-4">
                  {displayUsers.slice(0, 3).map((u, i) => (
                    <div key={u.id} className="w-[87px] h-[87px] rounded-full border-[4px] border-panelBg relative shrink-0" style={{ marginLeft: i === 0 ? 0 : '-1.5rem', zIndex: 10 - i }}>
                      <AvatarImg src={u.avatarBase64 || null} size={87} bgColor={u.avatarColor} />
                    </div>
                  ))}
                </div>
                <h2 className="text-xl font-bold mb-2 text-white truncate px-2">{invite.channelName}</h2>
                <p className="text-textMuted mb-8 font-medium">{t('toasts.incomingChannelInvite', 'вас зовут в канал')}</p>
                <div className="flex gap-4">
                  <button onClick={() => handleDeclineChannelCall(invite.channelId)} className="flex-1 bg-danger text-white py-3 rounded-xl font-bold hover:bg-red-600 active:scale-95 transition-all flex items-center justify-center gap-2"><PhoneOff weight="bold" size={18} /> {t('common.dismiss', 'сбросить')}</button>
                  <button onClick={() => { store.setModal('incomingChannelInvite', false); store.setIncomingChannelInvite(null); signalRService.stopRingtone(); void handleAcceptChannelCall(invite.channelId); }} className="flex-1 bg-success text-white py-3 rounded-xl font-bold hover:bg-green-600 transition-colors flex items-center justify-center gap-2"><Phone weight="bold" size={18} /> {t('main.notifications.join', 'войти')}</button>
                </div>
              </>
            );
          })()}
        </div>
      )}

      {store.modals.privacy && (
        <div className="fixed inset-0 z-[100000] bg-black/70 backdrop-blur-md flex items-center justify-center p-3 pt-[3.75rem]">
          <div className="glass-modal p-8 w-[400px]">
            {privacyStep === 'input' ? (
              <>
                <div className="flex items-center justify-between mb-6">
                  <h2 className="text-xl font-bold text-white">{t('settings.privacy.changePasswordTitle', 'сменить пароль')}</h2>
                  <button onClick={closeChangePasswordModal} className="group text-textMuted hover:text-white transition-colors duration-200 p-1.5 rounded-lg hover:bg-surface/70"><X weight="bold" size={24} /></button>
                </div>
                <label className="text-xs font-bold text-textMuted mb-2 block tracking-wider">{t('settings.privacy.newPassword')}</label>
                <div className="relative mb-6">
                  <input
                    type={showPrivacyPass ? 'text' : 'password'}
                    value={newPassword}
                    onChange={e => { setNewPassword(e.target.value); setPrivacyError(''); }}
                    maxLength={25}
                    onKeyDown={e => e.key === 'Enter' && handleRequestChangePassword()}
                    placeholder={t('settings.privacy.passwordHint')}
                    className="w-full glass-field text-white rounded-xl p-3 outline-none pr-12 focus:ring-2 focus:ring-primary"
                    autoFocus
                  />
                  <button
                    type="button"
                    onClick={() => setShowPrivacyPass(!showPrivacyPass)}
                    title={showPrivacyPass ? t('settings.privacy.hidePassword', 'скрыть пароль') : t('settings.privacy.showPassword', 'показать пароль')}
                    className="absolute right-2.5 top-2.5 p-1 text-textMuted hover:text-white rounded-lg hover:bg-white/[0.06] transition-colors"
                  >
                    {showPrivacyPass ? <EyeOff weight="bold" size={20} /> : <Eye weight="bold" size={20} />}
                  </button>
                </div>
                {privacyError && <p className="text-danger text-sm mb-4 font-medium">{privacyError}</p>}
                <div className="flex gap-4">
                  <button onClick={closeChangePasswordModal} className="flex-1 bg-surface/70 text-white py-3 rounded-xl font-bold hover:bg-surfaceHover/80 active:scale-[0.98] transition-all">{t('common.cancel')}</button>
                  <button onClick={handleRequestChangePassword} className="flex-1 bg-primary/90 text-white py-3 rounded-xl font-bold hover:opacity-90 active:scale-[0.98] transition-all">{t('settings.privacy.changePassword')}</button>
                </div>
              </>
            ) : (
              <>
                <div className="flex items-center justify-between mb-4">
                  <h2 className="text-xl font-bold text-white">{t('settings.privacy.confirmTitle', 'точно ли вы хотите поменять пароль?')}</h2>
                  <button onClick={closeChangePasswordModal} disabled={isChangingPassword} className="group text-textMuted hover:text-white transition-colors duration-200 p-1.5 rounded-lg hover:bg-surface/70 disabled:opacity-40"><X weight="bold" size={24} /></button>
                </div>
                <p className="text-sm text-textMuted mb-5 leading-relaxed">
                  {t('settings.privacy.confirmWarning', 'после смены пароля используйте новый пароль для входа в аккаунт.')}
                </p>
                <label className="text-xs font-bold text-textMuted mb-2 block tracking-wider">{t('settings.privacy.newPasswordValue', 'новый пароль:')}</label>
                <div className="relative mb-6">
                  <div className="w-full glass-field text-white rounded-xl p-3 pr-12 font-mono text-sm break-all select-none flex items-center min-h-[46px]">
                    {showPrivacyPass ? newPassword : '•'.repeat(newPassword.length)}
                  </div>
                  <button
                    type="button"
                    onClick={() => setShowPrivacyPass(!showPrivacyPass)}
                    title={showPrivacyPass ? t('settings.privacy.hidePassword', 'скрыть пароль') : t('settings.privacy.showPassword', 'показать пароль')}
                    className="absolute right-2.5 top-2 p-1 text-textMuted hover:text-white rounded-lg hover:bg-white/[0.06] transition-colors"
                  >
                    {showPrivacyPass ? <EyeOff weight="bold" size={20} /> : <Eye weight="bold" size={20} />}
                  </button>
                </div>
                {privacyError && <p className="text-danger text-sm mb-4 font-medium">{privacyError}</p>}
                <div className="flex gap-4">
                  <button
                    onClick={() => setPrivacyStep('input')}
                    disabled={isChangingPassword}
                    className="flex-1 bg-surface/70 text-white py-3 rounded-xl font-bold hover:bg-surfaceHover/80 active:scale-[0.98] transition-all disabled:opacity-50"
                  >
                    {t('common.cancel')}
                  </button>
                  <button
                    onClick={changePassword}
                    disabled={isChangingPassword}
                    className="flex-1 bg-primary/90 text-white py-3 rounded-xl font-bold hover:opacity-90 active:scale-[0.98] transition-all disabled:opacity-50"
                  >
                    {isChangingPassword ? t('auth.loading', 'загрузка...') : t('settings.privacy.confirmButton', 'точно поменять')}
                  </button>
                </div>
              </>
            )}
          </div>
        </div>
      )}

      {showDeleteAccountModal && (
        <div className="fixed inset-0 z-[100000] bg-black/70 backdrop-blur-md flex items-center justify-center p-3 pt-[3.75rem]">
          <div className="glass-modal p-8 w-[420px]">
            <div className="flex items-center justify-between mb-4">
              <h2 className="text-xl font-bold text-white">{t('settings.privacy.deleteAccountTitle', 'удаление аккаунта')}</h2>
              <button
                onClick={() => { setShowDeleteAccountModal(false); setDeleteConfirmText(''); setDeleteAccountError(''); }}
                className="group text-textMuted hover:text-white transition-colors duration-200 p-1.5 rounded-lg hover:bg-surface/70"
              >
                <X weight="bold" size={24} />
              </button>
            </div>
            <p className="text-sm text-textMuted mb-4 leading-relaxed">
              {t('settings.privacy.deleteAccountWarning', 'это действие необратимо. все ваши данные, достижения, список друзей и созданные каналы будут удалены навсегда.')}
            </p>
            <label className="text-xs font-bold text-textMuted mb-2 block tracking-wider">
              {t('settings.privacy.deleteAccountPrompt', 'для подтверждения введите «подтверждаю»:')}
            </label>
            <div className="mb-6">
              <input
                type="text"
                value={deleteConfirmText}
                onChange={e => { setDeleteConfirmText(e.target.value); setDeleteAccountError(''); }}
                placeholder={t('settings.privacy.deleteAccountConfirmWord', 'подтверждаю')}
                autoFocus
                className="w-full glass-field text-white rounded-xl p-3 outline-none focus:ring-2 focus:ring-danger"
              />
            </div>
            {deleteAccountError && <p className="text-danger text-sm mb-4 font-medium">{deleteAccountError}</p>}
            <div className="flex gap-4">
              <button
                onClick={() => { setShowDeleteAccountModal(false); setDeleteConfirmText(''); setDeleteAccountError(''); }}
                className="flex-1 bg-surface/70 text-white py-3 rounded-xl font-bold hover:bg-surfaceHover/80 transition-colors active:scale-98"
              >
                {t('common.cancel', 'отмена')}
              </button>
              <button
                disabled={
                  isDeletingAccount ||
                  (deleteConfirmText.trim().toLowerCase() !== t('settings.privacy.deleteAccountConfirmWord', 'подтверждаю').trim().toLowerCase() &&
                   deleteConfirmText.trim().toLowerCase() !== 'подтверждаю' &&
                   deleteConfirmText.trim().toLowerCase() !== 'confirm')
                }
                onClick={handleDeleteAccount}
                className="flex-1 bg-danger hover:bg-red-600 disabled:opacity-40 disabled:cursor-not-allowed text-white py-3 rounded-xl font-bold transition-all active:scale-98"
              >
                {isDeletingAccount ? t('auth.loading', 'загрузка...') : t('settings.privacy.deleteAccountConfirmBtn', 'удалить навсегда')}
              </button>
            </div>
          </div>
        </div>
      )}

      {showProfileKey && store.modals.profile && store.selectedProfileUser && (
        <div className="fixed inset-0 z-[100001] bg-black/70 backdrop-blur-md flex items-center justify-center p-3 pt-[3.75rem]" onClick={() => setShowProfileKey(false)}>
          <div className="glass-modal w-[400px] p-6" onClick={event => event.stopPropagation()}>
            <div className="flex items-center justify-between mb-4">
              <h2 className="text-xl font-bold text-white">{t('chat.keyTitle')}</h2>
              <button type="button" onClick={() => setShowProfileKey(false)} className="p-1.5 rounded-lg text-textMuted hover:text-white hover:bg-surface/70 transition-colors" title={t('common.close')} aria-label={t('common.close')}>
                <X weight="bold" size={24} />
              </button>
            </div>
            {!profileKeyOwn && profileKeyState?.changed && profileKeyState.previousFingerprint && profileKeyState.pendingFingerprint && (
              <div className="mb-4 rounded-[14px] border border-danger/40 bg-danger/10 p-3">
                <p className="text-xs text-white mb-3">{t('chat.keyChangedBanner')}</p>
                <div className="flex items-center justify-center gap-4">
                  <div className="flex flex-col items-center gap-1">
                    <span className="text-xs text-textMuted">{t('chat.keyWas')}</span>
                    <KeyFigures fingerprintHex={profileKeyState.previousFingerprint} size={40} />
                    <span className="font-mono text-[11px] text-textMuted">{shortKeyCode(profileKeyState.previousFingerprint)}</span>
                  </div>
                  <span className="text-textMuted">→</span>
                  <div className="flex flex-col items-center gap-1">
                    <span className="text-xs text-textMuted">{t('chat.keyNow')}</span>
                    <KeyFigures fingerprintHex={profileKeyState.pendingFingerprint} size={40} />
                    <span className="font-mono text-[11px] text-white">{shortKeyCode(profileKeyState.pendingFingerprint)}</span>
                  </div>
                </div>
              </div>
            )}
            {!( !profileKeyOwn && profileKeyState?.changed) && (profileKeyFingerprint ? (
              <div className="flex flex-col items-center gap-3 rounded-[14px] border border-white/[0.07] border-t-white/[0.14] bg-surface/50 p-4">
                <span className="text-xs text-textMuted">{profileKeyOwn ? t('chat.keyOwn') : profileKeyState?.changed ? t('chat.keyNow') : t('chat.keyFriend')}</span>
                <KeyFigures fingerprintHex={profileKeyFingerprint} />
                <button type="button" onClick={() => setShowProfileKeyDetails(open => !open)} className="text-xs font-bold text-primaryText hover:opacity-90 transition-opacity">
                  {t('chat.keyDetails')}
                </button>
                {showProfileKeyDetails && (
                  <div className="w-full space-y-3">
                    <div className="flex items-center justify-between gap-3 rounded-xl bg-black/20 px-3 py-2">
                      <span className="text-xs text-textMuted">{t('chat.keyCode')}</span>
                      <span className="font-mono text-sm text-white">{shortKeyCode(profileKeyFingerprint)}</span>
                    </div>
                    <div className="rounded-xl bg-black/20 px-3 py-2">
                      <div className="flex items-center justify-between gap-2 mb-1">
                        <span className="text-xs text-textMuted">{t('chat.keyFingerprint')}</span>
                        <button type="button" onClick={() => { void copyText(profileKeyFingerprint); }} className="inline-flex items-center gap-1 text-xs font-bold text-primaryText hover:opacity-90 transition-opacity">
                          <Copy weight="bold" size={13} />{t('chat.keyCopy')}
                        </button>
                      </div>
                      <div className="font-mono text-[11px] leading-4 text-white break-all select-text">{profileKeyFingerprint}</div>
                    </div>
                  </div>
                )}
              </div>
            ) : (
              <p className="rounded-[14px] border border-white/[0.07] bg-surface/50 p-4 text-sm text-textMuted">{t('chat.keyUnavailable')}</p>
            ))}
            {!profileKeyOwn && profileKeyState?.changed && (
              <button
                type="button"
                onClick={() => {
                  const peerId = store.selectedProfileUser?.id;
                  if (!peerId) return;
                  void chatPeer.repinKey(peerId).then(() => setShowProfileKey(false)).catch(reportChatError);
                }}
                className="mt-4 w-full py-3 rounded-xl font-bold bg-primary/90 text-white hover:opacity-90 active:scale-[0.98] transition-all"
              >
                {t('chat.keyRePin')}
              </button>
            )}
          </div>
        </div>
      )}

      {store.modals.profile && store.selectedProfileUser && (
        <div className="fixed inset-0 z-[100000] bg-black/70 backdrop-blur-md flex items-center justify-center p-3 pt-[3.75rem]">
          <div className="glass-modal w-[400px] overflow-hidden relative">
            <div
              className="h-32 w-full relative transition-colors duration-500"
              style={{ backgroundColor: editProfileAvatarBase64 ? editProfileAvatarColor : store.selectedProfileUser?.avatarColor }}
            >
              <button
                onClick={() => store.closeProfileOnly()}
                className="absolute top-4 right-4 text-white/70 hover:text-white bg-black/20 hover:bg-black/40 p-2 rounded-full backdrop-blur-md transition-colors duration-200"
              >
                <X weight="bold" size={20} />
              </button>

              {store.selectedProfileUser?.id === store.currentUser?.id && !isEditingProfile && (
                <button
                  onClick={() => setIsEditingProfile(true)}
                  className="absolute top-4 right-14 text-white/70 hover:text-white bg-black/20 hover:bg-black/40 p-2 rounded-full backdrop-blur-md transition-all"
                  title={t('profile.editTitle', 'редактировать профиль')}
                >
                  <Edit2 weight="bold" size={20} />
                </button>
              )}
              {!isEditingProfile && (
                <button
                  onClick={() => setShowProfileKey(true)}
                  className={`absolute top-4 ${profileKeyOwn ? 'right-24' : 'right-14'} text-white/70 hover:text-white bg-black/20 hover:bg-black/40 p-2 rounded-full backdrop-blur-md transition-colors duration-200`}
                  title={t('chat.keyButton')}
                  aria-label={t('chat.keyButton')}
                >
                  <Key weight="bold" size={20} />
                </button>
              )}
            </div>

            <div className="px-8 pb-8 relative mt-[-56px]">
              <div className="flex items-start gap-6 mb-6 relative z-10">
                <div className="relative group shrink-0">
                  <div className="w-[112px] h-[112px] rounded-full border-[6px] border-panelBg bg-panelBg relative overflow-hidden">
                    <AvatarImg
                      src={isEditingProfile ? (editProfileAvatarBase64 || store.selectedProfileUser?.avatarBase64) : store.selectedProfileUser?.avatarBase64}
                      size={100}
                      bgColor={isEditingProfile ? (editProfileAvatarBase64 ? editProfileAvatarColor : store.selectedProfileUser?.avatarColor) : store.selectedProfileUser?.avatarColor}
                    />
                    {isEditingProfile && (
                      <div
                        className="absolute inset-0 bg-black/60 rounded-full opacity-0 group-hover:opacity-100 transition-opacity flex items-center justify-center cursor-pointer backdrop-blur-sm"
                        onClick={() => profileFileInputRef.current?.click()}
                      >
                        <Camera weight="bold" size={32} className="text-white" />
                        <input
                          ref={profileFileInputRef}
                          type="file"
                          accept="image/*"
                          className="hidden"
                          onChange={e => onFileChange(e, 'profile')}
                        />
                      </div>
                    )}
                  </div>

                  {!isEditingProfile && (
                    <div className={`absolute bottom-1.5 right-1.5 w-7 h-7 rounded-full border-[4px] border-panelBg ${store.selectedProfileUser?.id === store.currentUser?.id
                      ? (serverConnected ? 'bg-success' : 'bg-gray-500')
                      : (store.selectedProfileUser?.isOnline ? 'bg-success' : 'bg-gray-500')
                      }`} />
                  )}
                </div>

                {!isEditingProfile && store.selectedProfileUser?.aboutMe && (
                  <div className="flex-1 mt-10 relative animate-fade-in">
                    <div className="absolute w-1.5 h-1.5 rounded-full bg-[#303035] left-[-18px] top-[-12px] opacity-90" />
                    <div className="absolute w-2.5 h-2.5 rounded-full bg-[#303035] left-[-8px] top-[-5px] opacity-90" />

                    <div className="bg-[#2B2D31] border border-[#303035]/70 p-3 rounded-2xl min-h-[60px] flex items-center justify-center">
                      <p className="text-white/90 text-sm font-medium leading-relaxed break-words whitespace-pre-wrap text-center w-full">
                        {store.selectedProfileUser.aboutMe}
                      </p>
                    </div>
                  </div>
                )}
              </div>

              <div className="mb-6">
                {isEditingProfile ? (
                  <div className="space-y-4 animate-fade-in">
                    <div>
                      <label className="text-[10px] font-bold text-textMuted mb-2 block tracking-[0.14em]">{t('profile.displayName', 'отображаемое имя')}</label>
                      <input
                        type="text"
                        value={editProfileDisplayName}
                        onChange={e => {
                          setEditProfileDisplayName(e.target.value);
                          setError('');
                        }}
                        maxLength={20}
                        className="glass-field w-full p-3 rounded-xl text-white font-bold text-base outline-none focus:ring-2 focus:ring-primary transition-shadow"
                      />
                      {error && <p className="text-danger text-xs mt-2 font-medium">{error}</p>}
                    </div>
                    <div>
                      <label className="text-[10px] font-bold text-textMuted mb-2 block tracking-[0.14em]">{t('profile.aboutMe', 'о себе')}</label>
                      <textarea
                        value={editProfileAboutMe}
                        onChange={e => setEditProfileAboutMe(e.target.value)}
                        maxLength={150}
                        rows={3}
                        placeholder={t('profile.aboutMePlaceholder', 'напишите немного о себе...')}
                        className="glass-field w-full p-3 rounded-xl text-white text-sm outline-none focus:ring-2 focus:ring-primary resize-none transition-shadow"
                      />
                    </div>
                  </div>
                ) : (
                  <div className="animate-fade-in text-left">
                    <h2 className="text-3xl font-black text-white tracking-tight break-words">{store.selectedProfileUser?.displayName}</h2>
                    <p
                      className={`text-base mt-1.5 font-bold cursor-pointer transition-opacity inline-block ${isLoginCopied ? 'text-success' : 'text-primaryText hover:underline hover:opacity-80'}`}
                      title={isLoginCopied ? "" : t('profile.copyLogin', 'скопировать логин')}
                      onClick={() => {
                        if (store.selectedProfileUser && !isLoginCopied) {
                          navigator.clipboard.writeText(store.selectedProfileUser.username);
                          setIsLoginCopied(true);
                          setTimeout(() => setIsLoginCopied(false), 2000);
                        }
                      }}
                    >
                      {isLoginCopied ? t('profile.loginCopied', 'скопировано!') : `@${store.selectedProfileUser?.username}`}
                    </p>
                    {store.selectedProfileUser?.id !== store.currentUser?.id && (
                      <p className="text-sm mt-1.5 text-textMuted font-medium">
                        {store.selectedProfileUser?.isOnline
                          ? t('presence.online', 'в сети')
                          : formatLastOnline(store.selectedProfileUser?.lastOnline, t, i18n.language)}
                      </p>
                    )}
                  </div>
                )}
              </div>

              {!isEditingProfile && store.profileSource === 'channelMembers' && (
                <div className="flex flex-col gap-2 mb-4">
                  {store.selectedProfileUser?.id !== store.currentUser?.id && !store.voiceUsers.some(u => u.id === store.selectedProfileUser?.id) && store.currentChannelId === store.selectedChannelForMembers?.id && (
                    <button
                      onClick={async () => {
                        if (store.selectedProfileUser && store.selectedProfileUser.id !== store.currentUser?.id) {
                          if (sentInvites.has(store.selectedProfileUser.id)) return;
                          if (!store.selectedProfileUser.isOnline) {
                            setOfflineToast(t('profile.userOffline', 'пользователь не в сети'));
                            setTimeout(() => setOfflineToast(null), 3000);
                          } else if (store.selectedChannelForMembers) {
                            const targetId = store.selectedProfileUser.id;
                            const channel = store.selectedChannelForMembers;
                            addSentInvite(targetId);
                            const sent = await signalRService.callToChannel(
                              targetId,
                              channel.id,
                              channel.name
                            );
                            if (!sent) removeSentInvite(targetId);
                          }
                        }
                      }}
                      disabled={store.selectedProfileUser ? sentInvites.has(store.selectedProfileUser.id) : false}
                      className={`w-full py-3 rounded-xl font-bold flex items-center justify-center gap-2 transition-all ${store.selectedProfileUser && sentInvites.has(store.selectedProfileUser.id)
                        ? 'bg-success/20 text-success cursor-default animate-invite-pulse'
                        : 'bg-success text-white hover:opacity-90 active:scale-[0.98]'
                        }`}
                    >
                      <Phone weight="bold" size={18} /> {store.selectedProfileUser && sentInvites.has(store.selectedProfileUser.id) ? t('profile.inviting', 'зовём...') : t('profile.inviteToChannel', 'позвать в канал')}
                    </button>
                  )}
                  {store.selectedProfileUser?.id !== store.currentUser?.id && store.selectedChannelForMembers?.ownerId === store.currentUser?.id && (
                    <button
                      onClick={() => {
                        if (store.selectedProfileUser && store.selectedProfileUser.id !== store.currentUser?.id) {
                          store.setUserToKick(store.selectedProfileUser);
                          store.setModal('kickConfirm', true);
                        }
                        store.closeProfileOnly();
                      }}
                      className="w-full bg-surface/70 text-danger py-3 rounded-xl font-bold hover:bg-[#2B2D31] transition-colors"
                    >
                      {t('profile.kick', 'исключить из канала')}
                    </button>
                  )}
                </div>
              )}

              {isEditingProfile ? (
                <div className="flex gap-3 pt-4 border-t border-[#303035]/70">
                  <button
                    onClick={() => {
                      setIsEditingProfile(false);
                      setError('');
                      setEditProfileDisplayName(store.currentUser!.displayName);
                      setEditProfileAboutMe(store.currentUser!.aboutMe || '');
                      setEditProfileAvatarBase64(null);
                    }}
                    className="flex-1 bg-surface/70 text-white py-3.5 rounded-xl font-bold hover:bg-surfaceHover/80 transition-colors"
                  >
                    {t('common.cancel', 'отмена')}
                  </button>
                  <button
                    onClick={saveProfileChanges}
                    className="flex-1 bg-primary/90 text-white py-3.5 rounded-xl font-bold active:scale-95 transition-all"
                  >
                    {t('common.save', 'сохранить')}
                  </button>
                </div>
              ) : (
                <div className="flex justify-center items-center gap-4 mt-6">
                  {store.selectedProfileUser?.id === store.currentUser?.id ? (
                    <button
                      onClick={() => {
                        openMyAchievements();
                        store.closeProfileOnly();
                      }}
                      className="w-16 h-16 rounded-2xl bg-surface/70 border border-[#303035]/70 flex items-center justify-center text-primaryText hover:bg-primary/10 hover:border-primary/40 hover:scale-105 active:scale-95 transition-all"
                      title={t('achievements.title', 'достижения')}
                    >
                      <Trophy weight="bold" size={28} />
                    </button>
                  ) : store.friends.some(f => f.id === store.selectedProfileUser?.id) ? (
                    <div className="flex justify-center items-center gap-4 w-full">
                      <button
                        onClick={() => {
                          if (store.selectedProfileUser) signalRService.removeFriend(store.selectedProfileUser.id);
                          store.closeProfileOnly();
                        }}
                        className="w-16 h-16 rounded-2xl bg-surface/70 border border-[#303035]/70 flex items-center justify-center text-textMuted hover:text-danger hover:bg-danger/10 hover:border-danger/40 hover:scale-105 active:scale-95 transition-all"
                        title={t('profile.removeFriend', 'удалить из друзей')}
                      >
                        <UserMinus weight="bold" size={28} />
                      </button>

                      <button
                        onClick={() => {
                          if (store.selectedProfileUser) openUserAchievements(store.selectedProfileUser.id);
                          store.closeProfileOnly();
                        }}
                        className="w-16 h-16 rounded-2xl bg-surface/70 border border-[#303035]/70 flex items-center justify-center text-primaryText hover:bg-primary/10 hover:border-primary/40 hover:scale-105 active:scale-95 transition-all"
                        title={t('achievements.title', 'достижения')}
                      >
                        <Trophy weight="bold" size={28} />
                      </button>

                      <button
                        onClick={() => {
                          if (store.selectedProfileUser) {
                            const targetId = store.selectedProfileUser.id;
                            selectChatFriend(targetId);
                            setActiveTab('friends');
                            void chatPeer.open(targetId);
                            if (store.currentCallUser) setCallView('chat');
                          }
                          store.closeProfileOnly();
                        }}
                        className="w-16 h-16 rounded-2xl bg-surface/70 border border-[#303035]/70 flex items-center justify-center text-primaryText hover:bg-primary/10 hover:border-primary/40 hover:scale-105 active:scale-95 transition-all"
                        title={t('profile.chat', 'чат')}
                      >
                        <ChatCircle weight="bold" size={28} />
                      </button>

                      <button
                        onClick={async () => {
                          if (store.selectedProfileUser && store.selectedProfileUser.isOnline) {
                            setCallView('full');
                            const ok = await signalRService.startCall(store.selectedProfileUser.id);
                            if (!ok) {
                              setOfflineToast(t('profile.userOffline', 'пользователь не в сети'));
                              setTimeout(() => setOfflineToast(null), 3000);
                            }
                            store.closeProfileOnly();
                          }
                        }}
                        disabled={!store.selectedProfileUser?.isOnline}
                        className={`w-16 h-16 rounded-2xl bg-surface/70 border border-[#303035]/70 flex items-center justify-center transition-all
                          ${store.selectedProfileUser?.isOnline
                            ? 'text-success hover:bg-success/10 hover:border-success/40 hover:scale-105 active:scale-95'
                            : 'text-textMuted/40 cursor-not-allowed opacity-50'}`}
                        title={store.selectedProfileUser?.isOnline ? t('profile.call', 'позвонить') : t('profile.userOffline', 'пользователь не в сети')}
                      >
                        <Phone weight="bold" size={28} />
                      </button>
                    </div>
                  ) : (
                    <div className="flex justify-center items-center gap-4 w-full">
                      <button
                        onClick={() => {
                          if (store.selectedProfileUser) openUserAchievements(store.selectedProfileUser.id);
                          store.closeProfileOnly();
                        }}
                        className="w-16 h-16 rounded-2xl bg-surface/70 border border-[#303035]/70 flex items-center justify-center text-primaryText hover:bg-primary/10 hover:border-primary/40 hover:scale-105 active:scale-95 transition-all"
                        title={t('achievements.title', 'достижения')}
                      >
                        <Trophy weight="bold" size={28} />
                      </button>

                      {(() => {
                        const hasOutgoingRequest = (
                          store.selectedProfileUser?.friendRequestsReceived ||
                          (store.selectedProfileUser as any)?.FriendRequestsReceived
                        )?.includes(store.currentUser?.id || '');
                        const isRequestSent = profileFriendRequestStatus === 'sent' || hasOutgoingRequest;
                        const isBtnDisabled = profileFriendRequestStatus === 'loading' || isRequestSent;

                        return (
                          <button
                            onClick={async () => {
                              if (!store.selectedProfileUser || isBtnDisabled) return;
                              setProfileFriendRequestStatus('loading');
                              const success = await signalRService.sendFriendRequest(store.selectedProfileUser.username);
                              if (success) {
                                setProfileFriendRequestStatus('sent');
                              } else {
                                setProfileFriendRequestStatus('idle');
                              }
                            }}
                            disabled={isBtnDisabled}
                            className={`w-16 h-16 rounded-2xl bg-surface/70 border border-[#303035]/70 flex items-center justify-center text-success transition-all ${isBtnDisabled
                              ? 'opacity-50 cursor-default'
                              : 'hover:bg-success/10 hover:border-success/40 hover:scale-105 active:scale-95'
                              }`}
                            title={isRequestSent ? t('modals.addFriend.sent', 'отправлено') : t('modals.addFriend.title', 'добавить друга')}
                          >
                            <div className="relative w-7 h-7 flex items-center justify-center">
                              <UserPlus
                                weight="bold"
                                size={28}
                                className={`absolute inset-0 transition-opacity duration-300 ease-in-out ${isRequestSent ? 'opacity-0' : 'opacity-100'
                                  }`}
                              />
                              <UserCheck
                                weight="bold"
                                size={28}
                                className={`absolute inset-0 transition-opacity duration-300 ease-in-out ${isRequestSent ? 'opacity-100' : 'opacity-0'
                                  }`}
                              />
                            </div>
                          </button>
                        );
                      })()}
                    </div>
                  )}
                </div>
              )}
            </div>
          </div>
        </div>
      )}
      {store.achievementToast && createPortal((() => {
        const isHiding = store.achievementToast.startsWith('__hiding__');
        const achId = isHiding ? store.achievementToast.replace('__hiding__', '') : store.achievementToast;
        const def = getAchievementDef(achId);
        if (!def) return null;
        return (
          <div className={`fixed top-14 left-1/2 z-[1000000] ${isHiding ? 'animate-toast-top-out' : 'animate-toast-top-in'}`}>
            <div className="bg-[#09090B]/85 backdrop-blur-2xl border border-primary/50 rounded-modal px-8 py-6 flex items-center gap-6">
              <div className="w-14 h-14 rounded-2xl bg-primary/20 flex items-center justify-center shrink-0 border border-primary/30 overflow-hidden relative group">
                <div className="absolute inset-0 bg-gradient-to-br from-primary/20 to-transparent animate-pulse" />
                <span className="text-4xl relative z-10">{def.icon}</span>
              </div>
              <div className="min-w-0">
                <p className="text-primaryText font-black text-xs tracking-[0.2em] mb-1.5 opacity-90">{t('achievements.toastTitle', 'достижение получено')}</p>
                <p className="text-white font-black text-xl tracking-tight leading-none">{t(`achievements.${def.id}.title`, def.title)}</p>
                <p className="text-textMuted font-bold text-sm mt-2 line-clamp-1 opacity-80">{t(`achievements.${def.id}.description`, def.description)}</p>
              </div>
            </div>
          </div>
        );
      })(), document.body)}

      {renderModal('achievements',
        <div className="glass-modal w-[500px] max-h-[min(90vh,100vh-4.5rem)] flex flex-col overflow-hidden">
          <div className="flex items-center justify-between p-6 pb-4">
            <h2 className="text-xl font-bold text-white flex items-center gap-3">
              <Trophy weight="bold" size={24} />
              {store.achievementsViewUserId ? t('achievements.title', 'достижения') : t('achievements.myTitle', 'мои достижения')}
            </h2>
            <button onClick={closeAndResetModals} className="group text-textMuted hover:text-white transition-colors duration-200 p-1.5 rounded-lg hover:bg-surface/70"><X weight="bold" size={24} /></button>
          </div>
          <div className="px-6 overflow-y-auto flex-1 space-y-3 pb-6">
            {(() => {
              const data = store.achievementsData;
              if (!data) {
                if (store.achievementsError) {
                  return (
                    <div className="flex flex-col items-center justify-center gap-3 py-8 text-center">
                      <p className="text-textMuted text-sm">{t('validation.connectionError')}</p>
                      <button
                        onClick={() => {
                          if (store.achievementsViewUserId) void openUserAchievements(store.achievementsViewUserId);
                          else void openMyAchievements();
                        }}
                        className="px-4 py-2 rounded-xl bg-surface/70 hover:bg-surfaceHover/80 text-white text-sm font-bold transition-colors active:scale-[0.98]"
                      >
                        {t('common.retry', 'повторить')}
                      </button>
                    </div>
                  );
                }
                return <p className="text-textMuted text-center py-8">{t('common.loading', 'загрузка...')}</p>;
              }
              const isOwnProfile = !store.achievementsViewUserId;
              const stats = data.stats || {};
              const unlocked = data.unlockedIds || [];

              const unlockedHiddenItems: AchievementDef[] = [];
              for (const id of unlocked) {
                const def = getAchievementDef(id);
                if (def && def.category === 'hidden') {
                  unlockedHiddenItems.push(def);
                }
              }

              const categoryOrder: Record<string, number> = { voice: 0, calls: 1, social: 2, hidden: 3 };

              const bandOf = (a: AchievementDef) =>
                a.hidden ? (unlocked.includes(a.id) ? 0 : 2) : 1;

              const knownItems = [...ACHIEVEMENTS, ...unlockedHiddenItems];

              const filtered = knownItems
                .sort((a, b) => {
                  const bandDiff = bandOf(a) - bandOf(b);
                  if (bandDiff !== 0) return bandDiff;

                  const aUnlocked = unlocked.includes(a.id) ? 1 : 0;
                  const bUnlocked = unlocked.includes(b.id) ? 1 : 0;
                  if (aUnlocked !== bUnlocked) return bUnlocked - aUnlocked;

                  const aProgress = Math.min((stats[a.statKey] ?? 0) / a.maxValue, 1);
                  const bProgress = Math.min((stats[b.statKey] ?? 0) / b.maxValue, 1);
                  if (aProgress > 0 && bProgress === 0) return -1;
                  if (aProgress === 0 && bProgress > 0) return 1;
                  if (aProgress > 0 && bProgress > 0) return bProgress - aProgress;

                  return (categoryOrder[a.category] ?? 99) - (categoryOrder[b.category] ?? 99);
                });

              const totalHidden = data.totalHiddenCount ?? 15;
              const lockedHiddenCount = isOwnProfile ? Math.max(0, totalHidden - unlockedHiddenItems.length) : 0;

              if (filtered.length === 0 && lockedHiddenCount === 0) return <p className="text-textMuted text-center py-8 font-medium">{t('achievements.empty', 'нет достижений')}</p>;

              return (
                <>
                  {filtered.map(a => {
                    const isUnlocked = unlocked.includes(a.id);
                    const statVal = stats[a.statKey] ?? 0;
                    const effectiveStatVal = isUnlocked ? Math.max(statVal, a.maxValue) : statVal;
                    const progress = getProgressPercent(effectiveStatVal, a.maxValue, a.unit);
                    return (
                      <div key={a.id} className={`p-4 rounded-xl border transition-colors ${isUnlocked ? 'bg-primary/10 border-primary/30' : 'glass-row border-transparent'}`}>
                        <div className="flex items-center gap-4">
                          <span className="text-3xl">{a.icon}</span>
                          <div className="flex-1 min-w-0">
                            <div className="flex items-center gap-2 mb-1">
                              <span className="font-bold text-white truncate">{t(`achievements.${a.id}.title`, a.title)}</span>
                              {a.hidden && (
                                <span className="text-[10px] font-bold bg-white/10 text-white/80 px-2 py-0.5 rounded-md shrink-0">{t('achievements.hiddenBadge', 'скрытое')}</span>
                              )}
                              {isUnlocked && <span className="text-[10px] font-bold bg-primary/20 text-primaryText px-2 py-0.5 rounded-md shrink-0">{t('achievements.unlocked', '✓ получено')}</span>}
                            </div>
                            <p className="text-textMuted text-sm truncate">{t(`achievements.${a.id}.description`, a.description)}</p>
                            <div className="mt-2 flex items-center gap-3">
                              <div className="flex-1 h-1.5 bg-black/30 rounded-full overflow-hidden">
                                <div className="h-full rounded-full transition-all duration-500" style={{ width: `${progress * 100}%`, backgroundColor: isUnlocked ? '#C81E70' : '#555' }} />
                              </div>
                              <span className="text-xs text-textMuted font-mono shrink-0">{formatProgress(effectiveStatVal, a.maxValue, a.unit)}</span>
                            </div>
                          </div>
                        </div>
                      </div>
                    );
                  })}
                  {Array.from({ length: lockedHiddenCount }).map((_, idx) => (
                    <div key={`locked_hidden_${idx}`} className="p-4 rounded-xl border transition-colors glass-row border-transparent">
                      <div className="flex items-center gap-4">
                        <span className="text-3xl blur-sm">❓</span>
                        <div className="flex-1 min-w-0">
                          <div className="flex items-center gap-2 mb-1">
                            <span className="font-bold text-white truncate">{t('achievements.hiddenTitle', 'скрытое достижение')}</span>
                            <span className="text-[10px] font-bold bg-white/10 text-white/80 px-2 py-0.5 rounded-md shrink-0">{t('achievements.hiddenBadge', 'скрытое')}</span>
                          </div>
                          <p className="text-textMuted text-sm truncate">{t('achievements.hiddenDesc', '???')}</p>
                        </div>
                      </div>
                    </div>
                  ))}
                </>
              );
            })()}
          </div>
          <div className="p-4 pt-0 text-center">
            <span className="text-xs text-textMuted">{t('achievements.summary', { unlocked: store.achievementsData?.unlockedIds?.length ?? 0, total: ACHIEVEMENTS.length + (store.achievementsData?.totalHiddenCount ?? 15), defaultValue: '{{unlocked}} / {{total}} получено' })}</span>
          </div>
        </div>
      )}

      {renderModal('update',
        <UpdateModal onClose={() => store.setModal('update', false)} />
      )}

      {createPortal(
        <Toast open={offlineToast != null}>
          <div className="bg-[#09090B]/85 backdrop-blur-2xl border border-danger/40 rounded-modal px-8 py-5 flex items-center gap-4">
            <div data-toast-icon className="w-10 h-10 rounded-full bg-danger/20 flex items-center justify-center shrink-0" style={{ willChange: 'transform' }}>
              {offlineToast === t('toasts.noAnswer', 'не отвечает') ? (
                <PhoneOff weight="bold" size={20} className="text-danger" />
              ) : (
                <UserCircleMinus weight="bold" size={20} className="text-danger" />
              )}
            </div>
            <div>
              <p className="text-white font-bold text-base leading-tight">{t('toasts.notification', 'уведомление')}</p>
              <p className="text-danger/90 font-medium text-sm mt-0.5">{offlineToast}</p>
            </div>
          </div>
        </Toast>,
        document.body
      )}

      {createPortal(
        <Toast open={store.systemToast != null}>
          <div className="bg-[#09090B]/85 backdrop-blur-2xl border border-warning/40 rounded-modal px-8 py-5 flex items-center gap-4">
            <div data-toast-icon className="w-10 h-10 rounded-full bg-warning/20 flex items-center justify-center shrink-0" style={{ willChange: 'transform' }}>
              <Info weight="bold" size={20} className="text-warning" />
            </div>
            <div>
              <p className="text-white font-bold text-base leading-tight">{t('toasts.notification', 'уведомление')}</p>
              <p className="text-warning/90 font-medium text-sm mt-0.5">{store.systemToast}</p>
            </div>
          </div>
        </Toast>,
        document.body
      )}

      {adminBlockToast && createPortal((() => {
        return (
          <div ref={adminBlockRef} className="fixed top-14 left-1/2 z-[1000000]" style={{ transform: 'translate(-50%, -110%)', opacity: 0, willChange: 'transform, opacity' }}>
            <div className="bg-[#09090B]/85 backdrop-blur-2xl border border-danger/50 rounded-modal px-8 py-6 flex items-center gap-5">
              <div className="w-12 h-12 rounded-2xl bg-danger/20 flex items-center justify-center shrink-0">
                <MicOff weight="bold" size={24} className="text-danger" />
              </div>
              <div className="min-w-0">
                <p className="text-white font-black text-lg tracking-tight leading-none mb-1">{t('toasts.accessRestricted', 'доступ ограничен')}</p>
                <p className="text-textMuted font-bold text-sm truncate opacity-90">{typeof adminBlockToast === 'string' && adminBlockToast !== '__hiding__' ? adminBlockToast : t('toasts.adminRestricted', 'администратор запретил это действие')}</p>
              </div>
            </div>
          </div>
        );
      })(), document.body)}

      {renderCropper()}

      {ctxMenuPresence.mounted && ctxMenuData && (
        <div
          ref={setContextMenuRef}
          className="fixed z-[999999] glass-sheet py-2 w-48 select-none"
          style={{ top: ctxMenuData.y, left: ctxMenuData.x, opacity: 0, transformOrigin: 'top left', willChange: 'transform, opacity' }}
          onClick={e => e.stopPropagation()}
          onContextMenu={e => e.stopPropagation()}
        >
          {ctxMenuData.type === 'channel' ? (
            <>
              {ctxMenuData.item.ownerId === store.currentUser?.id && (
                <button data-ctx-row onClick={() => { setEditChannelId(ctxMenuData.item.id); setEditChannelName(ctxMenuData.item.name); store.setModal('channelEdit', true); setContextMenu(null); }} className="w-full text-left px-4 py-2 text-white hover:bg-surfaceHover/80 flex items-center gap-3 font-medium"><Edit2 weight="bold" size={16} /> {t('contextMenu.rename', 'переименовать')}</button>
              )}
              <button data-ctx-row onClick={() => { signalRService.quitAccessChannel(ctxMenuData.item.id); setContextMenu(null); }} className="group w-full text-left px-4 py-2 text-danger hover:bg-surfaceHover/80 flex items-center gap-3 font-medium mt-1">
                <div className="transition-transform duration-200 group-hover:translate-x-1">
                  <LeaveIcon weight="bold" size={16} />
                </div>
                {t('contextMenu.leaveChannel', 'выйти из канала')}</button>
            </>
          ) : ctxMenuData.type === 'channelMember' ? (
            <>
              {ctxMenuData.item.id !== store.currentUser?.id && !store.voiceUsers.some(u => u.id === ctxMenuData.item.id) && store.currentChannelId === store.selectedChannelForMembers?.id && (
                <button data-ctx-row onClick={async () => {
                  if (sentInvites.has(ctxMenuData.item.id)) return;
                  const targetId = ctxMenuData.item.id;
                  if (!ctxMenuData.item.isOnline) {
                    setOfflineToast(t('profile.userOffline', 'пользователь не в сети'));
                    setTimeout(() => setOfflineToast(null), 3000);
                  } else if (store.selectedChannelForMembers) {
                    const channel = store.selectedChannelForMembers;
                    addSentInvite(targetId);
                    const sent = await signalRService.callToChannel(targetId, channel.id, channel.name);
                    if (!sent) removeSentInvite(targetId);
                  }
                  setContextMenu(null);
                }}
                  disabled={sentInvites.has(ctxMenuData.item.id)}
                  className={`w-full text-left px-4 py-2 flex items-center gap-3 font-medium ${sentInvites.has(ctxMenuData.item.id) ? 'text-success cursor-default animate-invite-pulse' : 'text-white hover:bg-surfaceHover/80'
                    }`}>
                  <Phone weight="bold" size={16} /> {sentInvites.has(ctxMenuData.item.id) ? t('contextMenu.inviting', 'зовём...') : t('contextMenu.invite', 'позвать в канал')}
                </button>
              )}
              {store.selectedChannelForMembers?.ownerId === store.currentUser?.id && ctxMenuData.item.id !== store.currentUser?.id && (
                <button data-ctx-row onClick={() => { store.setUserToKick(ctxMenuData.item); store.setModal('kickConfirm', true); setContextMenu(null); }} className={`w-full text-left px-4 py-2 text-danger hover:bg-surfaceHover/80 flex items-center gap-3 font-medium ${store.currentChannelId === store.selectedChannelForMembers?.id ? 'mt-1' : ''}`}><UserX weight="bold" size={16} /> {t('contextMenu.kick', 'исключить')}</button>
              )}
            </>
          ) : ctxMenuData.type === 'voiceUser' ? (
            <>
              <button data-ctx-row onClick={() => { setVolumeUser(ctxMenuData.item); setVolumeType('voice'); setVolumeUserValue(store.userVolumes[ctxMenuData.item.id] ?? 100); store.setModal('userVolume', true); setContextMenu(null); }} className="w-full text-left px-4 py-2 text-white hover:bg-surfaceHover/80 flex items-center gap-3 font-medium"><Volume2 weight="bold" size={16} /> {t('contextMenu.volume', 'громкость')}</button>
              <button data-ctx-row onClick={() => { store.setSelectedProfileUser(ctxMenuData.item, 'voiceUsers'); store.setModal('profile', true); setContextMenu(null); }} className="w-full text-left px-4 py-2 text-white hover:bg-surfaceHover/80 flex items-center gap-3 font-medium mt-1"><Settings weight="bold" size={16} /> {t('contextMenu.profile', 'профиль')}</button>
            </>
          ) : ctxMenuData.type === 'stream' ? (
            <>
              <button data-ctx-row onClick={() => { setVolumeUser(ctxMenuData.item); setVolumeType('stream'); setVolumeUserValue(store.streamVolumes[ctxMenuData.item.id] ?? 100); store.setModal('userVolume', true); setContextMenu(null); }} className="w-full text-left px-4 py-2 text-white hover:bg-surfaceHover/80 flex items-center gap-3 font-medium"><Volume2 weight="bold" size={16} /> {t('contextMenu.streamVolume', 'громкость трансляции')}</button>
            </>
          ) : (
            <>
              <button data-ctx-row onClick={() => { store.setSelectedProfileUser(ctxMenuData.item, 'friends'); store.setModal('profile', true); setContextMenu(null); }} className="w-full text-left px-4 py-2 text-white hover:bg-surfaceHover/80 flex items-center gap-3 font-medium"><Settings weight="bold" size={16} /> {t('contextMenu.profile', 'профиль')}</button>
              <button data-ctx-row onClick={async () => {
                const friend = ctxMenuData.item;
                setContextMenu(null);
                if (!friend.isOnline) {
                  setOfflineToast(t('profile.userOffline', 'пользователь не в сети'));
                  setTimeout(() => setOfflineToast(null), 3000);
                  return;
                }
                setCallView('full');
                const started = await signalRService.startCall(friend.id);
                if (!started) {
                  setOfflineToast(t('profile.userOffline', 'пользователь не в сети'));
                  setTimeout(() => setOfflineToast(null), 3000);
                  if (selectedChatFriend?.id === friend.id) setCallView('chat');
                }
              }} className="w-full text-left px-4 py-2 text-success hover:bg-surfaceHover/80 flex items-center gap-3 font-medium mt-1"><Phone weight="bold" size={16} /> {t('contextMenu.call', 'позвонить')}</button>
              <button data-ctx-row onClick={() => { signalRService.removeFriend(ctxMenuData.item.id); setContextMenu(null); }} className="w-full text-left px-4 py-2 text-danger hover:bg-surfaceHover/80 flex items-center gap-3 font-medium mt-1"><UserMinus weight="bold" size={16} /> {t('contextMenu.remove', 'удалить')}</button>
            </>
          )}
        </div>
      )}

      <RemoteControlPill />

      <ModalOverlay open={showBugReportModal}>
        <div className="glass-modal w-[420px] p-6">
          <div className="flex items-center justify-between mb-4">
            <h2 className="text-xl font-bold text-white">{t('bugReport.title')}</h2>
            <button
              type="button"
              onClick={() => setShowBugReportModal(false)}
              className="p-1.5 rounded-lg text-textMuted hover:text-white hover:bg-surface/70 transition-colors"
            >
              <X weight="bold" size={24} />
            </button>
          </div>
          <p className="text-sm text-textMuted mb-4">{t('bugReport.description')}</p>
          <textarea
            value={bugReportNote}
            onChange={(e) => setBugReportNote(e.target.value)}
            maxLength={500}
            rows={3}
            placeholder={t('bugReport.notePlaceholder')}
            className="w-full glass-field rounded-xl p-3 text-sm text-white placeholder:text-textMuted/60 outline-none focus:ring-2 focus:ring-primary resize-none mb-4"
          />
          {diagnosticsStatus && (
            <p className="text-xs text-primaryText mb-4">{diagnosticsStatus}</p>
          )}
          <div className="flex gap-3">
            <button
              type="button"
              onClick={() => { void handleSaveBugReportLogs(); }}
              className="flex-1 py-3 rounded-xl font-bold text-sm bg-surface/70 text-white hover:bg-surfaceHover/80 transition-colors active:scale-[0.98]"
            >
              {t('bugReport.saveLogs')}
            </button>
            <button
              type="button"
              disabled={isSendingBugReport}
              onClick={() => { void handleSendBugReportLogs(); }}
              className="flex-1 py-3 rounded-xl font-bold text-sm bg-primary/90 text-white hover:opacity-90 disabled:opacity-50 transition-opacity active:scale-[0.98]"
            >
              {isSendingBugReport ? t('bugReport.sending') : t('bugReport.sendLogs')}
            </button>
          </div>
        </div>
      </ModalOverlay>

      {showStreamPicker && (
        <div className="fixed inset-0 z-[100000] bg-black/70 backdrop-blur-md flex items-center justify-center p-3 pt-[3.75rem]">
          <StreamPicker
            onClose={() => setShowStreamPicker(false)}
            onSelect={handleStartStream}
          />
        </div>
      )}
    </>
  );
}
