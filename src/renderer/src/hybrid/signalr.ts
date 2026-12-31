import type { signalRService as OriginalService } from '../services/signalr';
import { inactiveSubscription, prototypeFacade, PrototypeOperationError } from './prototype';
import { AccountClient, type VoiceState } from './account-client';
import { invoke } from './platform';
import { useAppStore, type User } from '../store/useAppStore';
import { useSpeakingStore } from '../store/useSpeakingStore';
import i18n from '../i18n';
import { enableAudioPreferences, presentAudioSettings, resetAudioPreferences } from './audio-preferences';
import { audioClient } from './audio';
import { AchievementsClient, AchievementQueryCancelled, AchievementQueryFailed } from './achievement-client';
import { cacheNativeHiddenAchievement, presentHiddenAchievements } from './achievement-cache';
import type { AchievementsPayload } from '../achievements';
import { startStartupPresentation, type StartupPresentation } from './startup-presentation';
import { installNativeChat } from './chatPeer';
import { clearNativeLocalStream, confirmNativeCapture, stopNativeCapture } from './stream-adapter';
import callRingSound from '../assets/sounds/call.mp3';
import channelJoinSound from '../assets/sounds/join.mp3';
import channelLeaveSound from '../assets/sounds/leave.mp3';
import achievementSound from '../assets/sounds/achievement.mp3';

export type * from '../services/signalr';

let account: AccountClient | null = null;
let accountKind: 'fixture' | 'hybrid-native' | null = null;
let voiceUiRevision = 0;
let achievements: AchievementsClient | null = null;
let persistentFixture = false;
let startupRevision = 0;
let optimisticJoin: { revision: number; channelId: string; userId: string; switching: boolean } | null = null;
let optimisticCall: { revision: number; peerId: string; accepted: boolean } | null = null;
let latestNativeVoice: VoiceState | null = null;
let previousNativeVoice: VoiceState | null = null;
let trackedChannelMembers: { channelId: string; userIds: Set<string> } | null = null;
let suppressNextVoiceEndSfx = false;
let achievementToastTimers: ReturnType<typeof setTimeout>[] = [];
const sfxElements = new Map<string, HTMLAudioElement>();

function playSfx(src: string, volume = 0.5): void {
  if (typeof Audio !== 'function') return;
  try {
    let audio = sfxElements.get(src);
    if (!audio) {
      audio = new Audio(src);
      sfxElements.set(src, audio);
    }
    audio.volume = volume;
    audio.currentTime = 0;
    audio.play().catch(() => { });
  } catch { }
}

function stopSfx(src: string): void {
  const audio = sfxElements.get(src);
  if (audio) {
    audio.pause();
    audio.currentTime = 0;
  }
}

function playRingtone(volume = 0.3): void {
  const currentUser = useAppStore.getState().currentUser;
  if (currentUser?.isDeafened || currentUser?.isServerDeafened) return;
  const audio = sfxElements.get(callRingSound);
  if (audio && !audio.paused) return;
  stopRingtone();
  playSfx(callRingSound, volume);
  const newAudio = sfxElements.get(callRingSound);
  if (newAudio) newAudio.loop = true;
}

function stopRingtone(): void {
  stopSfx(callRingSound);
  const audio = sfxElements.get(callRingSound);
  if (audio) audio.loop = false;
}

function clearAchievementToastTimers(): void {
  for (const timer of achievementToastTimers) clearTimeout(timer);
  achievementToastTimers = [];
}

function stopAllSfx(): void {
  stopRingtone();
  sfxElements.forEach(audio => { audio.pause(); audio.currentTime = 0; });
  sfxElements.clear();
  clearAchievementToastTimers();
}

export function showNativeSystemToast(message: string): void {
  useAppStore.getState().setSystemToast(message);
  if (typeof setTimeout === 'function') {
    setTimeout(() => {
      const current = useAppStore.getState();
      if (current.systemToast === message) current.setSystemToast(null);
    }, 4000);
  }
}

function syncSpeaking(users: Iterable<Partial<Pick<User, 'id' | 'isSpeaking'>>>): void {
  const speakingStore = useSpeakingStore.getState();
  for (const user of users) {
    if (user?.id) speakingStore.setSpeaking(user.id, Boolean(user.isSpeaking));
  }
}

function clearSpeaking(): void {
  if (typeof useSpeakingStore.setState === 'function') {
    useSpeakingStore.setState({ speaking: {} });
    return;
  }
  const speakingStore = useSpeakingStore.getState();
  for (const userId of Object.keys(speakingStore.speaking ?? {})) {
    speakingStore.setSpeaking(userId, false);
  }
}

function stripUserFromChannels(map: Record<string, User[]> | undefined, userId: string): Record<string, User[]> {
  const next: Record<string, User[]> = {};
  for (const [channelId, users] of Object.entries(map ?? {})) {
    next[channelId] = users.filter(user => user.id !== userId);
  }
  return next;
}

function applyNativeVoiceState(voice: VoiceState): void {
  const store = useAppStore.getState();
  const changedChannel = previousNativeVoice?.channelId != null && previousNativeVoice.channelId !== voice.channelId;
  const peer = voice.users.find(user => user.id === voice.callId) ?? store.friends.find(user => user.id === voice.callId) ?? null;
  const caller = voice.incoming ? store.friends.find(user => user.id === voice.incoming!.id) : null;
  const ownerId = store.currentUser?.id;
  const localVoiceUser = ownerId ? voice.users.find(user => user.id === ownerId) : undefined;
  const nextChannelUsers = ownerId ? stripUserFromChannels(store.channelUsersMap, ownerId) : { ...(store.channelUsersMap ?? {}) };
  if (voice.channelId) {
    nextChannelUsers[voice.channelId] = voice.users;
  }
  const webrtcConnections: Record<string, boolean> = {};
  if (voice.channelId || voice.callId) {
    for (const peerState of voice.peers) {
      if (peerState.connection === 'connected') webrtcConnections[peerState.id] = true;
    }
  }
  useAppStore.setState({
    currentChannelId: voice.channelId, voiceUsers: voice.users, channelUsersMap: nextChannelUsers, currentCallUser: peer,
    webrtcConnections,
    currentUser: store.currentUser ? {
      ...store.currentUser,
      currentChannelId: voice.channelId,
      currentCallUserId: voice.callId,
      ...(changedChannel ? { isStreaming: false, streamQuality: undefined, allowRemoteControl: false } : {}),
      ...(localVoiceUser ? {
        isSpeaking: localVoiceUser.isSpeaking,
        isMuted: localVoiceUser.isMuted,
        isDeafened: localVoiceUser.isDeafened,
        isServerMuted: localVoiceUser.isServerMuted,
        isServerDeafened: localVoiceUser.isServerDeafened,
      } : {}),
    } : null,
    callStatus: voice.callId ? (voice.accepted ? 'connected' : 'calling') : 'idle',
    ...(changedChannel ? { activeStreamId: null, isStreamFullscreen: false, isStreamRemoteControlAllowed: false } : {}),
    incomingCall: voice.incoming ? { callerId: voice.incoming.id, callerName: voice.incoming.name,
      callerAvatarColor: caller?.avatarColor ?? '#C81E70', callerAvatarBase64: caller?.avatarBase64 ?? null } : null,
    modals: { ...store.modals, incomingCall: !!voice.incoming }
  });
  if (!voice.channelId && !voice.callId) {
    clearSpeaking();
  } else {
    const activeIds = new Set(voice.users.map(user => user.id));
    const speakingStore = useSpeakingStore.getState();
    for (const [id, active] of Object.entries(speakingStore.speaking ?? {})) {
      if (active && !activeIds.has(id)) speakingStore.setSpeaking(id, false);
    }
    syncSpeaking(voice.users);
  }
  const prevVoice = previousNativeVoice;
  previousNativeVoice = voice;
  const wasChannelId = prevVoice?.channelId ?? null;
  const nowChannelId = voice.channelId;
  const wasCallConnected = Boolean(prevVoice?.callId && prevVoice.accepted);
  const nowCallConnected = Boolean(voice.callId && voice.accepted);
  const wasIncoming = prevVoice?.incoming ?? null;
  const nowIncoming = voice.incoming;
  if (nowChannelId && nowChannelId !== wasChannelId) {
    trackedChannelMembers = {
      channelId: nowChannelId,
      userIds: new Set(voice.users.filter(user => user.id !== ownerId).map(user => user.id))
    };
    if (optimisticJoin?.channelId !== nowChannelId || optimisticJoin.revision !== voiceUiRevision) {
      playSfx(channelJoinSound, 0.3);
    }
  } else if (wasChannelId && !nowChannelId) {
    trackedChannelMembers = null;
    if (!suppressNextVoiceEndSfx) playSfx(channelLeaveSound, 0.3);
    suppressNextVoiceEndSfx = false;
  } else if (nowChannelId && (!trackedChannelMembers || trackedChannelMembers.channelId !== nowChannelId)) {
    trackedChannelMembers = {
      channelId: nowChannelId,
      userIds: new Set(voice.users.filter(user => user.id !== ownerId).map(user => user.id))
    };
  }
  if (nowCallConnected && !wasCallConnected) {
    stopRingtone();
    playSfx(channelJoinSound, 0.3);
  } else if (wasCallConnected && !voice.callId) {
    if (!nowIncoming) stopRingtone();
    if (!suppressNextVoiceEndSfx) playSfx(channelLeaveSound, 0.3);
    suppressNextVoiceEndSfx = false;
  } else if (prevVoice?.callId && !voice.callId) {
    if (!nowIncoming) stopRingtone();
  }
  if (nowIncoming && (!wasIncoming || wasIncoming.id !== nowIncoming.id)) {
    playRingtone(0.3);
  } else if (wasIncoming && !nowIncoming && !nowCallConnected) {
    if (voice.callId && !voice.accepted) playRingtone(0.1);
    else stopRingtone();
  } else if (voice.callId && !voice.accepted && !prevVoice?.callId) {
    playRingtone(0.1);
  }
}

export async function presentNativeAchievements(read: () => Promise<AchievementsPayload>, apply: (data: AchievementsPayload) => void): Promise<void> {
  const installed = achievements;
  useAppStore.getState().setAchievementsError?.(false);
  try {
    const data = await read();
    if (installed && achievements === installed) installed.commit(data, apply);
  } catch (error) {
    if (!(error instanceof AchievementQueryCancelled)) {
      if (installed && achievements === installed && useAppStore.getState().modals?.achievements) {
        useAppStore.getState().setAchievementsError?.(true);
      }
      if (!(error instanceof AchievementQueryFailed)) {
        await account?.achievementFailure(error);
      }
    }
  }
}

export function isAccountFixture(): boolean { return account !== null && accountKind === 'fixture'; }
export function isNativeAccount(): boolean { return account !== null; }
export function isPersistentAccountFixture(): boolean { return isAccountFixture() && persistentFixture; }
export function hasNativeStartup(): boolean { return account !== null && (persistentFixture || accountKind === 'hybrid-native'); }
function reportDiag(kind: string, code: string, detail: string): void {
  try {
    const invokeFn = (globalThis as { __TAURI__?: { core?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> } } }).__TAURI__?.core?.invoke;
    const maybe = invokeFn?.('record_frontend_diagnostic', { kind, code, detail: detail.slice(0, 220) });
    if (maybe && typeof (maybe as Promise<unknown>).catch === 'function') {
      void (maybe as Promise<unknown>).catch(() => undefined);
    }
  } catch {}
}

export function startNativeStartup(presentation: StartupPresentation): () => void {
  const installed = client();
  const revision = ++startupRevision;
  return startStartupPresentation(installed, {
    ...presentation,
    failed: (key, message) => {
      reportDiag('signalr', 'startup_failed', String(key));
      presentation.failed(key, message);
    },
    restored: (settings, joke) => presentation.restored(presentAudioSettings(settings), joke)
  }, () => account === installed && startupRevision === revision, accountKind === 'hybrid-native');
}
export function accountAudioContext(): { generation: number; owner: string } | null {
  return account?.audioContext() ?? null;
}

export function isNativeRelayOnly(): boolean { return account?.isRelayOnly() ?? true; }
export function getNativeRelayOnly(): Promise<boolean> { return client().getRelayOnly(); }
export function setNativeRelayOnly(enabled: boolean): Promise<boolean> { return client().setRelayOnly(enabled); }

export function subscribeNativeStreams(changed: () => void): () => void {
  const installed = client();
  const current = () => { if (account === installed) changed(); };
  const voice = installed.onStreamUpdate(current);
  const connection = installed.onConnectionUpdate(current);
  return () => { voice(); connection(); };
}

export function subscribeNativeRcChanges(changed: () => void): () => void {
  const installed = client();
  return installed.onRcUpdate(() => { if (account === installed) changed(); });
}

const client = (): AccountClient => {
  if (!account) throw new PrototypeOperationError();
  return account;
};

export function flushNativeAudioSettings(flush: () => void): void | Promise<void> {
  const installed = account;
  flush();
  if (installed) return Promise.all([installed.flushAudioSettings(), installed.flushPrivacy()]).then(() => undefined);
}

const leaveVoice = (): Promise<void> => {
  const installed = client();
  const revision = ++voiceUiRevision;
  const wasInChannel = Boolean(latestNativeVoice?.channelId ?? useAppStore.getState().currentChannelId);
  const wasConnectedCall = Boolean(latestNativeVoice?.callId && latestNativeVoice.accepted);
  stopRingtone();
  if (wasInChannel || wasConnectedCall) {
    suppressNextVoiceEndSfx = true;
    playSfx(channelLeaveSound, 0.3);
  }
  trackedChannelMembers = null;
  optimisticJoin = null;
  optimisticCall = null;
  applyNativeVoiceState({ channelId: null, callId: null, users: [], accepted: false, incoming: null, peers: [] });
  useAppStore.getState().setIsJoiningChannel(false);
  return installed.leaveVoice().finally(() => {
    suppressNextVoiceEndSfx = false;
    if (account === installed && revision === voiceUiRevision) useAppStore.getState().setIsJoiningChannel(false);
  });
};

export function setNativeUserState(muted: boolean, deafened: boolean): void {
  const installed = client();
  const owner = installed.audioContext();
  const native = audioClient();
  const current = () => {
    const latest = installed.audioContext();
    return account === installed && owner && latest?.generation === owner.generation && latest.owner === owner.owner;
  };
  void native.setUserState(muted, deafened).catch(async () => {
    if (!current()) return;
    showNativeSystemToast(i18n.t('validation.connectionError'));
    try {
      await leaveVoice();
      const state = await native.getUserState();
      if (current() && useAppStore.getState().currentUser?.id === owner!.owner) {
        useAppStore.getState().updateUserStatus(owner!.owner, { isMuted: state.muted, isDeafened: state.deafened });
      }
    } catch {
      if (!current()) return;
      await installed.signOut().catch(() => undefined);
      if (account === installed && !installed.audioContext() && useAppStore.getState().currentUser?.id === owner!.owner) useAppStore.getState().logout();
    }
  });
}

export function installAccountFixture({ persistent = false }: { persistent?: boolean } = {}): () => void {
  return installAccount(persistent, 'fixture');
}

export function installNativeAccount(): () => void {
  return installAccount(true, 'hybrid-native');
}

function installAccount(persistent: boolean, kind: 'fixture' | 'hybrid-native'): () => void {
  if (account) throw new Error('account-fixture-already-installed');
  enableAudioPreferences(true);
  const installed = new AccountClient(invoke, data => {
    const store = useAppStore.getState();
    const selected = store.selectedProfileUser;
    let currentUser = data.user;
    let channelUsers = data.channelUsers;
    let voiceUsersUpdate: { voiceUsers: User[] } | Record<string, never> =
      store.currentChannelId && data.channelUsers[store.currentChannelId]
        ? { voiceUsers: data.channelUsers[store.currentChannelId] }
        : {};
    if (optimisticJoin && optimisticJoin.revision === voiceUiRevision && data.user.id === optimisticJoin.userId) {
      channelUsers = stripUserFromChannels(data.channelUsers, data.user.id);
      currentUser = {
        ...data.user,
        currentChannelId: optimisticJoin.channelId,
        currentCallUserId: null,
        isSpeaking: store.currentUser?.isSpeaking ?? data.user.isSpeaking,
        ...(optimisticJoin.switching ? { isStreaming: false, streamQuality: undefined, allowRemoteControl: false } : {}),
      };
      const target = channelUsers[optimisticJoin.channelId] || [];
      channelUsers[optimisticJoin.channelId] = [...target, currentUser];
      voiceUsersUpdate = { voiceUsers: channelUsers[optimisticJoin.channelId] };
    }
    useAppStore.setState({
      currentUser, channels: data.channels, friends: data.friends,
      friendRequests: data.requests, channelInvites: data.invites, channelUsersMap: channelUsers,
      ...voiceUsersUpdate,
      ...(selected?.id === currentUser.id ? { selectedProfileUser: currentUser } : {})
    });
    const latestStore = useAppStore.getState();
    if (latestStore.incomingChannelInvite && !data.channels.some(channel => channel.id === latestStore.incomingChannelInvite!.channelId)) {
      latestStore.setIncomingChannelInvite(null);
      latestStore.setModal('incomingChannelInvite', false);
      stopRingtone();
    }
    const activeChannelId = latestNativeVoice?.channelId ?? null;
    if (!activeChannelId) {
      trackedChannelMembers = null;
    } else if (!optimisticJoin || optimisticJoin.revision !== voiceUiRevision) {
      const members = data.channelUsers[activeChannelId] ?? [];
      if (members.some(member => member.id === data.user.id)) {
        const nextPeerIds = new Set(members.filter(member => member.id !== data.user.id).map(member => member.id));
        if (trackedChannelMembers && trackedChannelMembers.channelId === activeChannelId) {
          let peerJoined = false;
          let peerLeft = false;
          for (const peerId of nextPeerIds) {
            if (!trackedChannelMembers.userIds.has(peerId)) { peerJoined = true; break; }
          }
          for (const peerId of trackedChannelMembers.userIds) {
            if (!nextPeerIds.has(peerId)) { peerLeft = true; break; }
          }
          if (peerJoined) playSfx(channelJoinSound, 0.3);
          if (peerLeft) playSfx(channelLeaveSound, 0.3);
        }
        trackedChannelMembers = { channelId: activeChannelId, userIds: nextPeerIds };
      }
    }
    syncSpeaking(data.friends);
    for (const members of Object.values(channelUsers)) syncSpeaking(members);
    if (data.callUser) syncSpeaking([data.callUser]);
    syncSpeaking([currentUser]);
  }, error => i18n.t(error.key, { minutes: error.minutes ?? 1 }), error => {
    showNativeSystemToast(i18n.t(error.key, { minutes: error.minutes ?? 1 }));
  }, voice => {
    latestNativeVoice = voice;
    if (optimisticCall && optimisticCall.revision === voiceUiRevision && voice.callId !== optimisticCall.peerId) return;
    if (optimisticJoin && optimisticJoin.revision === voiceUiRevision && voice.channelId !== optimisticJoin.channelId) return;
    const confirmed = optimisticJoin;
    applyNativeVoiceState(voice);
    if (optimisticJoin === confirmed && confirmed?.channelId === voice.channelId) optimisticJoin = null;
  }, status => {
    useAppStore.getState().updateUserStatus(status.id, status);
    syncSpeaking([status]);
  });
  account = installed;
  accountKind = kind;
  persistentFixture = persistent;
  const uninstallChat = installNativeChat(installed);
  const achievementClient = new AchievementsClient(
    request => installed.achievementRequest(request), () => account === installed ? installed.audioContext() : null,
    (userId, owner) => {
      const store = useAppStore.getState();
      return store.currentUser?.id === owner && store.modals.achievements && store.achievementsViewUserId === userId;
    }, presentHiddenAchievements, error => installed.achievementFailure(error),
  );
  achievements = achievementClient;
  const unsubscribeProposals = installed.onAchievementProposal((context, proposal) => achievementClient.proposal(context, proposal));
  const unsubscribeChannelCalls = installed.onIncomingChannelCall(invite => {
    if (account !== installed) return;
    const store = useAppStore.getState();
    store.setIncomingChannelInvite(invite);
    store.setModal('incomingChannelInvite', true);
    playRingtone(0.3);
  });
  const unsubscribeAchievementsUnlocked = installed.onAchievementUnlocked(({ id, hiddenDef }) => {
    if (account !== installed) return;
    if (hiddenDef) cacheNativeHiddenAchievement(hiddenDef);
    clearAchievementToastTimers();
    const store = useAppStore.getState();
    store.setAchievementToast(id);
    achievementToastTimers.push(
      setTimeout(() => {
        if (account === installed && useAppStore.getState().achievementToast === id) {
          useAppStore.getState().setAchievementToast('__hiding__' + id);
        }
      }, 4500),
      setTimeout(() => {
        if (account === installed && useAppStore.getState().achievementToast === '__hiding__' + id) {
          useAppStore.getState().setAchievementToast(null);
        }
      }, 5000)
    );
    playSfx(achievementSound, 0.4);
  });
  const unsubscribeStore = useAppStore.subscribe(() => achievementClient.observe());
  const unsubscribeConnection = installed.onConnectionUpdate(connected => {
    achievementClient.observe();
    if (connected || account !== installed) return;
    stopRingtone();
    if (optimisticJoin || optimisticCall) {
      optimisticJoin = null;
      optimisticCall = null;
      voiceUiRevision++;
      applyNativeVoiceState(latestNativeVoice ?? { channelId: null, callId: null, users: [], accepted: false, incoming: null, peers: [] });
      useAppStore.getState().setIsJoiningChannel(false);
    }
  });
  const unsubscribeForceLogout = installed.onForceLogout(() => {
    if (account === installed) {
      previousNativeVoice = null;
      optimisticCall = null;
      trackedChannelMembers = null;
      suppressNextVoiceEndSfx = false;
      stopAllSfx();
    }
  });
  return () => {
    startupRevision++;
    voiceUiRevision++;
    optimisticJoin = null;
    optimisticCall = null;
    latestNativeVoice = null;
    previousNativeVoice = null;
    trackedChannelMembers = null;
    suppressNextVoiceEndSfx = false;
    stopAllSfx();
    clearSpeaking();
    unsubscribeProposals();
    unsubscribeChannelCalls();
    unsubscribeAchievementsUnlocked();
    unsubscribeStore();
    unsubscribeConnection();
    unsubscribeForceLogout();
    achievementClient.dispose();
    uninstallChat();
    if (achievements === achievementClient) achievements = null;
    installed.dispose();
    enableAudioPreferences(false);
    if (account === installed) { account = null; accountKind = null; persistentFixture = false; }
  };
}

export const signalRService: Pick<typeof OriginalService, keyof typeof OriginalService> = prototypeFacade<Pick<typeof OriginalService, keyof typeof OriginalService>>({
  get isClientRejected() { return account?.isClientRejected ?? false; },
  get lastConnectionError() { return account?.lastConnectionError ?? null; },
  get lastAuthThrottleMessage() { return account?.lastAuthThrottleMessage ?? null; },
  get lastRegisterError() { return account?.lastRegisterError ?? null; },
  connect: () => client().connect(),
  checkUserExists: username => client().checkUserExists(username),
  login: (username, password) => client().login(username, password),
  register: (...args) => client().register(...args),
  getRegistrationCaptcha: () => client().getRegistrationCaptcha(),
  signOut: () => {
    startupRevision++;
    voiceUiRevision++;
    optimisticJoin = null;
    optimisticCall = null;
    latestNativeVoice = null;
    previousNativeVoice = null;
    trackedChannelMembers = null;
    suppressNextVoiceEndSfx = false;
    stopAllSfx();
    useAppStore.setState({ webrtcConnections: {} });
    clearSpeaking();
    achievements?.close();
    return client().signOut().finally(resetAudioPreferences);
  },
  getJokeOfTheDay: () => client().getJokeOfTheDay(),
  getMyAchievements: () => achievements ? achievements.read(null) : Promise.reject(new PrototypeOperationError()),
  getUserAchievements: id => achievements ? achievements.read(id) : Promise.reject(new PrototypeOperationError()),
  getUserByUsername: username => client().getUserByUsername(username),
  loadData: () => client().rosterAction({ kind: 'refresh' }).then(() => undefined),
  createChannel: name => client().rosterAction({ kind: 'create-channel', name }).then(() => undefined),
  updateChannel: (id, name) => client().rosterAction({ kind: 'rename-channel', id, name }).then(() => undefined),
  quitAccessChannel: id => client().rosterAction({ kind: 'quit-channel', id }).then(() => undefined),
  sendFriendRequest: username => client().rosterAction({ kind: 'send-friend-request', username }),
  acceptFriendRequest: id => client().rosterAction({ kind: 'respond-friend', id, accept: true }).then(() => undefined),
  declineFriendRequest: id => client().rosterAction({ kind: 'respond-friend', id, accept: false }).then(() => undefined),
  removeFriend: id => client().rosterAction({ kind: 'remove-friend', id }).then(() => undefined),
  acceptChannelInvite: id => client().rosterAction({ kind: 'accept-invite', id }),
  declineChannelInvite: id => client().rosterAction({ kind: 'decline-invite', id }),
  getChannelMembersList: id => client().getChannelMembersList(id),
  kickFromChannel: async (id, target) => {
    const installed = client();
    const owner = useAppStore.getState().currentUser?.id;
    if (!await installed.rosterAction({ kind: 'kick', id, target })) return;
    const members = await installed.getChannelMembersList(id);
    const store = useAppStore.getState();
    if (!members || account !== installed || !installed.isSessionReady() || store.currentUser?.id !== owner) return;
    store.setChannelMembersCache(id, members);
    if (store.selectedChannelForMembers?.id === id) store.setChannelMembers(members);
  },
  sendChannelInvite: (target, id) => client().rosterAction({ kind: 'channel-invite', id, target, call: false }),
  callToChannel: (target, id) => client().rosterAction({ kind: 'channel-invite', id, target, call: true }),
  updateProfile: async (displayName, avatar, color, about = '') => {
    const installed = client();
    if (!await installed.profileAction({ kind: 'update-profile', displayName, avatar, color, about }) && installed.isSessionReady()) {
      await installed.rosterAction({ kind: 'refresh' });
    }
  },
  setShowLastOnline: async show => {
    const installed = client();
    if (!await installed.profileAction({ kind: 'show-last-online', show }) && installed.isSessionReady()) {
      await installed.rosterAction({ kind: 'refresh' });
    }
  },
  changePassword: password => client().profileAction({ kind: 'change-password', password }),
  deleteAccount: () => client().profileAction({ kind: 'delete-account' }),
  joinChannel: async id => {
    const installed = client();
    const initial = useAppStore.getState();
    if (initial.isJoiningChannel || !installed.isSessionReady()) return 'network';
    const initialUser = initial.currentUser;
    if (!initialUser) return 'network';
    const previousChannelId = initial.currentChannelId;
    const switching = Boolean(previousChannelId && previousChannelId !== id);
    const store = useAppStore.getState();
    if (store.isJoiningChannel || account !== installed || !installed.isSessionReady()) return 'network';
    const currentUser = store.currentUser;
    if (!currentUser || store.currentChannelId !== previousChannelId) return 'network';
    if (previousChannelId && previousChannelId !== id) {
      playSfx(channelLeaveSound, 0.3);
    }
    const revision = ++voiceUiRevision;
    const previousChannelUsersMap = store.channelUsersMap;
    optimisticJoin = { revision, channelId: id, userId: currentUser.id, switching };
    const optimisticUser: User = { ...currentUser, currentChannelId: id, currentCallUserId: null, isSpeaking: false,
      ...(switching ? { isStreaming: false, streamQuality: undefined, allowRemoteControl: false } : {}) };
    if (switching) clearNativeLocalStream();
    const nextMap = stripUserFromChannels(previousChannelUsersMap, currentUser.id);
    nextMap[id] = [...(nextMap[id] || []), optimisticUser];
    useAppStore.setState({
      currentChannelId: id,
      voiceUsers: nextMap[id],
      channelUsersMap: nextMap,
      webrtcConnections: {},
      currentUser: optimisticUser,
      currentCallUser: null,
      callStatus: 'idle',
      isJoiningChannel: true,
      ...(switching ? { activeStreamId: null, isStreamFullscreen: false, isStreamRemoteControlAllowed: false } : {})
    });
    if (previousChannelId !== id) playSfx(channelJoinSound, 0.3);
    try {
      const result = await installed.voiceAction({ kind: 'join', id });
      if (optimisticJoin?.revision === revision) optimisticJoin = null;
      if (account !== installed || revision !== voiceUiRevision) return 'network';
      if (result.kind !== 'joined') {
        reportDiag('voice', 'join_channel_failed', result.kind === 'rejected' ? `reason=${result.reason}` : result.kind);
        applyNativeVoiceState(latestNativeVoice ?? { channelId: null, callId: null, users: [], accepted: false, incoming: null, peers: [] });
      }
      return result.kind === 'joined' ? 'ok' : result.kind === 'rejected' && result.reason === 'microphone' ? 'mic_failed'
        : result.kind === 'rejected' && result.reason === 'full' ? 'full' : 'network';
    } finally {
      if (optimisticJoin?.revision === revision) optimisticJoin = null;
      if (account === installed && revision === voiceUiRevision) useAppStore.getState().setIsJoiningChannel(false);
    }
  },
  leaveChannel: leaveVoice,
  switchChannel: id => signalRService.joinChannel(id),
  startCall: async id => {
    const installed = client();
    if (!installed.isSessionReady()) return false;
    const store = useAppStore.getState();
    const peer = store.friends.find(user => user.id === id)
      ?? (store.selectedProfileUser?.id === id ? store.selectedProfileUser : null);
    const revision = ++voiceUiRevision;
    optimisticCall = { revision, peerId: id, accepted: false };
    store.closeProfileOnly();
    useAppStore.setState({
      currentChannelId: null,
      voiceUsers: [],
      webrtcConnections: {},
      currentCallUser: peer,
      callStatus: 'calling'
    });
    playRingtone(0.1);
    try {
      const result = await installed.voiceAction({ kind: 'call', id });
      if (optimisticCall?.revision === revision) optimisticCall = null;
      if (result.kind !== 'calling') {
        reportDiag('voice', 'call_failed', result.kind === 'rejected' ? `reason=${result.reason}` : result.kind);
        stopRingtone();
        if (revision === voiceUiRevision) {
          applyNativeVoiceState(latestNativeVoice ?? { channelId: null, callId: null, users: [], accepted: false, incoming: null, peers: [] });
        }
      }
      return result.kind === 'calling';
    } catch (error) {
      reportDiag('voice', 'call_failed', error instanceof Error ? `${error.name}: ${error.message}` : 'exception');
      if (optimisticCall?.revision === revision) optimisticCall = null;
      if (revision === voiceUiRevision) {
        stopRingtone();
        applyNativeVoiceState(latestNativeVoice ?? { channelId: null, callId: null, users: [], accepted: false, incoming: null, peers: [] });
      }
      throw error;
    }
  },
  acceptCall: async id => {
    const installed = client();
    const store = useAppStore.getState();
    if (optimisticCall?.peerId === id && optimisticCall.accepted) return undefined;
    stopRingtone();
    const revision = ++voiceUiRevision;
    optimisticCall = { revision, peerId: id, accepted: true };
    const incoming = store.incomingCall?.callerId === id ? store.incomingCall : null;
    const peer: User | null = store.friends.find(user => user.id === id)
      ?? (incoming ? {
        id,
        username: '',
        displayName: incoming.callerName,
        avatarBase64: incoming.callerAvatarBase64 ?? null,
        avatarColor: incoming.callerAvatarColor || '#C81E70',
        isOnline: true,
        isMuted: false,
        isDeafened: false,
        isSpeaking: false
      } : null);
    useAppStore.setState({
      currentChannelId: null,
      voiceUsers: [],
      webrtcConnections: {},
      currentCallUser: peer,
      callStatus: 'connected',
      incomingCall: null,
      modals: { ...store.modals, incomingCall: false }
    });
    try {
      const result = await installed.voiceAction({ kind: 'answer', id, accept: true });
      if (optimisticCall?.revision === revision) optimisticCall = null;
      if (result.kind === 'rejected') {
        stopRingtone();
        if (revision === voiceUiRevision) {
          applyNativeVoiceState(latestNativeVoice ?? { channelId: null, callId: null, users: [], accepted: false, incoming: null, peers: [] });
        }
      }
    } catch (error) {
      if (optimisticCall?.revision === revision) optimisticCall = null;
      if (revision === voiceUiRevision) {
        stopRingtone();
        applyNativeVoiceState(latestNativeVoice ?? { channelId: null, callId: null, users: [], accepted: false, incoming: null, peers: [] });
      }
      throw error;
    }
  },
  declineCall: id => client().voiceAction({ kind: 'answer', id, accept: false }).then(() => {
    if (latestNativeVoice?.callId && !latestNativeVoice.accepted) playRingtone(0.1);
    else stopRingtone();
  }),
  endCall: leaveVoice,
  toggleState: setNativeUserState,
  startStream: quality => confirmNativeCapture(quality),
  stopStream: () => stopNativeCapture(),
  loadAudioSettings: () => client().loadAudioSettings().then(presentAudioSettings),
  saveAudioSettings: settings => client().saveAudioSettings(settings).catch(error => {
    if (error instanceof Error && (
      error.message === 'account-settings-cancelled'
      || error.message === 'account-settings-unavailable'
      || error.message === 'account-settings-save-failed'
    )) return;
    showNativeSystemToast(i18n.t('common.error'));
  }),
  isConnected: () => account?.isConnected() ?? false,
  isSessionReady: () => account?.isSessionReady() ?? false,
  onConnectionUpdate: callback => account?.onConnectionUpdate(callback) ?? inactiveSubscription(),
  getPing: () => account?.getPing() ?? -1,
  getPingStats: () => account?.getPingStats() ?? { ping: -1, jitter: 0, loss: 0, missed: 0 },
  onPingUpdate: callback => account?.onPingUpdate(callback) ?? inactiveSubscription(),
  onForceLogout: callback => account?.onForceLogout(callback) ?? inactiveSubscription(),
  stopRingtone: () => stopRingtone()
});
