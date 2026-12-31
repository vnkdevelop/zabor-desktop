import type { ChatMessage } from '../chat/types';

export interface ChatContext { generation: number; owner: string; peers: string[]; online: boolean }
export interface ChatView { owner: string; peer: string; messages: ChatMessage[]; connected: boolean; route: 'p2p' | 'turn' | 'signalr' | 'offline' | 'unknown'; ownKeyFingerprint?: string | null; keyFingerprint?: string | null; keyChanged?: boolean; previousKeyFingerprint?: string | null; pendingKeyFingerprint?: string | null }
export interface ChatFileProgress { owner: string; peer: string; id: string; progress: number; viewSequence: number }
type Action = { kind: 'ready' } | { kind: 'read' | 'open' | 'mark-read' | 'clear'; peer: string }
  | { kind: 'send-text'; peer: string; text: string } | { kind: 'delete'; peer: string; id: string } | { kind: 'repin-key'; peer: string };
export type NativeFileAction = { kind: 'pick-and-send'; peer: string } | { kind: 'save' | 'request' | 'reveal' | 'clear' | 'cache'; peer: string; id: string }
  | { kind: 'send-dropped-files'; peer: string; dropId: string; generation: number }
  | { kind: 'send-pasted-image'; peer: string; name: string; dataBase64: string };
type ObjectValue = Record<string, unknown>;
const invalid = () => new Error('chat-protocol-invalid');
const object = (value: unknown): ObjectValue => {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw invalid();
  return value as ObjectValue;
};
const id = (value: unknown, limit = 4096): string => {
  if (typeof value !== 'string' || !value || new TextEncoder().encode(value).length > limit || /[\u0000-\u001f\u007f-\u009f]/.test(value)) throw invalid();
  return value;
};
const integer = (value: unknown): number => {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) throw invalid();
  return value;
};
const flag = (value: unknown): boolean => { if (typeof value !== 'boolean') throw invalid(); return value; };
const optionalFingerprint = (value: unknown): string | null => value == null ? null : typeof value === 'string' && /^[0-9a-f]{64}$/i.test(value) ? value.toLowerCase() : (() => { throw invalid(); })();

export function decodeChatView(value: unknown): ChatView {
  if (new TextEncoder().encode(JSON.stringify(value)).length > 8 * 1024 * 1024) throw invalid();
  const data = object(value);
  const owner = id(data.owner), peer = id(data.peer);
  if (owner === peer || !Array.isArray(data.messages) || data.messages.length > 2048) throw invalid();
  const seen = new Set<string>();
  const messages = data.messages.map(value => {
    const message = object(value);
    const messageId = id(message.id, 512), sender = id(message.senderId), target = id(message.targetId);
    if (seen.has(messageId) || message.ownerId !== owner || message.conversationId !== peer
      || !((sender === owner && target === peer) || (sender === peer && target === owner))
      || typeof message.text !== 'string' || message.text.length > 4000
      || !['pending', 'sent', 'delivered', 'read', 'failed'].includes(String(message.delivery))) throw invalid();
    seen.add(messageId);
    let file: ChatMessage['file'] = null;
    if (message.kind === 'file' && message.text === '') {
      const item = object(message.file);
      const size = integer(item.size);
      if (!size || typeof item.sha256 !== 'string' || !/^[a-fA-F0-9]{64}$/.test(item.sha256)
        || (item.storedName !== null && item.storedName !== `native-cache:${messageId}`)
        || (item.savedPath !== null && item.savedPath !== `native-saved:${messageId}`)
        || !['available', 'missing', 'transferring', 'failed', 'deleted', 'sender-offline'].includes(String(item.transferState))
        || typeof item.progress !== 'number' || !Number.isFinite(item.progress) || item.progress < 0 || item.progress > 1) throw invalid();
      file = { name: id(item.name), size, sha256: item.sha256, storedName: item.storedName as string | null,
        savedPath: item.savedPath as string | null, sourceAvailable: flag(item.sourceAvailable),
        transferState: item.transferState as NonNullable<ChatMessage['file']>['transferState'], progress: item.progress,
        cacheCleared: item.cacheCleared === undefined ? false : flag(item.cacheCleared) };
    } else if (message.kind !== 'text' || message.file !== null) throw invalid();
    return { id: messageId, ownerId: owner, conversationId: peer, senderId: sender, targetId: target,
      kind: message.kind as ChatMessage['kind'], text: message.text, createdAt: integer(message.createdAt),
      sequence: integer(message.sequence), delivery: message.delivery as ChatMessage['delivery'], file };
  });
  const connected = flag(data.connected);
  const route = String(data.route);
  if (!['p2p', 'turn', 'signalr', 'offline', 'unknown'].includes(route) || (!connected && !['unknown', 'offline'].includes(route))) throw invalid();
  const keyChanged = data.keyChanged === undefined ? false : flag(data.keyChanged);
  return { owner, peer, messages, connected, route: route as ChatView['route'],
    ownKeyFingerprint: optionalFingerprint(data.ownKeyFingerprint),
    keyFingerprint: optionalFingerprint(data.keyFingerprint),
    keyChanged,
    previousKeyFingerprint: optionalFingerprint(data.previousKeyFingerprint),
    pendingKeyFingerprint: optionalFingerprint(data.pendingKeyFingerprint) };
}

function readCompatible(previous: ChatView, current: ChatView, confirmed = false): boolean {
  if (previous.owner !== current.owner || previous.peer !== current.peer) return false;
  const before = previous.messages.filter(message => message.senderId === previous.peer);
  const after = current.messages.filter(message => message.senderId === current.peer);
  return before.length === after.length && before.every((message, index) => message.id === after[index].id
    && message.sequence === after[index].sequence && (!confirmed || message.delivery === 'read')
    && (message.delivery === after[index].delivery || after[index].delivery === 'read'));
}

export class ChatClient {
  private revision = 0;
  private tail: Promise<unknown> = Promise.resolve();
  private pending = 0;
  private cancellations = 0;
  private readonly views = new Map<string, { sequence: number; view: ChatView; bytes: number; progress: Map<string, { sequence: number; fraction: number }>; read: Promise<void> | null }>();
  private disposed = false;
  private owner: { generation: number; owner: string } | null = null;

  constructor(private readonly request: (request: Record<string, unknown>) => Promise<ObjectValue>,
    private readonly context: () => ChatContext | null, private readonly apply: (view: ChatView) => void,
    private readonly failure: (error: unknown) => Promise<void>, private readonly reset: () => void = () => undefined,
    private readonly applyProgress: (value: ChatFileProgress) => void = () => undefined) {}

  private synchronize(context: ChatContext): void {
    if (this.owner?.generation !== context.generation || this.owner.owner !== context.owner) {
      const replacing = this.owner !== null;
      this.close();
      this.owner = { generation: context.generation, owner: context.owner };
      if (replacing) this.reset();
    }
  }

  private current(context: ChatContext, revision = this.revision): boolean {
    const latest = this.context();
    return !this.disposed && revision === this.revision && latest?.generation === context.generation && latest.owner === context.owner;
  }

  presentation(context: ChatContext, value: unknown, sequence: number): void {
    if (!this.current(context)) return;
    this.synchronize(context);
    integer(sequence);
    const view = decodeChatView(value);
    if (view.owner !== context.owner) throw invalid();
    if (!this.context()?.peers.includes(view.peer)) return;
    const previous = this.views.get(view.peer);
    if (previous && sequence <= previous.sequence) return;
    const bytes = new TextEncoder().encode(JSON.stringify(view)).length;
    const retained = [...this.views.entries()].filter(([peer]) => peer !== view.peer).reduce((sum, [, item]) => sum + item.bytes, 0);
    if (retained + bytes > 32 * 1024 * 1024 || (!previous && this.views.size >= 128)) throw invalid();
    const read = previous?.read && readCompatible(previous.view, view) ? previous.read : null;
    this.views.set(view.peer, { sequence, view, bytes, progress: new Map(), read });
    if (!previous || previous.progress.size > 0 || JSON.stringify(previous.view) !== JSON.stringify(view)) this.apply(view);
  }

  event(context: ChatContext, value: unknown, sequence: number): void {
    try { this.presentation(context, value, sequence); }
    catch (error) { void this.failure(error); }
  }

  progressEvent(context: ChatContext, value: unknown, sequence: number): void {
    if (!this.current(context)) return;
    this.synchronize(context);
    try {
      integer(sequence);
      const data = object(value), keys = ['owner', 'peer', 'id', 'progress', 'viewSequence'];
      if (Object.keys(data).length !== keys.length || Object.keys(data).some(key => !keys.includes(key))) throw invalid();
      const owner = id(data.owner), peer = id(data.peer), messageId = id(data.id, 512), viewSequence = integer(data.viewSequence);
      if (!sequence || !viewSequence || viewSequence >= sequence || typeof data.progress !== 'number'
        || !Number.isFinite(data.progress) || data.progress < 0 || data.progress > 1) throw invalid();
      if (owner !== context.owner || !this.context()?.peers.includes(peer)) return;
      const retained = this.views.get(peer);
      if (!retained || retained.sequence !== viewSequence) return;
      const message = retained.view.messages.find(message => message.id === messageId);
      if (message?.senderId !== peer || !message.file || message.file.transferState !== 'transferring'
        || message.file.storedName !== null || message.file.savedPath !== null) return;
      const previous = retained.progress.get(messageId);
      if ((previous && sequence <= previous.sequence) || data.progress <= (previous?.fraction ?? message.file.progress)) return;
      retained.progress.set(messageId, { sequence, fraction: data.progress });
      this.applyProgress({ owner, peer, id: messageId, progress: data.progress, viewSequence });
    } catch (error) { void this.failure(error); }
  }

  private action(action: Action | NativeFileAction, family: 'chat' | 'files' = 'chat', completed?: (view: ChatView) => void): Promise<void> {
    const context = this.context();
    if (!context || this.disposed || this.pending >= 16) return Promise.reject(new Error('chat-unavailable'));
    this.synchronize(context);
    const peer = 'peer' in action ? id(action.peer) : null;
    if (peer && !context.peers.includes(peer)) return Promise.reject(new Error('chat-unavailable'));
    if (action.kind === 'send-dropped-files' && action.generation !== context.generation) return Promise.reject(new Error('chat-cancelled'));
    if (action.kind === 'send-text' && (!action.text.trim() || action.text.length > 4000)) return Promise.reject(new Error('chat-invalid-text'));
    if ('id' in action) id(action.id, 512);
    const revision = this.revision;
    this.pending++;
    const task = this.tail.then(async () => {
      if (!this.current(context, revision) || (peer && !this.context()?.peers.includes(peer))) throw new Error('chat-cancelled');
      const identity = { generation: context.generation, owner: context.owner };
      const result = await this.request(action.kind === 'send-dropped-files'
        ? { ...identity, kind: action.kind, peer: action.peer, dropId: action.dropId }
        : { ...identity, kind: family, action });
      if (!this.current(context, revision)) throw new Error('chat-cancelled');
      if (family === 'files' && result.kind === 'file-cancelled') return;
      if (action.kind === 'ready') {
        if (result.kind !== 'chat-ready' || result.owner !== context.owner) throw invalid();
      } else {
        if (result.kind !== 'chat' || object(result.data).peer !== peer) throw invalid();
        this.presentation(context, result.data, integer(result.eventSequence));
        completed?.(decodeChatView(result.data));
      }
    }).catch(async error => {
      if (this.current(context, revision) && !(error instanceof Error && error.message === 'chat-cancelled')) await this.failure(error);
      throw error;
    }).finally(() => { this.pending--; });
    this.tail = task.catch(() => undefined);
    return task;
  }

  initialize(): Promise<void> { return this.action({ kind: 'ready' }); }
  read(peer: string): Promise<void> { return this.action({ kind: 'read', peer }); }
  open(peer: string): Promise<void> { return this.action({ kind: 'open', peer }); }
  sendText(peer: string, text: string): Promise<void> { return this.action({ kind: 'send-text', peer, text }); }
  markRead(peer: string): Promise<void> {
    const context = this.context();
    if (!context || this.disposed) return Promise.reject(new Error('chat-unavailable'));
    this.synchronize(context);
    id(peer);
    const previous = this.views.get(peer);
    if (!context.peers.includes(peer)) {
      if (previous) previous.read = null;
      return Promise.reject(new Error('chat-unavailable'));
    }
    if (previous?.read) return previous.read;
    const task: Promise<void> = this.action({ kind: 'mark-read', peer }, 'chat', view => {
      const current = this.views.get(peer);
      if (current?.read === task && !readCompatible(view, current.view, true)) current.read = null;
    }).catch(error => {
      const current = this.views.get(peer);
      if (current?.read === task) current.read = null;
      throw error;
    });
    if (previous) previous.read = task;
    return task;
  }
  remove(peer: string, messageId: string): Promise<void> { return this.action({ kind: 'delete', peer, id: messageId }); }
  clear(peer: string): Promise<void> { return this.action({ kind: 'clear', peer }); }
  repin(peer: string): Promise<void> { return this.action({ kind: 'repin-key', peer }); }
  files(action: NativeFileAction): Promise<void> { return this.action(action, 'files'); }
  async previewFile(peer: string, messageId: string): Promise<string | null> {
    const context = this.context();
    if (!context || this.disposed) throw new Error('chat-unavailable');
    this.synchronize(context);
    id(peer); id(messageId, 512);
    if (!context.peers.includes(peer)) throw new Error('chat-unavailable');
    const revision = this.revision;
    try {
      const result = await this.request({ kind: 'files', generation: context.generation, owner: context.owner, action: { kind: 'preview', peer, id: messageId } });
      if (!this.current(context, revision) || !this.context()?.peers.includes(peer)) throw new Error('chat-cancelled');
      if (result.kind !== 'file-preview') return null;
      if (typeof result.dataUrl !== 'string' || result.dataUrl.length > 16 * 1024 * 1024
        || !/^data:image\/(png|jpeg|gif|webp|bmp);base64,[A-Za-z0-9+/]+={0,2}$/.test(result.dataUrl)) throw invalid();
      return result.dataUrl;
    } catch (error) {
      const message = error instanceof Error ? error.message : '';
      if (message === 'chat-protocol-invalid' || message === 'account-protocol-invalid') {
        if (this.current(context, revision)) await this.failure(error);
        throw error;
      }
      if (message === 'chat-cancelled' || this.disposed || this.revision !== revision) throw new Error('chat-cancelled');
      return null;
    }
  }
  async cancelFile(peer: string, messageId: string): Promise<{ saved: boolean }> {
    const context = this.context();
    if (!context || this.disposed || this.cancellations >= 8) throw new Error('chat-unavailable');
    this.synchronize(context);
    id(peer); id(messageId, 512);
    if (!context.peers.includes(peer)) throw new Error('chat-unavailable');
    const revision = this.revision;
    this.cancellations++;
    try {
      const result = await this.request({ kind: 'cancel-file', generation: context.generation, owner: context.owner, peer, id: messageId });
      if (!this.current(context, revision) || !this.context()?.peers.includes(peer)) throw new Error('chat-cancelled');
      if (result.kind !== 'file-transfer-cancelled') throw invalid();
      const saved = flag(result.saved), view = decodeChatView(result.data);
      const message = view.messages.find(message => message.id === messageId);
      if (view.owner !== context.owner || view.peer !== peer || message?.senderId !== peer || !message.file
        || (message.file.savedPath !== null) !== saved) throw invalid();
      this.presentation(context, view, integer(result.eventSequence));
      return { saved };
    } catch (error) {
      if (this.current(context, revision) && !(error instanceof Error && error.message === 'chat-cancelled')) await this.failure(error);
      throw error;
    } finally { this.cancellations--; }
  }
  diagnostics(peer: string): { connectedAt: null; lastRttMs: null; reconnects: number; route: ChatView['route'] } {
    return { connectedAt: null, lastRttMs: null, reconnects: 0, route: this.context()?.online ? this.views.get(peer)?.view.route ?? 'unknown' : 'unknown' };
  }
  close(): void { this.revision++; this.views.clear(); this.owner = null; }
  dispose(): void { this.close(); this.disposed = true; }
}
