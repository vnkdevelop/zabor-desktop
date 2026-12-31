import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { DownloadSimple, ArrowSquareOut, File, Paperclip, PaperPlaneRight, Trash, Copy, Broom, PhoneCall, X, Info, DotsThreeVertical, Key, CaretUp, CaretDown, Image as ImageIcon } from '@phosphor-icons/react';
import { useTranslation } from 'react-i18next';
import { useAppStore, type User } from '../../store/useAppStore';
import { useChatStore } from '../../store/useChatStore';
import type { ChatMessage } from '../../chat/types';
import { chatPeer } from '../../services/chatPeer';
import { animate, play, utils, springs, EASE_OUT, EASE_IN, DUR, prefersReducedMotion } from '../../lib/anime';
import { KeyFigures, shortKeyCode } from '../Shared/KeyFigures';
import { ImageLightbox } from './ImageLightbox';
import { clearPeerCachedPreviews, deleteCachedPreview, getCachedPreview, putCachedPreview } from './previewCache';

interface ChatPanelProps {
  currentUser: User;
  friend: User;
  onCall: () => void;
  onOpenProfile?: () => void;
}

const EMPTY_MESSAGES: ChatMessage[] = [];
const BASE_INPUT_HEIGHT = 44;
const MAX_INPUT_HEIGHT = 132;

function computeChatInputHeight(scrollHeight: number): number {
  const lines = Math.max(1, Math.round((scrollHeight - 24) / 20));
  if (lines < 3) return BASE_INPUT_HEIGHT;
  const step = Math.min(3, Math.floor(lines / 3));
  if (step === 1) return 74;
  if (step === 2) return 104;
  return MAX_INPUT_HEIGHT;
}

function formatSize(bytes: number, unit: (key: string) => string): string {
  if (bytes < 1024) return `${bytes} ${unit('chat.units.b')}`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} ${unit('chat.units.kb')}`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} ${unit('chat.units.mb')}`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(1)} ${unit('chat.units.gb')}`;
}

export function chatErrorKey(error: unknown): string {
  const code = error instanceof Error
    ? error.message
    : typeof error === 'string'
      ? error
      : error && typeof error === 'object'
        ? `${String((error as Record<string, unknown>).code ?? '')} ${String((error as Record<string, unknown>).key ?? '')}`
        : '';
  return code.includes('storage_locked') || code.includes('busy') ? 'chat.errors.storageLocked'
    : code.includes('storage_full') ? 'chat.errors.storageFull'
    : code.includes('key_changed') || code.includes('chat-key-changed') ? 'chat.errors.keyChanged'
    : code.includes('epoch_mismatch') ? 'chat.errors.epochMismatch'
    : code.includes('protocol_incompatible') ? 'chat.errors.protocolIncompatible'
    : code.includes('offline_queue_full') ? 'chat.errors.offlineQueueFull'
    : code.includes('offline_recipient_unsupported') ? 'chat.errors.offlineRecipientUnsupported'
    : 'chat.errors.storageCorrupt';
}

const IMAGE_FILE_PATTERN = /\.(png|jpe?g|gif|webp|bmp)$/i;
const AUTO_CACHE_IMAGE_LIMIT = 10 * 1024 * 1024;

const MessageText = memo(function MessageText({ text }: { text: string }) {
  return <p className="text-white text-sm whitespace-pre-wrap break-words select-text cursor-default">{renderMessageContent(text)}</p>;
});
const PASTED_IMAGE_MIME_TYPES = new Set(['image/png', 'image/jpeg', 'image/jpg', 'image/gif', 'image/webp', 'image/bmp']);
const MAX_PASTED_IMAGES_PER_PASTE = 5;

function extractClipboardImages(data: ClipboardEvent['clipboardData']): File[] {
  if (!data) return [];
  const images: File[] = [];
  if (data.items && data.items.length > 0) {
    for (const item of Array.from(data.items)) {
      if (item.kind !== 'file') continue;
      const file = item.getAsFile();
      if (!file) continue;
      if (PASTED_IMAGE_MIME_TYPES.has(file.type.toLowerCase()) || IMAGE_FILE_PATTERN.test(file.name)) {
        images.push(file);
        if (images.length >= MAX_PASTED_IMAGES_PER_PASTE) break;
      }
    }
  }
  if (images.length === 0 && data.files && data.files.length > 0) {
    for (const file of Array.from(data.files)) {
      if (PASTED_IMAGE_MIME_TYPES.has(file.type.toLowerCase()) || IMAGE_FILE_PATTERN.test(file.name)) {
        images.push(file);
        if (images.length >= MAX_PASTED_IMAGES_PER_PASTE) break;
      }
    }
  }
  return images;
}

function nextCleanupLocalLabel(): string {
  const now = new Date();
  const next = new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth() + 1, 1, 0, 0, 0));
  return next.toLocaleString([], { year: 'numeric', month: 'long', day: 'numeric', hour: '2-digit', minute: '2-digit' });
}

function isImageMessage(message: ChatMessage): boolean {
  return message.kind === 'file' && Boolean(message.file && IMAGE_FILE_PATTERN.test(message.file.name));
}

function copyTextFallback(text: string): boolean {
  try {
    const area = document.createElement('textarea');
    area.value = text;
    area.setAttribute('readonly', '');
    area.style.position = 'fixed';
    area.style.left = '-9999px';
    area.style.top = '0';
    area.style.opacity = '0';
    document.body.appendChild(area);
    const selection = document.getSelection();
    const previous = selection && selection.rangeCount > 0 ? selection.getRangeAt(0) : null;
    area.focus();
    area.select();
    area.setSelectionRange(0, text.length);
    let copied = false;
    try { copied = document.execCommand('copy'); } catch { copied = false; }
    area.remove();
    try {
      if (previous && selection && previous.startContainer.isConnected) {
        selection.removeAllRanges();
        selection.addRange(previous);
      }
    } catch { }
    return copied;
  } catch {
    return false;
  }
}

export async function copyText(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch { }
  return copyTextFallback(text);
}

function renderMessageContent(text: string) {
  if (!text) return null;
  const regex = /(https?:\/\/[^\s<]+|www\.[^\s<]+)/gi;
  const parts: Array<{ type: 'text' | 'link'; content: string; url?: string }> = [];
  let lastIndex = 0;
  let match: RegExpExecArray | null;

  while ((match = regex.exec(text)) !== null) {
    const matchStart = match.index;
    if (matchStart > lastIndex) {
      parts.push({ type: 'text', content: text.slice(lastIndex, matchStart) });
    }

    let rawUrl = match[0];
    let trailingPunctuation = '';

    while (rawUrl.length > 0) {
      const lastChar = rawUrl[rawUrl.length - 1];
      if (['.', ',', ';', ':', '!', '?', ']', '>', '"', "'"].includes(lastChar)) {
        trailingPunctuation = lastChar + trailingPunctuation;
        rawUrl = rawUrl.slice(0, -1);
      } else if (lastChar === ')') {
        const openCount = (rawUrl.match(/\(/g) || []).length;
        const closeCount = (rawUrl.match(/\)/g) || []).length;
        if (closeCount > openCount) {
          trailingPunctuation = lastChar + trailingPunctuation;
          rawUrl = rawUrl.slice(0, -1);
        } else {
          break;
        }
      } else {
        break;
      }
    }

    if (rawUrl.length > 0 && rawUrl.length <= 2048) {
      const href = /^https?:\/\//i.test(rawUrl) ? rawUrl : `https://${rawUrl}`;
      let allowed = false;
      try {
        const parsed = new URL(href);
        allowed = (parsed.protocol === 'http:' || parsed.protocol === 'https:') && Boolean(parsed.hostname);
      } catch { allowed = false; }
      if (allowed) {
        parts.push({ type: 'link', content: rawUrl, url: href });
      } else {
        parts.push({ type: 'text', content: match[0] });
        lastIndex = match.index + match[0].length;
        continue;
      }
    } else if (rawUrl.length > 0) {
      parts.push({ type: 'text', content: match[0] });
      lastIndex = match.index + match[0].length;
      continue;
    }

    if (trailingPunctuation) {
      parts.push({ type: 'text', content: trailingPunctuation });
    }

    lastIndex = match.index + match[0].length;
  }

  if (lastIndex < text.length) {
    parts.push({ type: 'text', content: text.slice(lastIndex) });
  }

  return parts.map((part, index) => {
    if (part.type === 'link' && part.url) {
      return (
        <a
          key={index}
          href={part.url}
          onClick={event => {
            event.preventDefault();
            event.stopPropagation();
            if (part.url) {
              if (window.windowControls?.openExternalUrl) {
                void window.windowControls.openExternalUrl(part.url);
              } else {
                window.open(part.url, '_blank', 'noopener,noreferrer');
              }
            }
          }}
          draggable={false}
          className="text-blue-400 hover:text-blue-300 underline underline-offset-2 break-all cursor-pointer transition-colors select-text"
          title={part.url}
          target="_blank"
          rel="noopener noreferrer"
        >
          {part.content}
        </a>
      );
    }
    return <span key={index} className="select-text cursor-default">{part.content}</span>;
  });
}

export function ChatPanel({ currentUser, friend, onCall, onOpenProfile }: ChatPanelProps) {
  const { t } = useTranslation();
  const handleOpenProfile = () => {
    if (onOpenProfile) {
      onOpenProfile();
    } else {
      useAppStore.getState().setSelectedProfileUser(friend, 'friends');
      useAppStore.getState().setModal('profile', true);
    }
  };
  const storedMessages = useChatStore(state => state.messages[friend.id]);
  const messages = storedMessages ?? EMPTY_MESSAGES;
  const connected = useChatStore(state => state.connections[friend.id] ?? false);
  const route = useChatStore(state => state.routes[friend.id] ?? 'unknown');
  const [value, setValue] = useState('');
  const [inputHeight, setInputHeight] = useState(BASE_INPUT_HEIGHT);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const mirrorRef = useRef<HTMLTextAreaElement>(null);
  const atBottomRef = useRef(true);
  const scrollPrevLastIdRef = useRef<string | null>(null);
  const scrollFriendRef = useRef<string | null>(null);
  const scrollHydratedRef = useRef(false);
  const expectedScrollTopRef = useRef<number | null>(null);
  const topAnchorRef = useRef<{ id: string; top: number } | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const valueRef = useRef(value);
  valueRef.current = value;

  const captureTopAnchor = useCallback((container: HTMLDivElement) => {
    const list = listRef.current;
    if (!list) {
      topAnchorRef.current = null;
      return;
    }
    const containerTop = container.getBoundingClientRect().top;
    const nodes = list.querySelectorAll<HTMLElement>('[data-msg-id]');
    for (const node of nodes) {
      const rect = node.getBoundingClientRect();
      if (rect.bottom > containerTop) {
        const msgId = node.getAttribute('data-msg-id');
        if (msgId) {
          topAnchorRef.current = { id: msgId, top: rect.top - containerTop };
          return;
        }
      }
    }
    topAnchorRef.current = null;
  }, []);

  const restoreTopAnchor = useCallback((container: HTMLDivElement) => {
    const anchor = topAnchorRef.current;
    const list = listRef.current;
    if (!anchor || !list) return;
    const node = list.querySelector<HTMLElement>(`[data-msg-id="${CSS.escape(anchor.id)}"]`);
    if (!node) return;
    const containerTop = container.getBoundingClientRect().top;
    const currentTop = node.getBoundingClientRect().top - containerTop;
    const diff = currentTop - anchor.top;
    if (Math.abs(diff) >= 1) {
      container.scrollTop += diff;
      expectedScrollTopRef.current = container.scrollTop;
    }
    topAnchorRef.current = { id: anchor.id, top: anchor.top };
  }, []);

  const pinToBottom = useCallback((container: HTMLDivElement) => {
    container.scrollTop = container.scrollHeight;
    expectedScrollTopRef.current = container.scrollTop;
    topAnchorRef.current = null;
  }, []);

  const updateInputHeight = useCallback(() => {
    const textarea = textareaRef.current;
    const mirror = mirrorRef.current;
    if (!textarea || !mirror) return;

    const text = valueRef.current;
    if (!text) {
      setInputHeight(BASE_INPUT_HEIGHT);
      return;
    }

    const clientWidth = textarea.clientWidth;
    if (clientWidth > 0) {
      mirror.style.width = `${clientWidth}px`;
    }
    mirror.value = text;
    const targetHeight = computeChatInputHeight(mirror.scrollHeight);
    setInputHeight(prev => (prev !== targetHeight ? targetHeight : prev));
  }, []);

  useLayoutEffect(() => {
    updateInputHeight();
  }, [value, updateInputHeight]);

  useEffect(() => {
    const textarea = textareaRef.current;
    if (!textarea) return;

    const handleResize = () => {
      updateInputHeight();
    };

    window.addEventListener('resize', handleResize);
    const resizeObserver = typeof ResizeObserver !== 'undefined'
      ? new ResizeObserver(handleResize)
      : null;
    resizeObserver?.observe(textarea);

    return () => {
      window.removeEventListener('resize', handleResize);
      resizeObserver?.disconnect();
    };
  }, [updateInputHeight]);

  useEffect(() => {
    if (atBottomRef.current && scrollRef.current) pinToBottom(scrollRef.current);
  }, [inputHeight, pinToBottom]);
  const [dragging, setDragging] = useState(false);
  const [droppedFiles, setDroppedFiles] = useState<File[]>([]);
  const dragDepth = useRef(0);
  const [menu, setMenu] = useState<{ x: number; y: number; message: ChatMessage; selectedText?: string } | null>(null);
  const bottomRef = useRef<HTMLDivElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const sendRef = useRef<HTMLButtonElement>(null);
  const staggerFriendRef = useRef<string | null>(null);
  const prevLenRef = useRef(0);
  const prevLastIdRef = useRef<string | null>(null);
  const lastMessageId = messages.length ? messages[messages.length - 1].id : null;
  const [chatMenu, setChatMenu] = useState(false);
  const [confirmClear, setConfirmClear] = useState(false);
  const [imagePreviewId, setImagePreviewId] = useState<string | null>(null);
  const [keyOpen, setKeyOpen] = useState(false);
  const [keyDetails, setKeyDetails] = useState(false);
  const keyState = useChatStore(state => state.keyStates[friend.id]);
  const [previews, setPreviews] = useState<Record<string, string>>({});
  const [previewFailures, setPreviewFailures] = useState<Record<string, true>>({});
  const [collapsedPreviews, setCollapsedPreviews] = useState<Record<string, true>>({});
  const [autoCacheTick, setAutoCacheTick] = useState(0);
  const autoCacheAttemptedRef = useRef(new Set<string>());
  const autoCacheInFlightRef = useRef<string | null>(null);
  const previewInFlight = useRef<string | null>(null);
  const previewAlive = useRef(true);
  const activeFriendRef = useRef(friend.id);
  activeFriendRef.current = friend.id;

  useEffect(() => { void chatPeer.open(friend.id); }, [friend.id]);
  useEffect(() => () => chatPeer.keepWarm(friend.id), [friend.id]);
  useEffect(() => {
    previewAlive.current = true;
    return () => { previewAlive.current = false; };
  }, []);
  useEffect(() => {
    previewInFlight.current = null;
    setPreviews({});
    setPreviewFailures({});
    setCollapsedPreviews({});
    autoCacheAttemptedRef.current.clear();
    autoCacheInFlightRef.current = null;
    setImagePreviewId(null);
    setChatMenu(false);
    setConfirmClear(false);
    setKeyOpen(false);
    setKeyDetails(false);
  }, [friend.id]);
  useEffect(() => {
    if (messages.length !== 0) return;
    previewInFlight.current = null;
    clearPeerCachedPreviews(currentUser.id, friend.id);
    setPreviews({});
    setPreviewFailures({});
    setCollapsedPreviews({});
    autoCacheAttemptedRef.current.clear();
    autoCacheInFlightRef.current = null;
    setImagePreviewId(null);
  }, [currentUser.id, friend.id, messages.length]);
  const prevConnectedRef = useRef(connected);
  const prevAutoCacheFriendRef = useRef(friend.id);
  useEffect(() => {
    const friendChanged = prevAutoCacheFriendRef.current !== friend.id;
    const reconnected = !prevConnectedRef.current && connected;
    prevAutoCacheFriendRef.current = friend.id;
    prevConnectedRef.current = connected;
    if (!connected || (!friendChanged && !reconnected)) return;
    autoCacheAttemptedRef.current.clear();
    setAutoCacheTick(tick => tick + 1);
  }, [connected, friend.id]);
  useEffect(() => {
    if (!connected || (route !== 'p2p' && route !== 'turn') || autoCacheInFlightRef.current) return;
    const next = messages.find(message =>
      isImageMessage(message)
      && message.senderId === friend.id
      && Boolean(message.file)
      && !message.file!.storedName
      && message.file!.transferState === 'missing'
      && !message.file!.cacheCleared
      && message.file!.size <= AUTO_CACHE_IMAGE_LIMIT
      && !autoCacheAttemptedRef.current.has(message.id)
    );
    if (!next) return;
    const peer = friend.id;
    autoCacheAttemptedRef.current.add(next.id);
    autoCacheInFlightRef.current = next.id;
    void chatPeer.cacheFile(next).catch(() => undefined).finally(() => {
      if (autoCacheInFlightRef.current === next.id) autoCacheInFlightRef.current = null;
      if (previewAlive.current && activeFriendRef.current === peer) {
        setAutoCacheTick(tick => tick + 1);
      }
    });
  }, [friend.id, connected, route, messages, autoCacheTick]);
  useEffect(() => {
    const handlePaste = (event: ClipboardEvent) => {
      if (confirmClear || keyOpen || imagePreviewId || droppedFiles.length > 0) return;
      const images = extractClipboardImages(event.clipboardData);
      if (images.length === 0) return;
      event.preventDefault();
      if (keyState?.changed) {
        useAppStore.getState().setSystemToast(t('chat.errors.keyChanged'));
        return;
      }
      const peer = friend.id;
      void (async () => {
        for (const image of images) {
          try {
            await chatPeer.sendPastedImage(peer, image);
          } catch (error) {
            reportChatError(error);
            break;
          }
        }
      })();
    };
    window.addEventListener('paste', handlePaste);
    return () => window.removeEventListener('paste', handlePaste);
  }, [friend.id, confirmClear, keyOpen, imagePreviewId, droppedFiles.length, keyState?.changed, t]);
  useEffect(() => {
    if (imagePreviewId && !messages.some(message => message.id === imagePreviewId)) {
      setImagePreviewId(null);
    }
  }, [messages, imagePreviewId]);
  useEffect(() => {
    if (previewInFlight.current) return;
    const peer = friend.id;
    let message: ChatMessage | undefined;
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      const item = messages[index];
      const storedName = item.file?.storedName;
      if (isImageMessage(item) && storedName && !previews[item.id] && !getCachedPreview(currentUser.id, peer, item.id, storedName) && !previewFailures[item.id]) {
        message = item;
        break;
      }
    }
    if (!message || !message.file?.storedName) return;
    const storedName = message.file.storedName;
    previewInFlight.current = message.id;
    void chatPeer.previewFile(message).then(url => {
      if (previewInFlight.current === message.id) previewInFlight.current = null;
      if (!previewAlive.current || activeFriendRef.current !== peer) return;
      if (url) {
        putCachedPreview(currentUser.id, peer, message!.id, storedName, url, message!.file?.size);
        setPreviews(previous => previous[message!.id] === url ? previous : { ...previous, [message!.id]: url });
      } else {
        setPreviewFailures(previous => previous[message.id] ? previous : { ...previous, [message.id]: true });
      }
    }).catch(() => {
      if (previewInFlight.current === message.id) previewInFlight.current = null;
      if (!previewAlive.current || activeFriendRef.current !== peer) return;
      setPreviewFailures(previous => previous[message.id] ? previous : { ...previous, [message.id]: true });
    });
  }, [messages, previews, previewFailures, friend.id, currentUser.id]);
  useEffect(() => {
    if (!chatMenu) return;
    const close = () => setChatMenu(false);
    window.addEventListener('pointerdown', close);
    return () => window.removeEventListener('pointerdown', close);
  }, [chatMenu]);
  useLayoutEffect(() => {
    const container = scrollRef.current;
    if (!container) return;
    const isFriendSwitch = scrollFriendRef.current !== friend.id;
    const isFirstHydration = !scrollHydratedRef.current && messages.length > 0;
    if (isFriendSwitch || isFirstHydration) {
      scrollFriendRef.current = friend.id;
      scrollHydratedRef.current = messages.length > 0;
      scrollPrevLastIdRef.current = lastMessageId;
      atBottomRef.current = true;
      pinToBottom(container);
      return;
    }
    scrollPrevLastIdRef.current = lastMessageId;
    if (atBottomRef.current) {
      pinToBottom(container);
    } else {
      restoreTopAnchor(container);
    }
  }, [friend.id, messages, lastMessageId, pinToBottom, restoreTopAnchor]);
  useEffect(() => {
    const list = listRef.current;
    if (!list || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      const container = scrollRef.current;
      if (!container) return;
      if (atBottomRef.current) {
        pinToBottom(container);
      } else {
        restoreTopAnchor(container);
      }
    });
    observer.observe(list);
    return () => observer.disconnect();
  }, [friend.id, messages.length > 0, pinToBottom, restoreTopAnchor]);
  useLayoutEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    if (prefersReducedMotion()) { utils.set(el, { opacity: 1 }); return; }
    utils.set(el, { opacity: 0 });
    void play(el, { opacity: [0, 1], duration: 140, ease: EASE_OUT });
  }, []);
  useLayoutEffect(() => {
    const container = scrollRef.current;
    if (!container) return;
    const total = messages.length;
    const appended = lastMessageId !== prevLastIdRef.current;
    prevLastIdRef.current = lastMessageId;
    const sameFriend = staggerFriendRef.current === friend.id;
    const previousLen = prevLenRef.current;
    staggerFriendRef.current = friend.id;
    prevLenRef.current = total;
    const added = total - previousLen;
    if (!sameFriend || !appended || previousLen === 0 || added <= 0 || added > 3 || prefersReducedMotion()) return;
    const all = Array.from(container.querySelectorAll<HTMLElement>('[data-bubble]'));
    all.slice(-added).forEach(node => {
      const fromX = node.getAttribute('data-dir') === 'out' ? 12 : -12;
      utils.set(node, { opacity: 0, translateX: fromX });
      animate(node, { opacity: [0, 1], translateX: [fromX, 0], duration: DUR.micro, ease: EASE_OUT });
    });
  }, [friend.id, messages.length, lastMessageId]);
  useEffect(() => {
    const markRead = () => { if (document.visibilityState === 'visible') void chatPeer.markVisibleAsRead(friend.id); };
    markRead();
    document.addEventListener('visibilitychange', markRead);
    window.addEventListener('focus', markRead);
    return () => {
      document.removeEventListener('visibilitychange', markRead);
      window.removeEventListener('focus', markRead);
    };
  }, [friend.id, storedMessages]);
  useEffect(() => {
    if (!menu) return;
    const safeMargin = 32;
    const handleMouseMove = (event: MouseEvent) => {
      const element = menuRef.current;
      if (!element) return;
      const rect = element.getBoundingClientRect();
      const isNear = event.clientX >= rect.left - safeMargin
        && event.clientX <= rect.right + safeMargin
        && event.clientY >= rect.top - safeMargin
        && event.clientY <= rect.bottom + safeMargin;
      if (!isNear) setMenu(null);
    };
    const handlePointerDown = (event: PointerEvent) => {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) setMenu(null);
    };
    window.addEventListener('mousemove', handleMouseMove);
    window.addEventListener('pointerdown', handlePointerDown);
    return () => {
      window.removeEventListener('mousemove', handleMouseMove);
      window.removeEventListener('pointerdown', handlePointerDown);
    };
  }, [menu]);

  const canSend = !keyState?.changed && value.trim().length > 0 && value.trim().length <= 4000;
  const status = useMemo(() => connected ? t('chat.connected') : friend.isOnline ? t('chat.connecting') : t('chat.offline'), [connected, friend.isOnline, t]);
  const previewMessage = imagePreviewId ? messages.find(message => message.id === imagePreviewId) ?? null : null;
  const previewUrl = previewMessage?.file?.storedName
    ? (previews[previewMessage.id] ?? getCachedPreview(currentUser.id, friend.id, previewMessage.id, previewMessage.file.storedName) ?? null)
    : null;

  const send = async () => {
    if (!canSend) return;
    const text = value;
    setValue('');
    setInputHeight(BASE_INPUT_HEIGHT);
    void play(sendRef.current, { scale: [0.9, 1], ease: springs.press });
    await chatPeer.sendText(friend.id, text);
  };

  const clearChat = async () => {
    setConfirmClear(false);
    clearPeerCachedPreviews(currentUser.id, friend.id);
    try { await chatPeer.clearConversation(friend.id); } catch (error) { reportChatError(error); }
  };

  const reportChatError = (error: unknown) => {
    useAppStore.getState().setSystemToast(t(chatErrorKey(error)));
  };

  const acceptPeerKey = async () => {
    try {
      await chatPeer.repinKey(friend.id);
      setKeyOpen(false);
      setKeyDetails(false);
    } catch (error) {
      reportChatError(error);
    }
  };

  const clearCachedPreview = (messageId: string) => {
    autoCacheAttemptedRef.current.add(messageId);
    deleteCachedPreview(currentUser.id, friend.id, messageId);
    setPreviews(previous => {
      if (!previous[messageId]) return previous;
      const next = { ...previous };
      delete next[messageId];
      return next;
    });
    setPreviewFailures(previous => {
      if (!previous[messageId]) return previous;
      const next = { ...previous };
      delete next[messageId];
      return next;
    });
  };

  const download = async (message: ChatMessage) => {
    const file = message.file;
    if (!file) return;
    const own = message.senderId === currentUser.id;
    if (file.savedPath) {
      if (await window.windowControls.chatFileRevealPath(file.savedPath)) return;
      await useChatStore.getState().upsert({ ...message, file: { ...file, savedPath: null } });
    }
    if (file.storedName) {
      const dest = await window.windowControls.chatFilePickSavePath(file.name);
      if (!dest) return;
      if (await window.windowControls.chatFileSaveTo(file.storedName, dest)) {
        await useChatStore.getState().upsert({ ...message, file: { ...file, savedPath: dest } });
        return;
      }
      if (own) return;
      const cleared: ChatMessage = { ...message, file: { ...file, storedName: null, savedPath: null, transferState: 'missing', progress: 0 } };
      await useChatStore.getState().upsert(cleared);
      await chatPeer.requestFile(cleared, dest);
      return;
    }
    if (own) return;
    const dest = await window.windowControls.chatFilePickSavePath(file.name);
    if (!dest) return;
    await chatPeer.requestFile(message, dest);
  };

  const handleDragEnter = (event: React.DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    dragDepth.current += 1;
    if (event.dataTransfer.types.includes('Files')) setDragging(true);
  };

  const handleDragLeave = (event: React.DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    dragDepth.current -= 1;
    if (dragDepth.current <= 0) {
      dragDepth.current = 0;
      setDragging(false);
    }
  };

  const handleDrop = (event: React.DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    dragDepth.current = 0;
    setDragging(false);
    const files = Array.from(event.dataTransfer.files);
    if (files.length > 0) setDroppedFiles(files);
  };

  const confirmDroppedFiles = async () => {
    const paths = droppedFiles.map(file => window.windowControls.getPathForFile(file)).filter((path): path is string => Boolean(path));
    setDroppedFiles([]);
    try {
      await chatPeer.sendDroppedFiles(friend.id, paths);
    } catch (error) {
      reportChatError(error);
    }
  };

  return (
    <div ref={rootRef} className="absolute inset-3 z-[80] bg-panelBg border border-white/[0.07] border-t-white/[0.14] rounded-panel flex flex-col overflow-hidden" onDragEnter={handleDragEnter} onDragOver={event => event.preventDefault()} onDragLeave={handleDragLeave} onDrop={handleDrop}>
      <div className="h-16 px-4 grid grid-cols-[40px_minmax(0,1fr)_84px] items-center gap-3 border-b border-white/[0.07] shrink-0">
        <div className="group relative flex items-center justify-center" aria-label={t('chat.information')}>
          <Info weight="bold" size={18} className="text-white/30 transition-colors group-hover:text-white/70" />
          <div role="tooltip" className="pointer-events-none absolute left-0 top-[calc(100%+12px)] z-[100] w-64 rounded-[14px] border border-white/[0.07] border-t-white/[0.14] bg-panelBg/95 p-3 text-left opacity-0 backdrop-blur-xl transition-opacity group-hover:opacity-100">
            <div className="text-sm font-medium text-white">{t('chat.retentionHint')}</div>
            <div className="mt-1 text-xs text-textMuted">{t('chat.retentionNext', { time: nextCleanupLocalLabel() })}</div>
            <div className="mt-2 text-[11px] text-white/35">{t('chat.encryptionHint')}</div>
            {connected && route !== 'unknown' && (
              <div className="mt-2 pt-2 border-t border-white/[0.06] text-xs text-primaryText/90 flex items-center gap-1.5">
                <span className="w-1.5 h-1.5 rounded-full bg-primary inline-block"></span>
                <span>{route === 'p2p' ? t('chat.routeP2p') : route === 'turn' ? t('chat.routeTurn') : route === 'offline' ? t('chat.offline') : t('chat.routeRelay')}</span>
              </div>
            )}
          </div>
        </div>
        <div className="min-w-0 flex flex-col items-center justify-center">
          <button
            type="button"
            onClick={handleOpenProfile}
            className="group max-w-full inline-flex items-center justify-center px-2.5 py-0.5 -my-0.5 rounded-lg hover:bg-white/[0.08] active:bg-white/[0.12] active:scale-[0.98] transition-all cursor-pointer select-none"
            title={t('contextMenu.profile', 'профиль')}
          >
            <span className="font-bold text-white group-hover:text-primaryText transition-colors truncate">
              {friend.displayName}
            </span>
          </button>
          <div className="text-xs text-textMuted truncate max-w-full">{status}</div>
        </div>
        <div className="flex items-center justify-end gap-1">
          <div className="relative">
            <button type="button" onClick={() => setChatMenu(open => !open)} className="w-10 h-10 rounded-full bg-surface/70 hover:bg-surfaceHover/80 text-white/70 hover:text-white flex items-center justify-center transition-colors active:scale-95" title={t('chat.more')} aria-label={t('chat.more')}>
              <DotsThreeVertical weight="bold" size={20} />
            </button>
            {chatMenu && (
              <div className="glass-sheet absolute right-0 top-12 z-[130] w-48 py-2 rounded-[14px]" onPointerDown={event => event.stopPropagation()} onClick={event => event.stopPropagation()}>
                <button type="button" onClick={() => { setChatMenu(false); setKeyOpen(true); }} className="w-full text-left px-4 py-2 flex items-center gap-3 text-white font-medium hover:bg-surfaceHover/80 transition-colors select-none">
                  <Key weight="bold" size={16} className={keyState?.changed ? 'text-danger' : 'text-white/80'} />{t('chat.keyButton')}
                </button>
                <button type="button" disabled={messages.length === 0} onClick={() => { setChatMenu(false); setConfirmClear(true); }} className="w-full text-left px-4 py-2 flex items-center gap-3 text-danger font-medium hover:bg-surfaceHover/80 disabled:opacity-40 transition-colors select-none">
                  <Trash weight="bold" size={16} />{t('chat.clearChat')}
                </button>
              </div>
            )}
          </div>
          <button onClick={onCall} disabled={!friend.isOnline} className="w-10 h-10 rounded-full bg-surface/70 hover:bg-surfaceHover/80 disabled:opacity-40 text-success flex items-center justify-center transition-transform active:scale-95" title={t('chat.call')}>
            <PhoneCall weight="bold" size={19} />
          </button>
        </div>
      </div>

      {keyState?.changed && (
        <div className="mx-4 mt-3 rounded-[16px] border border-danger/55 bg-danger/15 backdrop-blur-xl p-4 flex flex-col gap-3 shrink-0">
          <div className="flex items-start gap-3">
            <div className="w-9 h-9 rounded-xl bg-danger/20 border border-danger/40 flex items-center justify-center shrink-0">
              <Key weight="bold" size={19} className="text-danger" />
            </div>
            <div className="min-w-0 flex-1">
              <div className="text-sm font-bold text-white">{t('chat.keyChangedTitle')}</div>
              <div className="mt-1 text-xs leading-relaxed text-white/75">{t('chat.keyChangedExplain')}</div>
            </div>
          </div>
          {keyState.previousFingerprint && keyState.pendingFingerprint && (
            <div className="flex items-center justify-center gap-5 rounded-xl bg-black/25 border border-white/[0.06] py-2.5 px-3">
              <div className="flex flex-col items-center gap-1">
                <span className="text-[11px] text-textMuted">{t('chat.keyWas')}</span>
                <KeyFigures fingerprintHex={keyState.previousFingerprint} size={36} />
                <span className="font-mono text-[10px] text-textMuted">{shortKeyCode(keyState.previousFingerprint)}</span>
              </div>
              <span className="text-white/40 text-sm">→</span>
              <div className="flex flex-col items-center gap-1">
                <span className="text-[11px] text-textMuted">{t('chat.keyNow')}</span>
                <KeyFigures fingerprintHex={keyState.pendingFingerprint} size={36} />
                <span className="font-mono text-[10px] text-white">{shortKeyCode(keyState.pendingFingerprint)}</span>
              </div>
            </div>
          )}
          <div className="flex items-center gap-2">
            <button type="button" onClick={() => void acceptPeerKey()} className="flex-1 py-2.5 px-4 rounded-xl bg-primary/90 hover:opacity-90 text-xs font-bold text-white active:scale-[0.98] transition-all">
              {t('chat.keyRePin')}
            </button>
            <button type="button" onClick={() => setKeyOpen(true)} className="py-2.5 px-4 rounded-xl bg-surface/70 hover:bg-surfaceHover/80 text-xs font-bold text-white active:scale-[0.98] transition-all shrink-0">
              {t('chat.keyDetails')}
            </button>
          </div>
        </div>
      )}

      <div
        ref={scrollRef}
        onScroll={() => {
          const container = scrollRef.current;
          if (!container) return;
          if (expectedScrollTopRef.current !== null && Math.abs(container.scrollTop - expectedScrollTopRef.current) <= 2) {
            expectedScrollTopRef.current = null;
            return;
          }
          expectedScrollTopRef.current = null;
          const isBottom = container.scrollHeight - container.scrollTop - container.clientHeight <= 80;
          atBottomRef.current = isBottom;
          if (isBottom) {
            topAnchorRef.current = null;
          } else {
            captureTopAnchor(container);
          }
        }}
        className="chat-scroll flex-1 min-h-0 overflow-y-auto p-4"
      >
        {messages.length === 0 ? (
          <div className="h-full flex items-center justify-center text-textMuted font-medium">{t('chat.empty')}</div>
        ) : (
          <div ref={listRef} className="flex flex-col gap-2">
            {messages.map(message => {
              const own = message.senderId === currentUser.id;
              const isImg = isImageMessage(message);
              const previewSrc = message.file?.storedName
                ? (previews[message.id] ?? getCachedPreview(currentUser.id, friend.id, message.id, message.file.storedName))
                : undefined;
              const hasImagePreview = Boolean(isImg && previewSrc);
              const isCollapsed = hasImagePreview && Boolean(collapsedPreviews[message.id]);
              const framelessImage = hasImagePreview && !isCollapsed;
              const timeLabel = `${new Date(message.createdAt).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}${own ? ` · ${t(`chat.delivery.${message.delivery}`)}` : ''}`;
              const canRetryInlineImage = Boolean(
                isImg && !own && message.file && !message.file.storedName
                && (message.file.transferState === 'missing' || message.file.transferState === 'failed')
                && message.file.size <= AUTO_CACHE_IMAGE_LIMIT && connected && (route === 'p2p' || route === 'turn')
              );
              return (
                <div key={message.id} data-msg-id={message.id} className={`flex ${own ? 'justify-end' : 'justify-start'}`}>
                  <div
                    data-bubble
                    data-dir={own ? 'out' : 'in'}
                    onContextMenu={event => {
                      event.preventDefault();
                      event.stopPropagation();
                      const selection = window.getSelection();
                      const rawSelected = selection ? selection.toString() : '';
                      const isInside = Boolean(
                        rawSelected &&
                        selection &&
                        selection.rangeCount > 0 &&
                        event.currentTarget.contains(selection.getRangeAt(0).commonAncestorContainer)
                      );
                      setMenu({
                        x: Math.min(event.clientX, window.innerWidth - 208),
                        y: Math.min(event.clientY, window.innerHeight - 180),
                        message,
                        selectedText: isInside ? rawSelected : undefined
                      });
                    }}
                    className={framelessImage
                      ? 'relative max-w-[340px] sm:max-w-[72%] rounded-[14px] overflow-hidden border border-white/[0.1] bg-black/25 select-none group/img'
                      : `${hasImagePreview ? 'w-[320px] max-w-[72%]' : 'max-w-[72%]'} rounded-[14px] px-4 py-3 border ${own ? 'bg-primary/20 border-primary/30' : 'bg-surface/70 border-white/[0.07]'}`}
                  >
                    {message.kind === 'text' ? (
                      <MessageText text={message.text} />
                    ) : message.file && (
                      hasImagePreview ? (
                        isCollapsed ? (
                          <div className="flex items-center gap-2.5 w-full min-w-0 select-none">
                            <div className="w-8 h-8 rounded-lg bg-white/[0.06] flex items-center justify-center shrink-0">
                              <ImageIcon weight="bold" size={18} className="text-primaryText" />
                            </div>
                            <div className="min-w-0 flex-1">
                              <div className="text-white text-sm font-semibold truncate">{message.file.name}</div>
                              <div className="text-textMuted text-xs">{formatSize(message.file.size, t)}</div>
                            </div>
                            <button
                              type="button"
                              onClick={() => setCollapsedPreviews(previous => {
                                const next = { ...previous };
                                delete next[message.id];
                                return next;
                              })}
                              className="w-7 h-7 rounded-lg bg-surface/70 hover:bg-surfaceHover/80 text-white/80 hover:text-white flex items-center justify-center transition-colors active:scale-95 shrink-0"
                              title={t('chat.expandPreview')}
                              aria-label={t('chat.expandPreview')}
                            >
                              <CaretDown weight="bold" size={14} />
                            </button>
                          </div>
                        ) : (
                          <>
                            <button
                              type="button"
                              onClick={() => setImagePreviewId(message.id)}
                              className="block w-full cursor-zoom-in active:scale-[0.995] transition-transform"
                              title={t('chat.imagePreview')}
                              aria-label={t('chat.imagePreview')}
                            >
                              <img
                                src={previewSrc}
                                alt={message.file.name}
                                onLoad={() => { const container = scrollRef.current; if (container && atBottomRef.current) pinToBottom(container); }}
                                className="block max-w-full max-h-[340px] min-w-[140px] min-h-[90px] w-auto h-auto object-cover"
                                draggable={false}
                              />
                            </button>
                            <div className="pointer-events-none absolute inset-x-0 top-0 h-14 bg-gradient-to-b from-black/55 to-transparent opacity-0 group-hover/img:opacity-100 transition-opacity" />
                            <div className="pointer-events-none absolute top-2 left-2 max-w-[60%] px-2.5 py-1 rounded-lg bg-black/55 backdrop-blur-md border border-white/[0.1] text-[11px] font-medium text-white/95 truncate opacity-0 group-hover/img:opacity-100 transition-opacity">
                              {message.file.name}
                            </div>
                            <div className="absolute top-2 right-2 z-10 flex items-center gap-1 opacity-0 group-hover/img:opacity-100 transition-opacity">
                              <button
                                type="button"
                                onClick={event => {
                                  event.stopPropagation();
                                  void download(message).catch(reportChatError);
                                }}
                                className="w-7 h-7 rounded-lg bg-black/60 backdrop-blur-md border border-white/[0.14] text-white/90 hover:text-white hover:bg-black/80 flex items-center justify-center transition-all active:scale-95"
                                title={message.file.savedPath ? t('chat.openFile') : t('chat.download')}
                                aria-label={message.file.savedPath ? t('chat.openFile') : t('chat.download')}
                              >
                                {message.file.savedPath ? <ArrowSquareOut weight="bold" size={14} /> : <DownloadSimple weight="bold" size={14} />}
                              </button>
                              <button
                                type="button"
                                onClick={event => {
                                  event.stopPropagation();
                                  setCollapsedPreviews(previous => ({ ...previous, [message.id]: true }));
                                }}
                                className="w-7 h-7 rounded-lg bg-black/60 backdrop-blur-md border border-white/[0.14] text-white/90 hover:text-white hover:bg-black/80 flex items-center justify-center transition-all active:scale-95"
                                title={t('chat.collapsePreview')}
                                aria-label={t('chat.collapsePreview')}
                              >
                                <CaretUp weight="bold" size={14} />
                              </button>
                            </div>
                            <div className="pointer-events-none absolute inset-x-0 bottom-0 h-14 bg-gradient-to-t from-black/65 via-black/20 to-transparent" />
                            <div className="pointer-events-none absolute bottom-2 right-2 px-2 py-0.5 rounded-full bg-black/55 backdrop-blur-md text-[10px] font-medium text-white/95 select-none">
                              {timeLabel}
                            </div>
                          </>
                        )
                      ) : (
                      <div className="flex flex-col gap-2 min-w-[240px] select-none">
                        <div className="flex items-center gap-3 min-w-0">
                          <div className="w-10 h-10 rounded-xl bg-white/[0.06] flex items-center justify-center shrink-0">
                            {isImg ? <ImageIcon weight="bold" size={20} className="text-primaryText" /> : <File weight="bold" size={20} />}
                          </div>
                          <div className="min-w-0 flex-1">
                            <div className="text-white text-sm font-semibold truncate">{message.file.name}</div>
                            <div className="text-textMuted text-xs">{formatSize(message.file.size, t)}</div>
                            {message.file.transferState === 'transferring' && (
                              <>
                                {isImg && <div className="text-textMuted text-[11px] mt-1">{t('chat.loadingImage')}</div>}
                                <div className="h-1 bg-black/30 rounded-full overflow-hidden mt-1.5"><div className="h-full bg-primary origin-left" style={{ transform: `scaleX(${message.file.progress})` }} /></div>
                              </>
                            )}
                            {message.file.transferState === 'deleted' && <div className="text-danger text-xs mt-1">{own ? t('chat.file.deletedByYou') : t('chat.file.deletedBySender')}</div>}
                            {message.file.transferState === 'failed' && <div className="text-warning text-xs mt-1">{t('chat.file.failed')}</div>}
                            {message.file.transferState === 'sender-offline' && <div className="text-warning text-xs mt-1">{t('chat.fileUnavailableSenderOffline')}</div>}
                            {canRetryInlineImage && message.file.transferState === 'missing' && (
                              <div className="text-primaryText/80 text-[11px] mt-1">{t('chat.tapToLoadImage')}</div>
                            )}
                          </div>
                          {message.file.transferState === 'transferring' ? (
                            <button onClick={() => void chatPeer.cancelDownload(message)} className="w-9 h-9 rounded-xl bg-surface/70 hover:bg-surfaceHover/80 flex items-center justify-center active:scale-95" title={t('chat.cancel')}>
                              <X weight="bold" size={17} />
                            </button>
                          ) : (message.file.savedPath || !['deleted', 'sender-offline'].includes(message.file.transferState)) && (
                            <button
                              onClick={() => {
                                if (canRetryInlineImage) {
                                  autoCacheAttemptedRef.current.delete(message.id);
                                  void chatPeer.cacheFile(message).catch(reportChatError);
                                } else {
                                  void download(message).catch(reportChatError);
                                }
                              }}
                              className="w-9 h-9 rounded-xl bg-surface/70 hover:bg-surfaceHover/80 flex items-center justify-center active:scale-95"
                              title={message.file.savedPath ? t('chat.openFile') : t('chat.download')}
                            >
                              {message.file.savedPath ? <ArrowSquareOut weight="bold" size={17} /> : <DownloadSimple weight="bold" size={17} />}
                            </button>
                          )}
                        </div>
                      </div>
                      )
                    )}
                    {!framelessImage && (
                      <div className="mt-1.5 text-[10px] text-white/35 text-right select-none">
                        {timeLabel}
                      </div>
                    )}
                  </div>
                </div>
              );
            })}
            <div ref={bottomRef} />
          </div>
        )}
      </div>

      {keyState?.changed ? (
        <div className="p-4 border-t border-danger/30 bg-danger/10 flex items-center gap-3 shrink-0">
          <Key weight="bold" size={18} className="text-danger shrink-0" />
          <div className="min-w-0 flex-1 text-xs text-white/85">{t('chat.keyBlockedInput')}</div>
          <button
            type="button"
            onClick={() => void acceptPeerKey()}
            className="px-4 py-2.5 rounded-xl bg-primary/90 hover:opacity-90 text-xs font-bold text-white active:scale-[0.98] transition-all shrink-0"
          >
            {t('chat.keyAcceptNow')}
          </button>
        </div>
      ) : (
      <div className="p-4 border-t border-white/[0.07] flex items-end gap-2 shrink-0">
        <button onClick={() => void chatPeer.sendFiles(friend.id).catch(reportChatError)} className="w-11 h-11 rounded-[14px] bg-surface/70 hover:bg-surfaceHover/80 text-white flex items-center justify-center transition-transform active:scale-95" title={t('chat.attach')}>
          <Paperclip weight="bold" size={20} />
        </button>
        <textarea
          ref={textareaRef}
          value={value}
          onChange={event => setValue(event.target.value.slice(0, 4000))}
          onKeyDown={event => { if (event.key === 'Enter' && !event.shiftKey) { event.preventDefault(); void send(); } }}
          rows={1}
          placeholder={t('chat.placeholder')}
          style={{ height: `${inputHeight}px` }}
          className="glass-field flex-1 resize-none min-h-11 max-h-[132px] px-4 py-3 text-sm leading-5 rounded-[14px] break-words overflow-x-hidden overflow-y-auto transition-[height] duration-200 ease-[cubic-bezier(0.16,1,0.3,1)]"
        />
        <textarea
          ref={mirrorRef}
          tabIndex={-1}
          aria-hidden="true"
          readOnly
          rows={1}
          className="glass-field px-4 py-3 text-sm leading-5 resize-none break-words pointer-events-none fixed -top-[9999px] -left-[9999px] opacity-0 invisible -z-50 select-none overflow-hidden"
          style={{
            height: 'auto',
            minHeight: `${BASE_INPUT_HEIGHT}px`,
            boxSizing: 'border-box'
          }}
        />
        <button ref={sendRef} onClick={() => void send()} disabled={!canSend} className="w-11 h-11 rounded-[14px] bg-primary/90 hover:opacity-90 disabled:opacity-40 text-white flex items-center justify-center transition-transform active:scale-95">
          <PaperPlaneRight weight="bold" size={20} />
        </button>
      </div>
      )}

      {menu && createPortal(
        <div ref={menuRef} className="fixed z-[999999] glass-sheet py-2 w-48 rounded-[14px] select-none" style={{ left: menu.x, top: menu.y }} onClick={event => event.stopPropagation()} onContextMenu={event => { event.preventDefault(); event.stopPropagation(); }}>
          {menu.message.kind === 'text' && (
            <>
              {menu.selectedText ? (
                <>
                  <button onClick={() => { void copyText(menu.selectedText!); setMenu(null); }} className="w-full text-left px-4 py-2 flex items-center gap-3 text-white hover:bg-surfaceHover/80 select-none"><Copy weight="bold" size={16} />{t('chat.copySelected')}</button>
                  <button onClick={() => { void copyText(menu.message.text); setMenu(null); }} className="w-full text-left px-4 py-2 flex items-center gap-3 text-white hover:bg-surfaceHover/80 select-none"><Copy weight="bold" size={16} />{t('chat.copy')}</button>
                </>
              ) : (
                <button onClick={() => { void copyText(menu.message.text); setMenu(null); }} className="w-full text-left px-4 py-2 flex items-center gap-3 text-white hover:bg-surfaceHover/80 select-none"><Copy weight="bold" size={16} />{t('chat.copy')}</button>
              )}
            </>
          )}
          {menu.message.file
            && menu.message.file.transferState !== 'transferring'
            && (menu.message.file.savedPath || !['deleted', 'sender-offline'].includes(menu.message.file.transferState))
            && (menu.message.senderId !== currentUser.id || menu.message.file.storedName || menu.message.file.savedPath) && (
            <button onClick={() => {
              const target = menu.message;
              setMenu(null);
              const cacheInlineImage = Boolean(
                isImageMessage(target)
                && target.senderId !== currentUser.id
                && target.file
                && !target.file.storedName
                && !target.file.savedPath
                && (target.file.transferState === 'missing' || target.file.transferState === 'failed')
                && target.file.size <= AUTO_CACHE_IMAGE_LIMIT
                && connected
                && (route === 'p2p' || route === 'turn')
              );
              if (cacheInlineImage) {
                autoCacheAttemptedRef.current.delete(target.id);
                void chatPeer.cacheFile(target).catch(reportChatError);
              } else {
                void download(target).catch(reportChatError);
              }
            }} className="w-full text-left px-4 py-2 flex items-center gap-3 text-white hover:bg-surfaceHover/80">
              {menu.message.file.savedPath ? <ArrowSquareOut weight="bold" size={16} /> : <DownloadSimple weight="bold" size={16} />}
              {menu.message.file.savedPath ? t('chat.openFile') : t('chat.download')}
            </button>
          )}
          {menu.message.file?.storedName && <button onClick={() => { if (imagePreviewId === menu.message.id) { setImagePreviewId(null); } clearCachedPreview(menu.message.id); void chatPeer.clearFile(menu.message).catch(reportChatError); setMenu(null); }} className="w-full text-left px-4 py-2 flex items-center gap-3 text-white hover:bg-surfaceHover/80"><Broom weight="bold" size={16} />{t('chat.clearFile')}</button>}
          <button onClick={() => { void chatPeer.deleteLocal(menu.message).catch(reportChatError); setMenu(null); }} className="w-full text-left px-4 py-2 flex items-center gap-3 text-danger hover:bg-surfaceHover/80"><Trash weight="bold" size={16} />{t('chat.deleteMessage')}</button>
        </div>,
        document.body
      )}
      {dragging && (
        <div className="absolute inset-0 z-[99999] bg-black/70 backdrop-blur-md flex items-center justify-center pointer-events-none">
          <div className="glass-modal w-[400px] p-8 text-center">
            <PaperPlaneRight weight="bold" size={40} className="mx-auto mb-4 text-primaryText" />
            <div className="text-xl font-bold text-white">{t('chat.dropToSend')}</div>
          </div>
        </div>
      )}
      {confirmClear && createPortal(
        <div className="fixed inset-0 z-[100000] bg-black/70 backdrop-blur-md flex items-center justify-center p-3 pt-[3.75rem]" onClick={() => setConfirmClear(false)}>
          <div className="glass-modal w-[400px] p-6" onClick={event => event.stopPropagation()}>
            <div className="flex items-center justify-between mb-4">
              <h2 className="text-xl font-bold text-white">{t('chat.clearChatTitle')}</h2>
              <button type="button" onClick={() => setConfirmClear(false)} className="p-1.5 rounded-lg text-textMuted hover:text-white hover:bg-surface/70 transition-colors" title={t('common.close')} aria-label={t('common.close')}><X weight="bold" size={24} /></button>
            </div>
            <p className="text-sm text-textMuted mb-6">{t('chat.clearChatHint')}</p>
            <div className="grid grid-cols-2 gap-2">
              <button type="button" onClick={() => setConfirmClear(false)} className="py-3 rounded-xl font-bold bg-surface/70 text-white hover:bg-surfaceHover/80 active:scale-[0.98] transition-all">{t('common.cancel')}</button>
              <button type="button" onClick={() => void clearChat()} className="py-3 rounded-xl font-bold bg-danger text-white hover:opacity-90 active:scale-[0.98] transition-all">{t('chat.clearChatConfirm')}</button>
            </div>
          </div>
        </div>,
        document.body
      )}
      {keyOpen && createPortal(
        <div className="fixed inset-0 z-[100000] bg-black/70 backdrop-blur-md flex items-center justify-center p-3 pt-[3.75rem]" onClick={() => setKeyOpen(false)}>
          <div className="glass-modal w-[400px] p-6" onClick={event => event.stopPropagation()}>
            <div className="flex items-center justify-between mb-4">
              <h2 className="text-xl font-bold text-white">{t('chat.keyTitle')}</h2>
              <button type="button" onClick={() => setKeyOpen(false)} className="p-1.5 rounded-lg text-textMuted hover:text-white hover:bg-surface/70 transition-colors" title={t('common.close')} aria-label={t('common.close')}>
                <X weight="bold" size={24} />
              </button>
            </div>
            {keyState?.changed && keyState.previousFingerprint && keyState.pendingFingerprint && (
              <div className="mb-4 rounded-[14px] border border-danger/40 bg-danger/10 p-3">
                <p className="text-xs text-white mb-3">{t('chat.keyChangedBanner')}</p>
                <div className="flex items-center justify-center gap-4">
                  <div className="flex flex-col items-center gap-1">
                    <span className="text-xs text-textMuted">{t('chat.keyWas')}</span>
                    <KeyFigures fingerprintHex={keyState.previousFingerprint} size={40} />
                    <span className="font-mono text-[11px] text-textMuted">{shortKeyCode(keyState.previousFingerprint)}</span>
                  </div>
                  <span className="text-textMuted">→</span>
                  <div className="flex flex-col items-center gap-1">
                    <span className="text-xs text-textMuted">{t('chat.keyNow')}</span>
                    <KeyFigures fingerprintHex={keyState.pendingFingerprint} size={40} />
                    <span className="font-mono text-[11px] text-white">{shortKeyCode(keyState.pendingFingerprint)}</span>
                  </div>
                </div>
              </div>
            )}
            {!keyState?.changed && (keyState?.fingerprint ? (
              <div className="flex flex-col items-center gap-3 rounded-[14px] border border-white/[0.07] border-t-white/[0.14] bg-surface/50 p-4">
                <span className="text-xs text-textMuted">{t('chat.keyFriend')}</span>
                <KeyFigures fingerprintHex={keyState.fingerprint} />
                <button type="button" onClick={() => setKeyDetails(open => !open)} className="text-xs font-bold text-primaryText hover:opacity-90 transition-opacity">
                  {t('chat.keyDetails')}
                </button>
                {keyDetails && (
                  <div className="w-full space-y-3">
                    <div className="flex items-center justify-between gap-3 rounded-xl bg-black/20 px-3 py-2">
                      <span className="text-xs text-textMuted">{t('chat.keyCode')}</span>
                      <span className="font-mono text-sm text-white">{shortKeyCode(keyState.fingerprint)}</span>
                    </div>
                    <div className="rounded-xl bg-black/20 px-3 py-2">
                      <div className="flex items-center justify-between gap-2 mb-1">
                        <span className="text-xs text-textMuted">{t('chat.keyFingerprint')}</span>
                        <button type="button" onClick={() => { void copyText(keyState.fingerprint!); }} className="inline-flex items-center gap-1 text-xs font-bold text-primaryText hover:opacity-90 transition-opacity">
                          <Copy weight="bold" size={13} />{t('chat.keyCopy')}
                        </button>
                      </div>
                      <div className="font-mono text-[11px] leading-4 text-white break-all select-text">{keyState.fingerprint}</div>
                    </div>
                  </div>
                )}
              </div>
            ) : (
              <p className="rounded-[14px] border border-white/[0.07] bg-surface/50 p-4 text-sm text-textMuted">{t('chat.keyUnavailable')}</p>
            ))}
            {keyState?.changed && (
              <button type="button" onClick={() => void acceptPeerKey()} className="mt-4 w-full py-3 rounded-xl font-bold bg-primary/90 text-white hover:opacity-90 active:scale-[0.98] transition-all">
                {t('chat.keyRePin')}
              </button>
            )}
          </div>
        </div>,
        document.body
      )}
      {previewMessage && previewUrl && previewMessage.file && (
        <ImageLightbox
          src={previewUrl}
          name={previewMessage.file.name}
          sizeLabel={formatSize(previewMessage.file.size, t)}
          savedPath={previewMessage.file.savedPath}
          hasStoredName={Boolean(previewMessage.file.storedName)}
          onClose={() => setImagePreviewId(null)}
          onDownload={() => void download(previewMessage).catch(reportChatError)}
          onClearFile={() => { setImagePreviewId(null); clearCachedPreview(previewMessage.id); void chatPeer.clearFile(previewMessage).catch(reportChatError); }}
        />
      )}
      {droppedFiles.length > 0 && createPortal(
        <div className="fixed inset-0 z-[100000] bg-black/70 backdrop-blur-md flex items-center justify-center p-3 pt-[3.75rem]">
          <div className="glass-modal w-[400px] p-6">
            <div className="flex items-center justify-between mb-4">
              <h2 className="text-xl font-bold text-white">{t('chat.sendFileConfirm')}</h2>
              <button onClick={() => setDroppedFiles([])} className="p-1.5 rounded-lg text-textMuted hover:text-white hover:bg-surface/70 transition-colors"><X weight="bold" size={24} /></button>
            </div>
            <div className="max-h-48 overflow-y-auto space-y-2 mb-6">
              {droppedFiles.map((file, index) => <div key={`${file.name}-${index}`} className="glass-field rounded-xl p-3 text-sm text-white truncate">{file.name}</div>)}
            </div>
            <div className="grid grid-cols-2 gap-2">
              <button onClick={() => setDroppedFiles([])} className="py-3 rounded-xl font-bold bg-surface/70 text-white hover:bg-surfaceHover/80 active:scale-[0.98] transition-all">{t('common.cancel')}</button>
              <button onClick={() => void confirmDroppedFiles()} className="py-3 rounded-xl font-bold bg-primary/90 text-white hover:opacity-90 active:scale-[0.98] transition-all">{t('chat.sendFile')}</button>
            </div>
          </div>
        </div>,
        document.body
      )}
    </div>
  );
}
