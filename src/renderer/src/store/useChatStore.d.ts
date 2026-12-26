import type { ChatMessage } from '../chat/types';
export type ChatRoute = 'p2p' | 'turn' | 'signalr' | 'offline' | 'unknown';
export interface ChatKeyState {
    ownFingerprint: string | null;
    fingerprint: string | null;
    changed: boolean;
    previousFingerprint: string | null;
    pendingFingerprint: string | null;
}
interface ChatState {
    selectedFriendId: string | null;
    messages: Record<string, ChatMessage[]>;
    loaded: Record<string, boolean>;
    connections: Record<string, boolean>;
    routes: Record<string, ChatRoute>;
    keyStates: Record<string, ChatKeyState>;
    unread: Record<string, boolean>;
    selectFriend: (friendId: string | null) => void;
    markUnread: (friendId: string) => void;
    markRead: (friendId: string) => void;
    load: (ownerId: string, friendId: string) => Promise<void>;
    upsert: (message: ChatMessage) => Promise<void>;
    updateFileProgress: (conversationId: string, messageId: string, progress: number) => void;
    updateDeliveries: (ownerId: string, friendId: string, messageIds: string[], delivery: ChatMessage['delivery']) => Promise<void>;
    remove: (ownerId: string, friendId: string, messageId: string) => Promise<void>;
    setConnection: (friendId: string, connected: boolean) => void;
    setRoute: (friendId: string, route: ChatRoute) => void;
    cleanup: (ownerId: string) => Promise<void>;
    reset: () => void;
}
export declare const useChatStore: import("zustand").UseBoundStore<import("zustand").StoreApi<ChatState>>;
export {};
