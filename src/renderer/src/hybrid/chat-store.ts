import { create } from 'zustand';
import type { useChatStore as OriginalStore } from '../store/useChatStore';
import { useAppStore } from '../store/useAppStore';
import type { ChatFileProgress, ChatView } from './chat-client';
import { nativeChatClient } from './chatPeer';
import { deniedAsync } from './prototype';
import { clearAllCachedPreviews } from '../components/Chat/previewCache';

export type { ChatRoute } from '../store/useChatStore';
const empty = () => ({ selectedFriendId: null, messages: {}, loaded: {}, connections: {}, routes: {}, keyStates: {}, unread: {} });

export const useChatStore: typeof OriginalStore = create<ReturnType<typeof OriginalStore.getState>>((set) => ({
  ...empty(),
  selectFriend: selectedFriendId => set(state => ({ selectedFriendId, unread: selectedFriendId ? { ...state.unread, [selectedFriendId]: false } : state.unread })),
  markUnread: peer => set(state => ({ unread: { ...state.unread, [peer]: true } })),
  markRead: peer => set(state => ({ unread: { ...state.unread, [peer]: false } })),
  load: async (owner, peer) => { if (useAppStore.getState().currentUser?.id === owner) await nativeChatClient().read(peer); },
  upsert: deniedAsync,
  updateFileProgress: () => { throw new Error('native-chat-presentation-only'); },
  updateDeliveries: deniedAsync,
  remove: async (owner, peer, messageId) => { if (useAppStore.getState().currentUser?.id === owner) await nativeChatClient().remove(peer, messageId); },
  setConnection: (peer, connected) => set(state => ({ connections: { ...state.connections, [peer]: connected } })),
  setRoute: (peer, route) => set(state => ({ routes: { ...state.routes, [peer]: route } })),
  cleanup: deniedAsync,
  reset: () => { clearAllCachedPreviews(); set(empty()); },
}));

export function presentNativeChat(view: ChatView): void {
  const account = useAppStore.getState();
  if (account.currentUser?.id !== view.owner || !account.friends.some(friend => friend.id === view.peer)) return;
  useChatStore.setState(state => {
    const keyStates = { ...state.keyStates, [view.peer]: {
      ownFingerprint: view.ownKeyFingerprint ?? null,
      fingerprint: view.keyFingerprint ?? null,
      changed: Boolean(view.keyChanged),
      previousFingerprint: view.previousKeyFingerprint ?? null,
      pendingFingerprint: view.pendingKeyFingerprint ?? null
    } };
    if (view.ownKeyFingerprint) {
      const own = keyStates[view.owner];
      keyStates[view.owner] = {
        ownFingerprint: view.ownKeyFingerprint,
        fingerprint: own?.fingerprint ?? null,
        changed: own?.changed ?? false,
        previousFingerprint: own?.previousFingerprint ?? null,
        pendingFingerprint: own?.pendingFingerprint ?? null
      };
    }
    return { messages: { ...state.messages, [view.peer]: view.messages },
      loaded: { ...state.loaded, [`${view.owner}:${view.peer}`]: true },
      connections: { ...state.connections, [view.peer]: view.connected }, routes: { ...state.routes, [view.peer]: view.route },
      keyStates,
      unread: { ...state.unread, [view.peer]: view.messages.some(message => message.senderId === view.peer && message.delivery !== 'read') } };
  });
}

export function presentNativeChatFileProgress(value: ChatFileProgress): void {
  const account = useAppStore.getState();
  if (account.currentUser?.id !== value.owner || !account.friends.some(friend => friend.id === value.peer)) return;
  useChatStore.setState(state => {
    const messages = state.messages[value.peer];
    const message = messages?.find(message => message.id === value.id);
    if (message?.senderId !== value.peer || !message.file || message.file.transferState !== 'transferring'
      || message.file.storedName || message.file.savedPath || value.progress <= message.file.progress) return state;
    return { messages: { ...state.messages, [value.peer]: messages.map(item => item === message
      ? { ...item, file: { ...message.file!, progress: value.progress } } : item) } };
  });
}
