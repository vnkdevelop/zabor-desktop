import type { chatPeer as OriginalService } from '../services/chatPeer';
import { prototypeFacade } from './prototype';
import { ChatClient } from './chat-client';
import type { AccountClient } from './account-client';
import { presentNativeChat, presentNativeChatFileProgress, useChatStore } from './chat-store';
import { useAppStore } from '../store/useAppStore';
import type { ChatMessage } from '../chat/types';

export type * from '../services/chatPeer';

let installed: ChatClient | null = null;
export const nativeChatClient = (): ChatClient => {
  if (!installed) throw new Error('native-chat-unavailable');
  return installed;
};

export function operateNativeChatFile(message: ChatMessage): Promise<void> {
  if (message.ownerId !== useAppStore.getState().currentUser?.id || !message.file) return Promise.reject(new Error('chat-cancelled'));
  const incomingUncachedImage = message.senderId === message.conversationId
    && !message.file.savedPath
    && !message.file.storedName
    && IMAGE_PATTERN.test(message.file.name)
    && message.file.size <= AUTO_CACHE_IMAGE_LIMIT
    && (message.file.transferState === 'missing' || message.file.transferState === 'failed');
  const kind = message.file.savedPath ? 'reveal' : message.file.storedName ? 'save' : incomingUncachedImage ? 'cache' : 'request';
  if ((kind === 'request' || kind === 'cache') && message.senderId !== message.conversationId) return Promise.reject(new Error('chat-cancelled'));
  return nativeChatClient().files({ kind, peer: message.conversationId, id: message.id });
}

const IMAGE_PATTERN = /\.(png|jpe?g|gif|webp|bmp)$/i;
const AUTO_CACHE_IMAGE_LIMIT = 10 * 1024 * 1024;
const PASTED_IMAGE_LIMIT = 16 * 1024 * 1024;

function pastedImageName(file: File): string {
  const raw = file.name.trim().replace(/[\u0000-\u001f\u007f-\u009f/\\]/g, '_');
  if (raw && IMAGE_PATTERN.test(raw) && raw.toLowerCase() !== 'image.png' && raw.toLowerCase() !== 'blob') {
    return raw;
  }
  const mime = file.type.toLowerCase();
  const ext = mime === 'image/jpeg' || mime === 'image/jpg' ? 'jpg'
    : mime === 'image/webp' ? 'webp'
    : mime === 'image/gif' ? 'gif'
    : mime === 'image/bmp' ? 'bmp'
    : 'png';
  const now = new Date();
  const pad = (value: number) => String(value).padStart(2, '0');
  const stamp = `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}-${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`;
  return `image-${stamp}.${ext}`;
}

async function fileToBase64(file: File): Promise<string> {
  const bytes = new Uint8Array(await file.arrayBuffer());
  const step = 0x8000;
  let binary = '';
  for (let offset = 0; offset < bytes.length; offset += step) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + step));
  }
  return btoa(binary);
}

export async function previewNativeChatFile(message: ChatMessage): Promise<string | null> {
  if (message.ownerId !== useAppStore.getState().currentUser?.id || !message.file?.storedName
    || !IMAGE_PATTERN.test(message.file.name)) return null;
  try { return await nativeChatClient().previewFile(message.conversationId, message.id); } catch { return null; }
}

export function installNativeChat(account: AccountClient): () => void {
  if (installed) throw new Error('native-chat-already-installed');
  const client = new ChatClient(request => account.chatRequest(request), () => account.chatContext(), presentNativeChat, error => account.chatFailure(error), () => useChatStore.getState().reset(), presentNativeChatFileProgress);
  installed = client;
  const events = account.onChatPresentation((context, data, sequence) => client.event(context, data, sequence));
  const progress = account.onChatFileProgress((context, data, sequence) => client.progressEvent(context, data, sequence));
  const connection = account.onConnectionUpdate(connected => {
    if (!account.chatContext()) { client.close(); useChatStore.getState().reset(); }
    else if (!connected) for (const peer of Object.keys(useChatStore.getState().connections)) useChatStore.getState().setConnection(peer, false);
    else if (account.isSessionReady()) {
      const selected = useChatStore.getState().selectedFriendId;
      if (selected && account.chatContext()?.peers.includes(selected)) void client.open(selected).catch(() => undefined);
    }
  });
  return () => { events(); progress(); connection(); client.dispose(); useChatStore.getState().reset(); if (installed === client) installed = null; };
}

export const chatPeer: Pick<typeof OriginalService, keyof typeof OriginalService> = prototypeFacade<Pick<typeof OriginalService, keyof typeof OriginalService>>({
  initialize: () => nativeChatClient().initialize(),
  open: peer => nativeChatClient().open(peer),
  sendText: (peer, text) => nativeChatClient().sendText(peer, text),
  sendFiles: peer => nativeChatClient().files({ kind: 'pick-and-send', peer }),
  sendPastedImage: async (peer, file) => {
    if (!file || file.size <= 0 || file.size > PASTED_IMAGE_LIMIT) throw new Error('chat-cancelled');
    const name = pastedImageName(file);
    const dataBase64 = await fileToBase64(file);
    await nativeChatClient().files({ kind: 'send-pasted-image', peer, name, dataBase64 });
  },
  cacheFile: message => {
    if (message.ownerId !== useAppStore.getState().currentUser?.id || !message.file
      || message.senderId !== message.conversationId || message.file.storedName
      || (message.file.transferState !== 'missing' && message.file.transferState !== 'failed')
      || message.file.size > AUTO_CACHE_IMAGE_LIMIT
      || !IMAGE_PATTERN.test(message.file.name)) {
      return Promise.reject(new Error('chat-cancelled'));
    }
    return nativeChatClient().files({ kind: 'cache', peer: message.conversationId, id: message.id });
  },
  requestFile: (message, saveTo) => {
    if (saveTo !== undefined || message.ownerId !== useAppStore.getState().currentUser?.id || !message.file
      || message.senderId !== message.conversationId) return Promise.reject(new Error('chat-cancelled'));
    return nativeChatClient().files({ kind: 'request', peer: message.conversationId, id: message.id });
  },
  cancelDownload: async message => {
    if (message.ownerId !== useAppStore.getState().currentUser?.id || !message.file
      || message.senderId !== message.conversationId) throw new Error('chat-cancelled');
    await nativeChatClient().cancelFile(message.conversationId, message.id);
  },
  clearFile: message => {
    if (message.ownerId !== useAppStore.getState().currentUser?.id || !message.file) return Promise.reject(new Error('chat-cancelled'));
    return nativeChatClient().files({ kind: 'clear', peer: message.conversationId, id: message.id });
  },
  markVisibleAsRead: peer => nativeChatClient().markRead(peer),
  deleteLocal: message => {
    if (message.ownerId !== useAppStore.getState().currentUser?.id) return Promise.reject(new Error('chat-cancelled'));
    return nativeChatClient().remove(message.conversationId, message.id);
  },
  repinKey: peer => nativeChatClient().repin(peer),
  clearConversation: peer => nativeChatClient().clear(peer),
  previewFile: message => previewNativeChatFile(message),
  keepWarm: () => undefined,
  preconnect: () => undefined,
  close: () => { installed?.close(); useChatStore.getState().reset(); },
  getDiagnostics: peer => installed?.diagnostics(peer) ?? ({ connectedAt: null, lastRttMs: null, reconnects: 0, route: 'unknown' })
});
