import type { ChatMessage } from './types';
export declare function loadConversation(ownerId: string, conversationId: string): Promise<ChatMessage[]>;
export declare function saveMessage(message: ChatMessage): Promise<void>;
export declare function deleteMessage(ownerId: string, id: string): Promise<void>;
export declare function loadPending(ownerId: string): Promise<ChatMessage[]>;
export declare function pruneExpired(ownerId: string): Promise<void>;
