import type { User, VoiceChannel, ChannelInvite } from '../store/useAppStore';
import type { HiddenAchievementPayload } from '../achievements';
import type { AudioSettingsPayload, PingStats } from '../services/signalr';
import { decodeAchievementProposal, decodeAchievementUnlocked, type AchievementContext, type AchievementProposal } from './achievement-client';
import type { ChatContext } from './chat-client';

export interface AccountSnapshot {
  user: User;
  channels: VoiceChannel[];
  friends: User[];
  requests: User[];
  invites: ChannelInvite[];
  joke: string;
  channelUsers: Record<string, User[]>;
  callUser: User | null;
}

interface AccountError {
  code: string;
  key: string;
  minutes?: number | null;
}

type Invoke = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;
type LoginResult = 'ok' | 'invalid' | 'network' | 'throttled';
export type ResumeResult = 'empty' | 'restored' | 'network';
type ObjectValue = Record<string, unknown>;

export type RosterAction =
  | { kind: 'refresh' }
  | { kind: 'lookup-user' | 'send-friend-request'; username: string }
  | { kind: 'create-channel'; name: string }
  | { kind: 'rename-channel'; id: string; name: string }
  | { kind: 'quit-channel' | 'remove-friend' | 'accept-invite' | 'decline-invite' | 'members'; id: string }
  | { kind: 'kick'; id: string; target: string }
  | { kind: 'channel-invite'; id: string; target: string; call: boolean }
  | { kind: 'respond-friend'; id: string; accept: boolean };

export type ProfileAction =
  | { kind: 'update-profile'; displayName: string; avatar: string | null; color: string; about: string }
  | { kind: 'show-last-online'; show: boolean }
  | { kind: 'change-password'; password: string }
  | { kind: 'delete-account' };

export interface PrivacyPreferences {
  relayOnly: boolean;
  appliesTo: 'next-voice-session';
}

export type VoiceAction = { kind: 'join'; id: string } | { kind: 'call'; id: string } | { kind: 'answer'; id: string; accept: boolean };
export type VoiceResult = { kind: 'joined'; id: string; users: User[] } | { kind: 'calling'; id: string }
  | { kind: 'declined' } | { kind: 'rejected'; reason: 'microphone' | 'full' | 'network' };
export type PeerConnection = 'new' | 'connecting' | 'connected' | 'disconnected' | 'failed' | 'closed';
export interface VoicePeer { id: string; connection: PeerConnection }
export interface VoiceState {
  channelId: string | null;
  callId: string | null;
  users: User[];
  accepted: boolean;
  incoming: { id: string; name: string } | null;
  peers: VoicePeer[];
}

const invalid = () => new Error('account-protocol-invalid');
const object = (value: unknown): ObjectValue => {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw invalid();
  return value as ObjectValue;
};
const text = (value: unknown): string => {
  if (typeof value !== 'string') throw invalid();
  return value;
};
const flag = (value: unknown): boolean => {
  if (typeof value !== 'boolean') throw invalid();
  return value;
};
const optionalText = (value: unknown): string | undefined => value == null ? undefined : text(value);
const list = <T>(value: unknown, decode: (value: unknown) => T): T[] => {
  if (!Array.isArray(value) || value.length > 4096) throw invalid();
  return value.map(decode);
};

function user(value: unknown): User {
  const item = object(value);
  const id = text(item.id);
  if (!id) throw invalid();
  return {
    id, username: text(item.username), displayName: text(item.displayName),
    avatarBase64: optionalText(item.avatarBase64) ?? null, avatarHash: optionalText(item.avatarHash), avatarColor: text(item.avatarColor),
    aboutMe: optionalText(item.aboutMe), isOnline: flag(item.isOnline),
    isMuted: flag(item.isMuted), isDeafened: flag(item.isDeafened),
    isServerMuted: flag(item.isServerMuted), isServerDeafened: flag(item.isServerDeafened),
    isSpeaking: flag(item.isSpeaking), currentChannelId: optionalText(item.currentChannelId) ?? null,
    currentCallUserId: optionalText(item.currentCallUserId) ?? null, lastOnline: optionalText(item.lastOnline),
    showLastOnline: item.showLastOnline == null ? undefined : flag(item.showLastOnline),
    isStreaming: flag(item.isStreaming), streamQuality: optionalText(item.streamQuality),
    allowRemoteControl: flag(item.allowRemoteControl),
    friendRequestsReceived: item.friendRequestsReceived == null ? [] : list(item.friendRequestsReceived, text)
  };
}

function userStatus(value: unknown): Pick<User, 'id' | 'isOnline' | 'isMuted' | 'isDeafened' | 'isServerMuted' | 'isServerDeafened' | 'isSpeaking' | 'currentChannelId' | 'currentCallUserId' | 'lastOnline' | 'isStreaming' | 'streamQuality' | 'allowRemoteControl'> {
  const item = object(value);
  const id = text(item.id);
  if (!id || id.length > 4096 || /[\u0000-\u001f\u007f]/.test(id)) throw invalid();
  return { id, isOnline: flag(item.isOnline), isMuted: flag(item.isMuted), isDeafened: flag(item.isDeafened),
    isServerMuted: flag(item.isServerMuted), isServerDeafened: flag(item.isServerDeafened), isSpeaking: flag(item.isSpeaking),
    currentChannelId: optionalText(item.currentChannelId) ?? null, currentCallUserId: optionalText(item.currentCallUserId) ?? null,
    lastOnline: optionalText(item.lastOnline), isStreaming: flag(item.isStreaming), streamQuality: optionalText(item.streamQuality),
    allowRemoteControl: flag(item.allowRemoteControl) };
}

function snapshot(value: unknown): AccountSnapshot {
  const data = object(value);
  const channels = list(data.channels, value => {
    const item = object(value);
    if (item.maxUsers != null && (typeof item.maxUsers !== 'number' || !Number.isSafeInteger(item.maxUsers) || item.maxUsers < 0)) throw invalid();
    return { id: text(item.id), name: text(item.name), ownerId: text(item.ownerId), maxUsers: item.maxUsers == null ? undefined : item.maxUsers as number, createdAt: optionalText(item.createdAt) };
  });
  const channelUsers = Object.create(null) as Record<string, User[]>;
  const entries = Object.entries(object(data.channelUsers));
  if (entries.length > 4096) throw invalid();
  for (const [id, users] of entries) channelUsers[id] = list(users, user);
  return {
    user: user(data.user), channels, friends: list(data.friends, user), requests: list(data.requests, user),
    invites: list(data.invites, value => {
      const item = object(value);
      return { senderId: text(item.senderId), senderName: text(item.senderName), channelId: text(item.channelId), channelName: text(item.channelName) };
    }),
    joke: text(data.joke), channelUsers, callUser: data.callUser == null ? null : user(data.callUser)
  };
}

function voicePeer(value: unknown): VoicePeer {
  const item = object(value);
  const id = text(item.id);
  const connection = text(item.connection);
  if (!id || id.length > 4096 || /[\u0000-\u001f\u007f]/.test(id)
    || !['new', 'connecting', 'connected', 'disconnected', 'failed', 'closed'].includes(connection)) throw invalid();
  return { id, connection: connection as PeerConnection };
}

function voiceState(value: unknown): VoiceState {
  const item = object(value);
  const id = (value: unknown): string => {
    const id = text(value);
    if (!id || id.length > 4096 || /[\u0000-\u001f\u007f]/.test(id)) throw invalid();
    return id;
  };
  const channelId = item.channelId == null ? null : id(item.channelId);
  const callId = item.callId == null ? null : id(item.callId);
  const accepted = flag(item.accepted);
  const users = list(item.users, user);
  const peers = item.peers == null ? [] : list(item.peers, voicePeer);
  if (peers.length > 128 || new Set(peers.map(peer => peer.id)).size !== peers.length
    || (!channelId && !callId && peers.length) || (callId && peers.some(peer => peer.id !== callId))) throw invalid();
  if ((channelId && callId) || (accepted && !callId) || new Set(users.map(user => user.id)).size !== users.length) throw invalid();
  const caller = item.incoming == null ? null : object(item.incoming);
  const incoming = caller ? { id: id(caller.id), name: text(caller.name) } : null;
  if (incoming && incoming.name.length > 4096) throw invalid();
  return { channelId, callId, users, accepted, incoming, peers };
}

function voiceResult(value: unknown, action: VoiceAction): VoiceResult {
  const item = object(value);
  if (item.kind === 'rejected' && ['microphone', 'full', 'network'].includes(text(item.reason))) return { kind: 'rejected', reason: item.reason as 'microphone' | 'full' | 'network' };
  if (action.kind === 'join' && item.kind === 'joined' && item.id === action.id) {
    const users = list(item.users, user);
    if (new Set(users.map(user => user.id)).size !== users.length) throw invalid();
    return { kind: 'joined', id: action.id, users };
  }
  if (action.kind !== 'join' && item.kind === 'calling' && item.id === action.id && (action.kind === 'call' || action.accept)) return { kind: 'calling', id: action.id };
  if (action.kind === 'answer' && !action.accept && item.kind === 'declined') return { kind: 'declined' };
  throw invalid();
}

function errorInfo(value: unknown): AccountError {
  if (value instanceof Error) return { code: 'protocol', key: 'validation.connectionError' };
  const item = object(value);
  if (item.minutes != null && (typeof item.minutes !== 'number' || !Number.isSafeInteger(item.minutes) || item.minutes < 0 || item.minutes > 10080)) throw invalid();
  return { code: text(item.code), key: text(item.key), minutes: item.minutes as number | null | undefined };
}

export function decodeAudioSettings(value: unknown): AudioSettingsPayload {
  const item = object(value);
  const number = (value: unknown, min: number, max: number): number => {
    if (typeof value !== 'number' || !Number.isFinite(value)) throw invalid();
    return Math.max(min, Math.min(max, value));
  };
  const device = (value: unknown): string => {
    const id = text(value);
    if (!id || id.length > 4096) throw invalid();
    return id;
  };
  const settings: AudioSettingsPayload = {
    inputVolume: number(item.inputVolume, 0, 200), outputVolume: number(item.outputVolume, 0, 200),
    selectedInput: device(item.selectedInput), selectedOutput: device(item.selectedOutput),
    noiseSuppression: flag(item.noiseSuppression)
  };
  for (const key of ['speechAnalyzer', 'echoCancellation', 'ultraLowLatency'] as const) {
    if (item[key] != null) settings[key] = flag(item[key]);
  }
  if (item.language != null) {
    if (!['ru', 'en'].includes(text(item.language))) throw invalid();
    settings.language = text(item.language);
  }
  if (item.micThresholdMode != null) {
    if (item.micThresholdMode !== 'auto' && item.micThresholdMode !== 'manual') throw invalid();
    settings.micThresholdMode = item.micThresholdMode;
  }
  if (item.smartNoiseModel != null) {
    if (item.smartNoiseModel !== 'rnnoise' && item.smartNoiseModel !== 'deepfilter') throw invalid();
    settings.smartNoiseModel = item.smartNoiseModel;
  }
  if (item.manualThresholdValue != null) {
    const threshold = number(item.manualThresholdValue, -60, 200);
    settings.manualThresholdValue = threshold >= 0 ? -42 : Math.min(-12, threshold);
  }
  if (item.suppressionStrength != null) settings.suppressionStrength = Math.round(number(item.suppressionStrength, 5, 30));
  if (item.userVolumes != null) {
    const entries = Object.entries(object(item.userVolumes));
    if (entries.length > 4096) throw invalid();
    settings.userVolumes = Object.create(null) as Record<string, number>;
    for (const [id, volume] of entries) settings.userVolumes[device(id)] = number(volume, 0, 200);
  }
  return settings;
}

const MAX_LANE_QUEUE = 64;
const MAX_BUSY_RETRIES = 16;
const LANE_BYPASS_KINDS = new Set([
  'leave-voice',
  'cancel-file',
  'close-achievements',
  'acknowledge-achievements',
  'discard-dropped-files'
]);

const isBusyError = (value: unknown): boolean =>
  Boolean(value && typeof value === 'object' && !Array.isArray(value) && (value as Partial<AccountError>).code === 'busy');

export class AccountClient {
  private epoch = 0;
  private generation: number | null = null;
  private sequence = 0;
  private disposed = false;
  private connected = false;
  private ready = false;
  private recovering = false;
  private disconnectSequence = 0;
  private data: AccountSnapshot | null = null;
  private pendingSnapshot: { data: AccountSnapshot; sequence: number } | null = null;
  private polling = false;
  private laneToken: number | null = null;
  private nextLaneToken = 0;
  private readonly laneQueue: Array<{
    epoch: number;
    kind: string;
    generation: unknown;
    revision: unknown;
    grant: (token: number) => void;
    cancel: () => void;
  }> = [];
  private readonly closedAchievements = new Set<string>();
  private readonly memberReads = new Map<string, Promise<User[] | null>>();
  private readonly userLookups = new Map<string, Promise<User | null>>();
  private settingsReadTask: Promise<AudioSettingsPayload> | null = null;
  private rosterRefreshTask: Promise<boolean> | null = null;
  private loginTask: Promise<LoginResult> | null = null;
  private connectTask: Promise<boolean> | null = null;
  private resumeTask: Promise<ResumeResult> | null = null;
  private resumeRevision = 0;
  private logoutTask: Promise<void> | null = null;
  private settingsSaveTask: Promise<void> | null = null;
  private pendingSettings: AudioSettingsPayload | null = null;
  private privacyPreferences: PrivacyPreferences | null = null;
  private privacyRead: Promise<boolean> | null = null;
  private privacyTask: { enabled: boolean; completion: Promise<boolean> } | null = null;
  private voiceRevision = 0;
  private voiceSequence = 0;
  private voiceTask: Promise<VoiceResult> | null = null;
  private leaveVoiceTask: Promise<void> | null = null;
  private pendingVoice: { state: VoiceState; sequence: number } | null = null;
  private voicePresentation: VoiceState | null = null;
  private readonly connections = new Set<(connected: boolean) => void>();
  private readonly pingListeners = new Set<(ping: number) => void>();
  private pingSamples: Array<number | null> = [];
  private pingStats: PingStats = { ping: -1, jitter: 0, loss: 0, missed: 0 };
  private readonly forced = new Set<() => void>();
  private readonly achievementProposals = new Set<(context: AchievementContext, proposal: AchievementProposal) => void>();
  private readonly channelCalls = new Set<(invite: ChannelInvite) => void>();
  private readonly achievementsUnlocked = new Set<(unlocked: { id: string; hiddenDef: HiddenAchievementPayload | null }) => void>();
  private readonly chatPresentations = new Set<(context: ChatContext, data: unknown, sequence: number) => void>();
  private readonly chatProgress = new Set<(context: ChatContext, data: unknown, sequence: number) => void>();
  private readonly streamUpdates = new Set<(context: { generation: number; owner: string }) => void>();
  private readonly rcUpdates = new Set<() => void>();
  private streamRevision = 0;
  lastAuthThrottleMessage: string | null = null;
  lastRegisterError: string | null = null;
  lastConnectionError: string | null = null;
  isClientRejected = false;

  constructor(private readonly invoke: Invoke, private readonly apply: (data: AccountSnapshot) => void, private readonly format: (error: AccountError) => string, private readonly report?: (error: AccountError) => void, private readonly applyVoice?: (state: VoiceState) => void, private readonly applyStatus?: (status: ReturnType<typeof userStatus>) => void) {}

  isConnected(): boolean { return this.connected; }
  isSessionReady(): boolean { return this.connected && this.ready && !this.recovering; }
  getPing(): number { return this.pingStats.ping; }
  getPingStats(): PingStats { return { ...this.pingStats }; }
  onPingUpdate(callback: (ping: number) => void): () => void {
    if (this.pingListeners.size >= 64) throw invalid();
    this.pingListeners.add(callback);
    callback(this.pingStats.ping);
    return () => { this.pingListeners.delete(callback); };
  }

  private recordPing(value: unknown): void {
    if (value !== null && (typeof value !== 'number' || !Number.isInteger(value) || value < 0 || value > 60_000)) throw invalid();
    const sample = value as number | null;
    this.pingSamples.push(sample);
    if (this.pingSamples.length > 5) this.pingSamples.shift();
    const missed = sample === null ? this.pingStats.missed + 1 : 0;
    const answered = this.pingSamples.filter((sample): sample is number => sample !== null);
    const recent = answered.slice(-3);
    const median = [...recent].sort((a, b) => a - b)[Math.floor(recent.length / 2)] ?? -1;
    this.pingStats = { ping: missed >= 2 ? -1 : median,
      jitter: recent.length ? Math.round(recent.reduce((sum, value) => sum + Math.abs(value - median), 0) / recent.length) : 0,
      loss: Math.round((this.pingSamples.length - answered.length) / this.pingSamples.length * 100), missed };
    for (const callback of this.pingListeners) callback(this.pingStats.ping);
  }
  audioContext(): { generation: number; owner: string } | null {
    return this.isSessionReady() && this.generation !== null && this.data
      ? { generation: this.generation, owner: this.data.user.id } : null;
  }

  onStreamUpdate(callback: (context: { generation: number; owner: string }) => void): () => void {
    if (this.streamUpdates.size >= 4) throw invalid();
    this.streamUpdates.add(callback);
    return () => { this.streamUpdates.delete(callback); };
  }

  private notifyStreams(): void {
    const context = this.audioContext();
    if (context) for (const callback of this.streamUpdates) callback(context);
  }

  onRcUpdate(callback: () => void): () => void {
    this.rcUpdates.add(callback);
    return () => { this.rcUpdates.delete(callback); };
  }
  getJokeOfTheDay(): Promise<string> { return Promise.resolve(this.data?.joke ?? ''); }

  chatContext(): ChatContext | null {
    return this.ready && this.generation !== null && this.data ? { generation: this.generation, owner: this.data.user.id, peers: this.data.friends.map(friend => friend.id), online: this.connected } : null;
  }

  chatRequest(request: Record<string, unknown>): Promise<ObjectValue> {
    const context = this.chatContext();
    if (!context || request.generation !== context.generation || request.owner !== context.owner) return Promise.reject(new Error('chat-cancelled'));
    return this.request(request, this.epoch);
  }

  onChatPresentation(callback: (context: ChatContext, data: unknown, sequence: number) => void): () => void {
    if (this.chatPresentations.size >= 4) throw invalid();
    this.chatPresentations.add(callback);
    return () => { this.chatPresentations.delete(callback); };
  }

  onChatFileProgress(callback: (context: ChatContext, data: unknown, sequence: number) => void): () => void {
    if (this.chatProgress.size >= 4) throw invalid();
    this.chatProgress.add(callback);
    return () => { this.chatProgress.delete(callback); };
  }

  async chatFailure(error: unknown): Promise<void> {
    const typed: Record<string, string> = {
      storage_locked: 'chat.errors.storageLocked',
      storage_full: 'chat.errors.storageFull',
      storage_corrupt: 'chat.errors.storageCorrupt',
      key_changed: 'chat.errors.keyChanged',
      epoch_mismatch: 'chat.errors.epochMismatch',
      protocol_incompatible: 'chat.errors.protocolIncompatible',
      offline_queue_full: 'chat.errors.offlineQueueFull',
      offline_recipient_unsupported: 'chat.errors.offlineRecipientUnsupported'
    };
    if (error instanceof Error) {
      const message = error.message;
      if (message === 'chat-protocol-invalid' || message === 'account-protocol-invalid') {
        this.report?.({ code: 'protocol_incompatible', key: 'chat.errors.protocolIncompatible' });
        return;
      }
      const code = Object.keys(typed).find(item => message.includes(item))
        ?? (message.includes('chat-key-changed') ? 'key_changed' : undefined);
      if (code) {
        this.report?.({ code, key: typed[code] });
        return;
      }
    }
    let info: AccountError;
    try { info = errorInfo(error); } catch { info = { code: 'chat-unavailable', key: 'chat.storageFailed' }; }
    if (info.key === 'chat.storageFailed' && !['chat-unavailable', 'storage_corrupt'].includes(info.code)) {
      info = { ...info, key: typed[info.code] ?? info.key };
    }
    this.report?.(info);
  }

  achievementRequest(request: Record<string, unknown>): Promise<ObjectValue> {
    if (!this.isSessionReady() || request.generation !== this.generation) return Promise.reject(new Error('account-achievement-unavailable'));
    return this.request(request, this.epoch);
  }

  async achievementFailure(error: unknown): Promise<void> {
    const protocol = error instanceof Error && (error.message === 'achievement-protocol-invalid' || error.message === 'account-protocol-invalid');
    const info = protocol ? { code: 'protocol', key: 'validation.connectionError' } : { code: 'achievement-unavailable', key: 'validation.connectionError' };
    this.report?.(info);
    if (protocol) await this.signOut().catch(() => undefined);
  }

  onAchievementProposal(callback: (context: AchievementContext, proposal: AchievementProposal) => void): () => void {
    if (this.achievementProposals.size >= 4) throw invalid();
    this.achievementProposals.add(callback);
    return () => { this.achievementProposals.delete(callback); };
  }

  onIncomingChannelCall(callback: (invite: ChannelInvite) => void): () => void {
    if (this.channelCalls.size >= 4) throw invalid();
    this.channelCalls.add(callback);
    return () => { this.channelCalls.delete(callback); };
  }

  onAchievementUnlocked(callback: (unlocked: { id: string; hiddenDef: HiddenAchievementPayload | null }) => void): () => void {
    if (this.achievementsUnlocked.size >= 4) throw invalid();
    this.achievementsUnlocked.add(callback);
    return () => { this.achievementsUnlocked.delete(callback); };
  }

  voiceAction(action: VoiceAction): Promise<VoiceResult> {
    if (!this.isSessionReady() || this.voiceTask) return Promise.resolve({ kind: 'rejected', reason: 'network' });
    const epoch = this.epoch;
    const revision = this.voiceRevision;
    const leave = this.leaveVoiceTask;
    if (leave && action.kind !== 'join') return Promise.resolve({ kind: 'rejected', reason: 'network' });
    let task: Promise<VoiceResult> | undefined;
    task = (async (): Promise<VoiceResult> => {
      try {
        if (leave) {
          await leave.catch(() => undefined);
           if (!this.active(epoch) || this.voiceTask !== task || revision !== this.voiceRevision || !this.isSessionReady()) return { kind: 'rejected', reason: 'network' };
        }
        const reply = await this.request(
          { kind: 'voice', generation: this.generation, action },
          epoch,
          false,
          () => revision !== this.voiceRevision || !this.isSessionReady()
        );
        if (!this.active(epoch) || revision !== this.voiceRevision || (reply.eventSequence as number) < this.disconnectSequence) {
          return { kind: 'rejected', reason: 'network' };
        }
        if (reply.kind !== 'voice') throw invalid();
        const result = voiceResult(reply.result, action);
        this.presentVoice(reply.state, reply.eventSequence as number);
        return result;
      } catch (error) {
        if (this.active(epoch) && revision === this.voiceRevision) {
          const info = this.remember(error);
          if (info.code === 'protocol') await this.signOut().catch(() => undefined);
        }
        return { kind: 'rejected', reason: 'network' };
      }
    })().finally(() => { if (this.voiceTask === task) this.voiceTask = null; });
    this.voiceTask = task;
    return task;
  }

  leaveVoice(): Promise<void> {
    if (this.leaveVoiceTask) {
      this.voiceTask = null;
      return this.leaveVoiceTask;
    }
    if (!this.isSessionReady()) return Promise.reject(new Error('account-voice-unavailable'));
    const epoch = this.epoch;
    const revision = ++this.voiceRevision;
    this.voiceTask = null;
    this.evictQueued(entry => entry.kind === 'voice');
    const task = Promise.resolve().then(async () => {
      if (!this.active(epoch) || revision !== this.voiceRevision) throw new Error('account-voice-cancelled');
      const reply = await this.request({ kind: 'leave-voice', generation: this.generation }, epoch);
      if (!this.active(epoch) || revision !== this.voiceRevision) throw new Error('account-voice-cancelled');
      if (reply.kind !== 'voice-left') throw invalid();
      flag(reply.channelHintSent); flag(reply.streamHintSent);
      const state = voiceState(reply.state);
      if (state.channelId || state.callId || state.accepted || state.users.length) throw invalid();
      this.presentVoice(reply.state, reply.eventSequence as number);
    }).catch(async error => {
      if (this.active(epoch) && revision === this.voiceRevision) {
        const info = this.remember(error);
        this.report?.(info);
        if (info.code === 'protocol') await this.signOut().catch(() => undefined);
      }
      throw new Error('account-voice-leave-failed');
    }).finally(() => { if (this.leaveVoiceTask === task) this.leaveVoiceTask = null; });
    this.leaveVoiceTask = task;
    return task;
  }

  private presentVoice(value: unknown, sequence: number, compact = false): void {
    const state = voiceState(value);
    if (sequence < this.voiceSequence) return;
    const previous = this.voicePresentation;
    if (compact && previous && previous.channelId === state.channelId && previous.callId === state.callId
      && previous.accepted === state.accepted && previous.incoming?.id === state.incoming?.id && previous.incoming?.name === state.incoming?.name
      && previous.users.length === state.users.length && previous.users.every((user, index) => Object.entries(userStatus(state.users[index])).every(([key, value]) => user[key as keyof User] === value))
      && previous.peers.length === state.peers.length && previous.peers.every((peer, index) => peer.id === state.peers[index].id && peer.connection === state.peers[index].connection)) {
      this.voiceSequence = sequence;
      return;
    }
    if (sequence === this.voiceSequence && previous && previous.channelId === state.channelId && previous.callId === state.callId
      && previous.accepted === state.accepted && previous.incoming?.id === state.incoming?.id && previous.incoming?.name === state.incoming?.name
      && previous.users.length === state.users.length && previous.users.every((user, index) => user.id === state.users[index].id && user.isMuted === state.users[index].isMuted && user.isDeafened === state.users[index].isDeafened && user.isSpeaking === state.users[index].isSpeaking)
      && previous.peers.length === state.peers.length && previous.peers.every((peer, index) => peer.id === state.peers[index].id && peer.connection === state.peers[index].connection)) return;
    this.voiceSequence = sequence;
    this.voicePresentation = state;
    this.applyVoice?.(state);
    if (previous?.channelId !== state.channelId || previous?.callId !== state.callId || previous?.accepted !== state.accepted) {
      this.notifyStreams();
    }
  }

  private flushPendingVoice(): void {
    if (this.pendingVoice) this.presentVoice(this.pendingVoice.state, this.pendingVoice.sequence);
    this.pendingVoice = null;
  }

  rosterAction(action: RosterAction): Promise<boolean> {
    if (!this.isSessionReady()) return Promise.resolve(false);
    if (action.kind === 'refresh' && this.rosterRefreshTask) return this.rosterRefreshTask;
    const epoch = this.epoch;
    const task = (async (): Promise<boolean> => {
      try {
        const result = await this.request({ kind: 'roster', action }, epoch);
        if (result.kind !== 'roster') throw invalid();
        this.presentSnapshot(result, this.data?.user.id);
        return true;
      } catch (error) {
        if (this.active(epoch)) {
          const info = this.remember(error);
          this.report?.(info);
          if (info.code === 'protocol') await this.signOut().catch(() => undefined);
        }
        return false;
      }
    })();
    if (action.kind === 'refresh') {
      const tracked = task.finally(() => { if (this.rosterRefreshTask === tracked) this.rosterRefreshTask = null; });
      this.rosterRefreshTask = tracked;
      return tracked;
    }
    return task;
  }

  getUserByUsername(username: string): Promise<User | null> {
    if (!this.isSessionReady()) return Promise.resolve(null);
    const key = username.trim().toLowerCase() || username;
    const existing = this.userLookups.get(key);
    if (existing) return existing;
    const epoch = this.epoch;
    const task = (async (): Promise<User | null> => {
      try {
        const result = await this.request({ kind: 'roster', action: { kind: 'lookup-user', username } }, epoch);
        if (result.kind !== 'user') throw invalid();
        return result.user == null ? null : user(result.user);
      } catch (error) {
        if (this.active(epoch) && this.remember(error).code === 'protocol') await this.signOut().catch(() => undefined);
        return null;
      }
    })().finally(() => { if (this.userLookups.get(key) === task) this.userLookups.delete(key); });
    this.userLookups.set(key, task);
    return task;
  }

  getChannelMembersList(id: string): Promise<User[] | null> {
    if (!this.isSessionReady()) return Promise.resolve(null);
    const existing = this.memberReads.get(id);
    if (existing) return existing;
    const epoch = this.epoch;
    const task = (async (): Promise<User[] | null> => {
      try {
        const result = await this.request({ kind: 'roster', action: { kind: 'members', id } }, epoch);
        if (result.kind !== 'members') throw invalid();
        return list(result.members, user);
      } catch (error) {
        if (this.active(epoch) && this.remember(error).code === 'protocol') await this.signOut().catch(() => undefined);
        return null;
      }
    })().finally(() => { if (this.memberReads.get(id) === task) this.memberReads.delete(id); });
    this.memberReads.set(id, task);
    return task;
  }

  async profileAction(action: ProfileAction): Promise<boolean> {
    if (!this.isSessionReady()) return false;
    const epoch = this.epoch;
    try {
      const result = await this.request({ kind: 'profile', action }, epoch);
      if (action.kind === 'delete-account') {
        if (result.kind !== 'deleted') throw invalid();
        await this.signOut();
      } else if (action.kind === 'change-password') {
        if (result.kind !== 'confirmed') throw invalid();
      } else {
        if (result.kind !== 'roster') throw invalid();
        this.presentSnapshot(result, this.data?.user.id);
      }
      return true;
    } catch (error) {
      if (this.active(epoch)) {
        const info = this.remember(error);
        this.report?.(info);
        if (info.code === 'protocol') await this.signOut().catch(() => undefined);
      }
      return false;
    }
  }

  private preserveNewerVoice(data: AccountSnapshot, sequence: number): AccountSnapshot {
    const voice = this.voicePresentation;
    if (!voice || sequence >= this.voiceSequence) return data;
    const channelUsers = Object.fromEntries(Object.entries(data.channelUsers).map(([id, users]) => [id, users.filter(user => user.id !== data.user.id)]));
    if (voice.channelId) channelUsers[voice.channelId] = voice.users;
    const local = voice.users.find(user => user.id === data.user.id);
    return { ...data, channelUsers,
      user: { ...data.user, ...(local ? userStatus(local) : {}), currentChannelId: voice.channelId, currentCallUserId: voice.callId },
      callUser: voice.callId ? voice.users.find(user => user.id === voice.callId) ?? (data.callUser?.id === voice.callId ? data.callUser : null) : null };
  }

  private presentSnapshot(result: ObjectValue, owner?: string): void {
    let data = snapshot(result.data);
    if (owner && data.user.id !== owner) throw invalid();
    let sequence = result.eventSequence as number;
    if (!owner && this.pendingSnapshot && this.pendingSnapshot.sequence > sequence) {
      if (this.pendingSnapshot.data.user.id !== data.user.id) throw invalid();
      data = this.pendingSnapshot.data;
      sequence = this.pendingSnapshot.sequence;
    }
    if (owner && sequence < this.sequence) return;
    data = this.preserveNewerVoice(data, sequence);
    this.apply(data);
    this.data = data;
    this.sequence = Math.max(this.sequence, sequence);
    this.pendingSnapshot = null;
  }

  loadAudioSettings(): Promise<AudioSettingsPayload> {
    if (!this.isSessionReady()) return Promise.reject(new Error('account-settings-unavailable'));
    if (this.settingsReadTask) return this.settingsReadTask;
    const epoch = this.epoch;
    const task = (async (): Promise<AudioSettingsPayload> => {
      const result = await this.request({ kind: 'read-settings' }, epoch);
      if (result.kind !== 'settings') throw invalid();
      return decodeAudioSettings(result.settings);
    })().finally(() => { if (this.settingsReadTask === task) this.settingsReadTask = null; });
    this.settingsReadTask = task;
    return task;
  }

  isRelayOnly(): boolean { return !this.isSessionReady() || this.privacyPreferences?.relayOnly !== false; }

  private async privacy(action: { kind: 'snapshot' } | { kind: 'set-relay-only'; enabled: boolean }): Promise<PrivacyPreferences> {
    const context = this.audioContext();
    if (!context) throw new Error('account-privacy-unavailable');
    const result = await this.request({ kind: 'privacy', ...context, action }, this.epoch);
    const latest = this.audioContext();
    if (latest?.generation !== context.generation || latest.owner !== context.owner) throw new Error('account-cancelled');
    if (result.kind !== 'privacy' || Object.keys(result).sort().join(',') !== 'eventSequence,kind,preferences') throw invalid();
    const preferences = object(result.preferences);
    if (Object.keys(preferences).sort().join(',') !== 'appliesTo,relayOnly' || preferences.appliesTo !== 'next-voice-session') throw invalid();
    const relayOnly = flag(preferences.relayOnly);
    if (action.kind === 'set-relay-only' && relayOnly !== action.enabled) throw invalid();
    this.privacyPreferences = { relayOnly, appliesTo: 'next-voice-session' };
    return { ...this.privacyPreferences };
  }

  getRelayOnly(): Promise<boolean> {
    if (this.privacyTask) return this.privacyTask.completion.then(() => this.getRelayOnly());
    if (this.privacyRead) return this.privacyRead;
    const epoch = this.epoch;
    const completion = Promise.resolve().then(async () => {
      await this.flushAudioSettings();
      if (!this.active(epoch)) throw new Error('account-cancelled');
      return (await this.privacy({ kind: 'snapshot' })).relayOnly;
    })
      .finally(() => { if (this.privacyRead === completion) this.privacyRead = null; });
    this.privacyRead = completion;
    return completion;
  }

  setRelayOnly(enabled: boolean): Promise<boolean> {
    if (typeof enabled !== 'boolean') return Promise.reject(invalid());
    if (!this.isSessionReady()) return Promise.reject(new Error('account-privacy-unavailable'));
    if (this.privacyTask) return this.privacyTask.enabled === enabled ? this.privacyTask.completion : Promise.reject(new Error('account-privacy-busy'));
    const epoch = this.epoch;
    const context = this.audioContext()!;
    const reading = this.privacyRead;
    const completion = Promise.resolve().then(async () => {
      if (reading) await reading;
      await this.flushAudioSettings();
      const latest = this.audioContext();
      if (!this.active(epoch) || latest?.generation !== context.generation || latest.owner !== context.owner) throw new Error('account-cancelled');
      await this.privacy({ kind: 'set-relay-only', enabled });
      return true;
    }).finally(() => { if (this.privacyTask?.completion === completion) this.privacyTask = null; });
    this.privacyTask = { enabled, completion };
    return completion;
  }

  saveAudioSettings(settings: AudioSettingsPayload): Promise<void> {
    if (!this.isSessionReady()) return Promise.reject(new Error('account-settings-unavailable'));
    this.pendingSettings = decodeAudioSettings(settings);
    if (this.settingsSaveTask) return this.settingsSaveTask;
    const epoch = this.epoch;
    const task = Promise.resolve().then(async () => {
      while (this.active(epoch) && this.isSessionReady() && this.pendingSettings) {
        const next = this.pendingSettings;
        this.pendingSettings = null;
        const result = await this.request({ kind: 'save-settings', settings: next }, epoch);
        if (result.kind !== 'settings') throw invalid();
        decodeAudioSettings(result.settings);
      }
    }).catch(error => {
      if (!this.active(epoch) || (error as Partial<AccountError> | null)?.code === 'closed') {
        throw new Error('account-settings-cancelled');
      }
      this.remember(error);
      throw new Error('account-settings-save-failed');
    }).finally(() => { if (this.settingsSaveTask === task) this.settingsSaveTask = null; });
    this.settingsSaveTask = task;
    return task;
  }

  onConnectionUpdate(callback: (connected: boolean) => void): () => void {
    if (this.connections.size >= 64) throw invalid();
    this.connections.add(callback);
    callback(this.connected);
    return () => { this.connections.delete(callback); };
  }

  async flushAudioSettings(): Promise<void> {
    const epoch = this.epoch;
    const pending = this.settingsSaveTask;
    if (!this.active(epoch)) throw new Error('account-settings-cancelled');
    if (pending) await pending;
    if (!this.active(epoch)) throw new Error('account-settings-cancelled');
  }

  async flushPrivacy(): Promise<void> {
    const epoch = this.epoch;
    const pending = this.privacyTask?.completion;
    if (pending) await pending;
    if (!this.active(epoch)) throw new Error('account-cancelled');
  }

  onForceLogout(callback: () => void): () => void {
    if (this.forced.size >= 64) throw invalid();
    this.forced.add(callback);
    return () => { this.forced.delete(callback); };
  }

  private notify(value: boolean): void {
    if (!value) {
      if (this.ready && this.data) this.recovering = true;
      this.pingSamples = [];
      this.pingStats = { ping: -1, jitter: 0, loss: 0, missed: 0 };
      for (const callback of this.pingListeners) callback(-1);
    }
    if (this.connected === value) return;
    this.connected = value;
    for (const callback of this.connections) callback(value);
  }

  private active(epoch: number): boolean { return !this.disposed && this.epoch === epoch; }

  private remember(value: unknown): AccountError {
    let error: AccountError;
    try { error = errorInfo(value); } catch { error = { code: 'protocol', key: 'validation.connectionError' }; }
    this.isClientRejected = error.code === 'client-rejected';
    this.lastConnectionError = error.key;
    if (error.code === 'throttled') this.lastAuthThrottleMessage = this.format(error);
    return error;
  }

  private evictQueued(predicate: (entry: { epoch: number; kind: string; generation: unknown; revision: unknown }) => boolean): void {
    for (let index = this.laneQueue.length - 1; index >= 0; index--) {
      if (!predicate(this.laneQueue[index])) continue;
      const [removed] = this.laneQueue.splice(index, 1);
      removed.cancel();
    }
  }

  private resetLane(): void {
    this.laneToken = null;
    const queued = this.laneQueue.splice(0);
    for (const waiter of queued) waiter.cancel();
    this.closedAchievements.clear();
    this.memberReads.clear();
    this.userLookups.clear();
    this.settingsReadTask = null;
    this.rosterRefreshTask = null;
  }

  private enqueueLane(request: Record<string, unknown>, epoch: number): Promise<number> {
    if (!this.active(epoch)) return Promise.reject(new Error('account-cancelled'));
    if (this.laneQueue.length >= MAX_LANE_QUEUE) {
      return Promise.reject({ code: 'busy', key: 'validation.connectionError' });
    }
    return new Promise<number>((resolve, reject) => {
      this.laneQueue.push({
        epoch,
        kind: typeof request.kind === 'string' ? request.kind : '',
        generation: request.generation,
        revision: request.revision,
        grant: resolve,
        cancel: () => reject(new Error('account-cancelled'))
      });
    });
  }

  private releaseLane(token: number): void {
    if (this.laneToken !== token) return;
    while (this.laneQueue.length > 0) {
      const next = this.laneQueue.shift()!;
      if (!this.active(next.epoch)) {
        next.cancel();
        continue;
      }
      const granted = ++this.nextLaneToken;
      this.laneToken = granted;
      next.grant(granted);
      return;
    }
    this.laneToken = null;
  }

  private async request(
    request: Record<string, unknown>,
    epoch: number,
    connecting = false,
    cancelled?: () => boolean
  ): Promise<ObjectValue> {
    const kind = typeof request.kind === 'string' ? request.kind : '';
    const achievementKey = kind === 'achievements' || kind === 'close-achievements'
      ? `${String(request.generation)}:${String(request.revision)}`
      : null;
    if (kind === 'close-achievements' && achievementKey) {
      if (this.closedAchievements.size >= 64) {
        const oldest = this.closedAchievements.values().next().value;
        if (oldest !== undefined) this.closedAchievements.delete(oldest);
      }
      this.closedAchievements.add(achievementKey);
      this.evictQueued(entry => entry.kind === 'achievements'
        && entry.generation === request.generation
        && entry.revision === request.revision);
    }
    const bypass = LANE_BYPASS_KINDS.has(kind);
    let token: number | null = null;
    if (!bypass) {
      if (this.laneToken === null) {
        token = ++this.nextLaneToken;
        this.laneToken = token;
      } else {
        token = await this.enqueueLane(request, epoch);
      }
    }
    let raw: unknown;
    try {
      for (let attempt = 0; ; attempt++) {
        if (!this.active(epoch) || cancelled?.()) throw new Error('account-cancelled');
        if (kind === 'achievements' && achievementKey && this.closedAchievements.has(achievementKey)) {
          this.closedAchievements.delete(achievementKey);
          throw new Error('account-cancelled');
        }
        try {
          raw = await this.invoke<unknown>('account_action', { request });
          break;
        } catch (error) {
          if (!bypass && this.active(epoch) && !cancelled?.() && isBusyError(error) && attempt < MAX_BUSY_RETRIES) {
            const delay = Math.min(25 * (attempt + 1), 250);
            await new Promise(resolve => setTimeout(resolve, delay));
            continue;
          }
          throw error;
        }
      }
    } finally {
      if (token !== null) this.releaseLane(token);
    }
    if (!this.active(epoch)) throw new Error('account-cancelled');
    const reply = object(raw);
    if (typeof reply.generation !== 'number' || !Number.isInteger(reply.generation) || reply.generation <= 0 || reply.generation > 0xffffffff) throw invalid();
    if (typeof reply.eventSequence !== 'number' || !Number.isSafeInteger(reply.eventSequence) || reply.eventSequence < 0) throw invalid();
    if (!connecting && reply.generation !== this.generation) throw invalid();
    if (connecting) { if (this.generation !== reply.generation) { this.streamRevision = 0; this.disconnectSequence = 0; } this.generation = reply.generation; this.sequence = reply.eventSequence; }
    return { ...object(reply.result), eventSequence: reply.eventSequence };
  }

  connect(): Promise<boolean> {
    if (this.disposed) return Promise.resolve(false);
    if (this.resumeTask) return this.resumeTask.then(() => this.connect());
    if (this.connected) return Promise.resolve(true);
    if (this.connectTask) return this.connectTask;
    const epoch = this.epoch;
    const task = (async () => {
      try {
        if (this.logoutTask) await this.logoutTask;
        if (!this.active(epoch)) return false;
        const result = await this.request({ kind: 'connect' }, epoch, true);
        if (result.kind !== 'connected') throw invalid();
        this.lastConnectionError = null;
        this.notify(true);
        void this.poll();
        return true;
      } catch (error) {
        if (this.active(epoch)) {
          const info = this.remember(error);
          this.notify(false);
          if (info.code === 'protocol') await this.signOut().catch(() => undefined);
        }
        return false;
      }
    })();
    this.connectTask = task;
    const clear = () => { if (this.connectTask === task) this.connectTask = null; };
    void task.then(clear, clear);
    return task;
  }

  resumeSession(): Promise<ResumeResult> {
    if (this.disposed) return Promise.resolve('network');
    if (this.resumeTask) return this.resumeTask;
    if (this.isSessionReady()) return Promise.resolve('restored');
    const epoch = this.epoch;
    const connection = this.connectTask;
    const authentication = this.loginTask;
    const logout = this.logoutTask;
    const task = Promise.resolve().then(async (): Promise<ResumeResult> => {
      try {
        if (logout) await logout;
        if (connection) await connection;
        if (authentication) await authentication;
        if (!this.active(epoch)) return 'network';
        if (this.isSessionReady()) return 'restored';
        const revision = this.resumeRevision;
        const result = await this.request({ kind: 'resume-session', generation: this.generation }, epoch, this.generation === null);
        if (this.resumeRevision !== revision || (result.eventSequence as number) < this.disconnectSequence) { this.notify(false); return 'network'; }
        if (result.kind !== 'session-resumed') throw invalid();
        if (result.data === null) {
          if (this.pendingSnapshot || this.data) throw invalid();
          this.ready = false;
          this.pendingVoice = null;
          return 'empty';
        }
        this.presentSnapshot(result, this.data?.user.id);
        this.ready = true;
        this.recovering = false;
        this.lastConnectionError = null;
        this.notify(true);
        this.flushPendingVoice();
        this.notifyStreams();
        void this.poll();
        return 'restored';
      } catch (error) {
        if (!this.active(epoch)) return 'network';
        const info = this.remember(error);
        if (info.code === 'protocol' || info.code === 'events-overflow') await this.signOut().catch(() => undefined);
        return info.code === 'invalid-password' ? 'empty' : 'network';
      }
    }).finally(() => { if (this.resumeTask === task) this.resumeTask = null; });
    this.resumeTask = task;
    return task;
  }

  async checkUserExists(username: string): Promise<boolean> {
    if (!await this.connect()) throw new Error('account-network');
    const epoch = this.epoch;
    this.lastAuthThrottleMessage = null;
    try {
      const result = await this.request({ kind: 'exists', username }, epoch);
      if (result.kind !== 'exists') throw invalid();
      return flag(result.exists);
    } catch (error) {
      if (this.active(epoch)) {
        const info = this.remember(error);
        if (info.code === 'throttled') return false;
        if (info.code === 'protocol') await this.signOut().catch(() => undefined);
      }
      throw new Error('account-check-failed');
    }
  }

  login(username: string, password: string): Promise<LoginResult> {
    if (this.loginTask) return this.loginTask;
    if (this.resumeTask) return Promise.resolve('network');
    if (!this.connected) return Promise.resolve('network');
    const epoch = this.epoch;
    this.lastAuthThrottleMessage = null;
    const task = (async (): Promise<LoginResult> => {
      try {
        const result = await this.request({ kind: 'login', username, password }, epoch);
        if (result.kind === 'needs-registration') return 'invalid';
        if (result.kind !== 'signed-in') throw invalid();
        this.presentSnapshot(result);
        this.ready = true;
        this.recovering = false;
        this.flushPendingVoice();
        this.notifyStreams();
        return 'ok';
      } catch (error) {
        if (!this.active(epoch)) return 'network';
        const info = this.remember(error);
        this.ready = false;
        if (info.code === 'invalid-password') return 'invalid';
        if (info.code === 'throttled') return 'throttled';
        if (info.code === 'protocol') await this.signOut().catch(() => undefined);
        return 'network';
      }
    })();
    this.loginTask = task;
    const clear = () => { if (this.loginTask === task) this.loginTask = null; };
    void task.then(clear, clear);
    return task;
  }

  async getRegistrationCaptcha(): Promise<{ id: string; imageBase64: string } | null> {
    if (!await this.connect()) return null;
    const epoch = this.epoch;
    try {
      const result = await this.request({ kind: 'captcha' }, epoch);
      if (result.kind !== 'captcha' || !text(result.id) || !text(result.imageBase64)) throw invalid();
      return { id: text(result.id), imageBase64: text(result.imageBase64) };
    } catch (error) {
      if (this.active(epoch) && this.remember(error).code === 'protocol') await this.signOut().catch(() => undefined);
      return null;
    }
  }

  async register(username: string, password: string, name: string, avatar: string | null, color: string, captchaId = '', answer = ''): Promise<boolean> {
    if (!await this.connect()) return false;
    const epoch = this.epoch;
    this.lastAuthThrottleMessage = null;
    this.lastRegisterError = null;
    try {
      const result = await this.request({ kind: 'register', username, password, name, avatar, color, captchaId, answer }, epoch);
      if (result.kind !== 'signed-in') throw invalid();
      this.presentSnapshot(result);
      this.ready = true;
      this.recovering = false;
      this.flushPendingVoice();
      this.notifyStreams();
      return true;
    } catch (error) {
      if (this.active(epoch)) {
        const info = this.remember(error);
        if (['CAPTCHA_REQUIRED', 'CAPTCHA_INVALID', 'CAPTCHA_EXPIRED'].includes(info.code)) this.lastRegisterError = info.code;
        if (info.code === 'protocol') await this.signOut().catch(() => undefined);
      }
      return false;
    }
  }

  private async poll(): Promise<void> {
    if (this.polling) return;
    this.polling = true;
    const epoch = this.epoch;
    const generation = this.generation;
    try {
      while (this.active(epoch) && generation !== null && this.generation === generation) {
        let raw: unknown;
        try {
          raw = await this.invoke<unknown>('account_events', { generation });
        } catch (error) {
          const code = (error as Partial<AccountError> | null)?.code;
          if (code === 'closed') return;
          if (code !== 'poll-busy') throw error;
          await new Promise(resolve => setTimeout(resolve, 250));
          continue;
        }
        if (!this.active(epoch) || this.generation !== generation) break;
        const batch = object(raw);
        if (batch.generation !== generation || !Array.isArray(batch.events) || batch.events.length > 32) throw invalid();
        for (const value of batch.events) {
          if (!this.active(epoch) || this.generation !== generation) break;
          const envelope = object(value);
          if (typeof envelope.sequence !== 'number' || !Number.isSafeInteger(envelope.sequence) || envelope.sequence <= 0) throw invalid();
           const event = object(envelope.event);
           if (event.kind === 'achievement-proposal') {
             const proposal = decodeAchievementProposal(event.proposal);
             const context = this.audioContext();
             if (context) for (const callback of this.achievementProposals) callback(context, proposal);
             continue;
           }
           if (event.kind === 'peer-connection') { voicePeer(event); continue; }
           if (event.kind === 'ping') { this.recordPing(event.milliseconds); continue; }
           if (event.kind === 'chat') {
             const context = this.chatContext();
             if (context) for (const callback of this.chatPresentations) callback(context, event.data, envelope.sequence);
             continue;
           }
           if (event.kind === 'chat-file-progress') {
             const context = this.chatContext();
             if (context) for (const callback of this.chatProgress) callback(context, event.data, envelope.sequence);
             continue;
           }
           if (event.kind === 'voice') {
             if (!this.leaveVoiceTask && envelope.sequence > this.voiceSequence) {
               if (this.ready) this.presentVoice(event.state, envelope.sequence);
               else this.pendingVoice = { state: voiceState(event.state), sequence: envelope.sequence };
             }
             continue;
           }
           if (envelope.sequence <= this.sequence) continue;
           this.sequence = envelope.sequence;
           if (event.kind === 'snapshot') {
            const data = snapshot(event.data);
            if (this.ready) {
              if (this.data && data.user.id !== this.data.user.id) throw invalid();
              const presented = this.preserveNewerVoice(data, envelope.sequence);
              this.apply(presented); this.data = presented; this.notify(true);
            } else this.pendingSnapshot = { data, sequence: envelope.sequence };
           } else if (event.kind === 'user-status') {
             const status = userStatus(event.status);
             const update = (user: User): User => user.id === status.id ? { ...user, ...status } : user;
             const apply = (data: AccountSnapshot): AccountSnapshot => ({ ...data, user: update(data.user),
               friends: data.friends.map(update), requests: data.requests.map(update),
               channelUsers: Object.fromEntries(Object.entries(data.channelUsers).map(([id, users]) => [id, users.map(update)])),
               callUser: data.callUser ? update(data.callUser) : null });
             if (this.voicePresentation && this.voicePresentation.users.some(user => user.id === status.id)) {
               this.voicePresentation = { ...this.voicePresentation, users: this.voicePresentation.users.map(update) };
             }
             if (this.ready && this.data) {
               this.data = apply(this.data);
               if (this.applyStatus) this.applyStatus(status);
               else this.apply(this.data);
             }
             else if (this.pendingSnapshot) { this.pendingSnapshot = { data: apply(this.pendingSnapshot.data), sequence: envelope.sequence }; }
           } else if (event.kind === 'connected') { this.notify(true); }
           else if (event.kind === 'disconnected') { this.disconnectSequence = envelope.sequence; this.notify(false); }
           else if (event.kind === 'signed-out') {
             this.resumeRevision++;
             const wasReady = this.ready;
            this.ready = false;
             this.data = null;
             this.pendingSnapshot = null;
             this.pendingVoice = null;
            this.notify(false);
            if (wasReady) for (const callback of this.forced) callback();
          }
          else if (event.kind === 'error') this.remember(event.error);
          else if (event.kind === 'toast') text(event.key);
           else if (event.kind === 'force-logout') { this.resumeRevision++; for (const callback of this.forced) callback(); }
           else if (event.kind === 'incoming-channel-call') {
             const item = object(event.invite);
             const invite: ChannelInvite = {
               senderId: text(item.senderId),
               senderName: text(item.senderName),
               channelId: text(item.channelId),
               channelName: text(item.channelName)
             };
             if (!invite.senderId || !invite.channelId || invite.senderName.length > 4096 || invite.channelName.length > 4096) throw invalid();
             if (this.ready) for (const callback of this.channelCalls) callback(invite);
           } else if (event.kind === 'achievement-unlocked') {
             const unlocked = decodeAchievementUnlocked(event);
             if (this.ready) for (const callback of this.achievementsUnlocked) callback(unlocked);
           }
           else throw invalid();
         }
        if (batch.voice != null && this.active(epoch) && this.generation === generation) {
          const native = object(batch.voice);
          if (typeof native.sequence !== 'number' || !Number.isSafeInteger(native.sequence) || native.sequence < 0) throw invalid();
          if (this.ready && !this.leaveVoiceTask) {
            if (native.compact === true) {
              if (typeof native.baseSequence !== 'number' || !Number.isSafeInteger(native.baseSequence) || native.baseSequence < 0 || native.baseSequence > native.sequence) throw invalid();
              const telemetry = object(native.state);
              const statuses = list(telemetry.users, userStatus);
              if (new Set(statuses.map(status => status.id)).size !== statuses.length) throw invalid();
              const previous = this.voicePresentation;
              if (native.baseSequence <= this.voiceSequence && previous && previous.channelId === telemetry.channelId && previous.callId === telemetry.callId) {
                if (statuses.length !== previous.users.length || statuses.some(status => !previous.users.some(user => user.id === status.id))) throw invalid();
                const users = statuses.map(status => ({ ...previous.users.find(user => user.id === status.id)!, ...status }));
                this.presentVoice({ ...telemetry, users }, native.sequence, true);
              } else if (native.baseSequence <= this.voiceSequence && statuses.length === 0) this.presentVoice({ ...telemetry, users: [] }, native.sequence, true);
            } else {
              if (native.compact !== undefined) throw invalid();
              this.presentVoice(native.state, native.sequence);
            }
          }
        }
        if (batch.streamRevision !== undefined) {
          if (!Number.isInteger(batch.streamRevision) || (batch.streamRevision as number) < 1 || (batch.streamRevision as number) > 0xffffffff) throw invalid();
          if ((batch.streamRevision as number) > this.streamRevision && this.audioContext()) {
            this.streamRevision = batch.streamRevision as number;
            this.notifyStreams();
          }
        }
        if (batch.rcChanged === true && this.audioContext()) {
          for (const callback of this.rcUpdates) callback();
        }
      }
    } catch (error) {
      if (this.active(epoch)) {
        const info = this.remember(error);
        const wasReady = this.ready;
        this.ready = false;
        this.generation = null;
        this.pendingVoice = null;
        this.notify(false);
        if (wasReady) for (const callback of this.forced) callback();
        else if (info.code === 'protocol' || info.code === 'events-overflow') await this.signOut().catch(() => undefined);
      }
    } finally {
      this.polling = false;
      if (this.active(this.epoch) && this.generation !== null && this.connected && this.epoch !== epoch) void this.poll();
    }
  }

  signOut(): Promise<void> {
    if (this.logoutTask) return this.logoutTask;
    this.epoch++;
    this.resetLane();
    this.generation = null;
    this.ready = false;
    this.recovering = false;
    this.disconnectSequence = 0;
    this.data = null;
    this.pendingSnapshot = null;
    this.loginTask = null;
    this.connectTask = null;
    this.resumeTask = null;
    this.pendingSettings = null;
    this.settingsSaveTask = null;
    this.privacyPreferences = null;
    this.privacyRead = null;
    this.privacyTask = null;
    this.voiceRevision++;
    this.voiceSequence = 0;
    this.voicePresentation = null;
    this.streamRevision = 0;
    this.voiceTask = null;
    this.leaveVoiceTask = null;
    this.pendingVoice = null;
    this.notify(false);
    const task = Promise.resolve().then(() => this.invoke<unknown>('account_logout')).then(value => {
      if (object(value).closed !== true) throw invalid();
    }).finally(() => { if (this.logoutTask === task) this.logoutTask = null; });
    this.logoutTask = task;
    return task;
  }

  dispose(): void {
    this.disposed = true;
    this.epoch++;
    this.resetLane();
    this.generation = null;
    this.ready = false;
    this.data = null;
    this.pendingSnapshot = null;
    this.pendingSettings = null;
    this.settingsSaveTask = null;
    this.privacyPreferences = null;
    this.privacyRead = null;
    this.privacyTask = null;
    this.resumeTask = null;
    this.voiceRevision++;
    this.voiceTask = null;
    this.leaveVoiceTask = null;
    this.pendingVoice = null;
    this.voicePresentation = null;
    this.connections.clear();
    this.pingListeners.clear();
    this.pingSamples = [];
    this.pingStats = { ping: -1, jitter: 0, loss: 0, missed: 0 };
    this.forced.clear();
    this.achievementProposals.clear();
    this.channelCalls.clear();
    this.achievementsUnlocked.clear();
    this.chatPresentations.clear();
    this.chatProgress.clear();
    this.streamUpdates.clear();
    this.rcUpdates.clear();
    this.streamRevision = 0;
  }
}
