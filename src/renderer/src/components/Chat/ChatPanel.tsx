import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { DownloadSimple, ArrowSquareOut, File, Paperclip, PaperPlaneRight, Trash, Copy, Broom, PhoneCall, X, Info, DotsThree, DotsThreeVertical, Key, CaretUp, CaretDown, Image as ImageIcon } from '@phosphor-icons/react';
import { useTranslation } from 'react-i18next';
import { useAppStore, type User } from '../../store/useAppStore';
import { useChatStore } from '../../store/useChatStore';
import type { ChatMessage } from '../../chat/types';
import { chatPeer } from '../../services/chatPeer';
import { animate, play, utils, springs, stagger, EASE_OUT, EASE_IN, DUR, prefersReducedMotion } from '../../lib/anime';
import { KeyFigures, shortKeyCode } from '../Shared/KeyFigures';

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
const AUTO_CACHE_IMAGE_LIMIT = 8 * 1024 * 1024;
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
  const prevScrollHeightRef = useRef(0);
  const scrollPrevLastIdRef = useRef<string | null>(null);
  const scrollFriendRef = useRef<string | null>(null);
  const previewUrlsRef = useRef(new Set<string>());
  const valueRef = useRef(value);
  valueRef.current = value;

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
    const container = scrollRef.current;
    if (!container) return;
    const isAtBottom = container.scrollHeight - container.scrollTop - container.clientHeight <= 100;
    if (isAtBottom) {
      bottomRef.current?.scrollIntoView({ block: 'end' });
    }
    atBottomRef.current = isAtBottom;
  }, [inputHeight]);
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
  const [previewMenu, setPreviewMenu] = useState(false);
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
    for (const url of previewUrlsRef.current) {
      if (url.startsWith('blob:')) URL.revokeObjectURL(url);
    }
    previewUrlsRef.current.clear();
    setPreviews({});
    setPreviewFailures({});
    setCollapsedPreviews({});
    autoCacheAttemptedRef.current.clear();
    autoCacheInFlightRef.current = null;
    setImagePreviewId(null);
    setPreviewMenu(false);
    setChatMenu(false);
    setConfirmClear(false);
    setKeyOpen(false);
    setKeyDetails(false);
    atBottomRef.current = true;
    prevScrollHeightRef.current = 0;
    scrollPrevLastIdRef.current = null;
    scrollFriendRef.current = null;
  }, [friend.id]);
  useEffect(() => () => {
    for (const url of previewUrlsRef.current) {
      if (url.startsWith('blob:')) URL.revokeObjectURL(url);
    }
    previewUrlsRef.current.clear();
  }, []);
  useEffect(() => {
    if (messages.length !== 0 || previewUrlsRef.current.size === 0) return;
    previewInFlight.current = null;
    for (const url of previewUrlsRef.current) {
      if (url.startsWith('blob:')) URL.revokeObjectURL(url);
    }
    previewUrlsRef.current.clear();
    setPreviews({});
    setPreviewFailures({});
    setCollapsedPreviews({});
    autoCacheAttemptedRef.current.clear();
    autoCacheInFlightRef.current = null;
    setImagePreviewId(null);
    setPreviewMenu(false);
  }, [messages.length]);
  useEffect(() => {
    if (!connected) return;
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
  }, [friend.id, confirmClear, keyOpen, imagePreviewId, droppedFiles.length]);
  useEffect(() => {
    if (imagePreviewId && !messages.some(message => message.id === imagePreviewId)) {
      setImagePreviewId(null);
      setPreviewMenu(false);
    }
  }, [messages, imagePreviewId]);
  useEffect(() => {
    if (previewInFlight.current) return;
    const peer = friend.id;
    let message: ChatMessage | undefined;
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      const item = messages[index];
      if (isImageMessage(item) && item.file?.storedName && !previews[item.id] && !previewFailures[item.id]) {
        message = item;
        break;
      }
    }
    if (!message) return;
    previewInFlight.current = message.id;
    void chatPeer.previewFile(message).then(url => {
      if (previewInFlight.current === message.id) previewInFlight.current = null;
      if (!previewAlive.current || activeFriendRef.current !== peer) return;
      if (url) {
        previewUrlsRef.current.add(url);
        setPreviews(previous => previous[message!.id] === url ? previous : { ...previous, [message!.id]: url });
      } else {
        setPreviewFailures(previous => previous[message.id] ? previous : { ...previous, [message.id]: true });
      }
    }).catch(() => {
      if (previewInFlight.current === message.id) previewInFlight.current = null;
      if (!previewAlive.current || activeFriendRef.current !== peer) return;
      setPreviewFailures(previous => previous[message.id] ? previous : { ...previous, [message.id]: true });
    });
  }, [messages, previews, previewFailures, friend.id]);
  useEffect(() => {
    if (!chatMenu) return;
    const close = () => setChatMenu(false);
    window.addEventListener('pointerdown', close);
    return () => window.removeEventListener('pointerdown', close);
  }, [chatMenu]);
  useLayoutEffect(() => {
    const container = scrollRef.current;
    if (!container) return;
    const previousHeight = prevScrollHeightRef.current;
    const wasAtBottom = atBottomRef.current;
    if (scrollFriendRef.current !== friend.id) {
      scrollFriendRef.current = friend.id;
      scrollPrevLastIdRef.current = lastMessageId;
      container.scrollTop = container.scrollHeight;
      atBottomRef.current = true;
      prevScrollHeightRef.current = container.scrollHeight;
      return;
    }
    const appended = lastMessageId !== scrollPrevLastIdRef.current;
    scrollPrevLastIdRef.current = lastMessageId;
    if (wasAtBottom) {
      container.scrollTop = container.scrollHeight;
    } else if (appended || previousHeight > 0) {
      container.scrollTop += container.scrollHeight - previousHeight;
    }
    prevScrollHeightRef.current = container.scrollHeight;
  }, [friend.id, messages, lastMessageId]);
  useLayoutEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    if (prefersReducedMotion()) { utils.set(el, { opacity: 1, scale: 1, translateY: 0 }); return; }
    utils.set(el, { opacity: 0, scale: 0.985, translateY: 8 });
    void play(el, { opacity: [0, 1], scale: [0.985, 1], translateY: [8, 0], duration: DUR.base, ease: EASE_OUT });
  }, []);
  useLayoutEffect(() => {
    const container = scrollRef.current;
    if (!container) return;
    const total = messages.length;
    const appended = lastMessageId !== prevLastIdRef.current;
    prevLastIdRef.current = lastMessageId;
    if (staggerFriendRef.current !== friend.id) {
      staggerFriendRef.current = friend.id;
      prevLenRef.current = total;
      if (prefersReducedMotion()) return;
      const bubbles = Array.from(container.querySelectorAll<HTMLElement>('[data-bubble]'));
      const incoming = bubbles.filter(node => node.getAttribute('data-dir') === 'in');
      const outgoing = bubbles.filter(node => node.getAttribute('data-dir') === 'out');
      if (incoming.length) {
        utils.set(incoming, { opacity: 0, translateX: -16 });
        animate(incoming, { opacity: [0, 1], translateX: [-16, 0], duration: DUR.base, ease: EASE_OUT, delay: stagger(30) });
      }
      if (outgoing.length) {
        utils.set(outgoing, { opacity: 0, translateX: 16 });
        animate(outgoing, { opacity: [0, 1], translateX: [16, 0], duration: DUR.base, ease: EASE_OUT, delay: stagger(30) });
      }
      return;
    }
    if (!appended || total <= prevLenRef.current) { prevLenRef.current = total; return; }
    const added = total - prevLenRef.current;
    prevLenRef.current = total;
    if (prefersReducedMotion()) return;
    const all = Array.from(container.querySelectorAll<HTMLElement>('[data-bubble]'));
    all.slice(-added).forEach(node => {
      const fromX = node.getAttribute('data-dir') === 'out' ? 16 : -16;
      utils.set(node, { opacity: 0, translateX: fromX });
      animate(node, { opacity: [0, 1], translateX: [fromX, 0], duration: DUR.base, ease: EASE_OUT });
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

  const canSend = value.trim().length > 0 && value.trim().length <= 4000;
  const status = useMemo(() => connected ? t('chat.connected') : friend.isOnline ? t('chat.connecting') : t('chat.offline'), [connected, friend.isOnline, t]);
  const previewMessage = imagePreviewId ? messages.find(message => message.id === imagePreviewId) ?? null : null;
  const previewUrl = previewMessage ? previews[previewMessage.id] ?? null : null;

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
        <div className="mx-4 mt-3 rounded-[14px] border border-danger/40 bg-danger/10 px-3 py-2.5 flex items-center gap-3 shrink-0">
          <Key weight="bold" size={18} className="text-danger shrink-0" />
          <div className="min-w-0 flex-1 text-xs text-white">{t('chat.keyChangedBanner')}</div>
          <button type="button" onClick={() => setKeyOpen(true)} className="px-3 py-2 rounded-xl bg-surface/70 hover:bg-surfaceHover/80 text-xs font-bold text-white active:scale-[0.98] transition-all shrink-0">
            {t('chat.keyDetails')}
          </button>
        </div>
      )}

      <div ref={scrollRef} onScroll={() => { const container = scrollRef.current; if (container) atBottomRef.current = container.scrollHeight - container.scrollTop - container.clientHeight <= 100; }} className="chat-scroll flex-1 min-h-0 overflow-y-auto p-4">
        {messages.length === 0 ? (
          <div className="h-full flex items-center justify-center text-textMuted font-medium">{t('chat.empty')}</div>
        ) : (
          <div className="flex flex-col gap-2">
            {messages.map(message => {
              const own = message.senderId === currentUser.id;
              const hasImagePreview = Boolean(isImageMessage(message) && message.file?.storedName && previews[message.id]);
              const isCollapsed = hasImagePreview && Boolean(collapsedPreviews[message.id]);
              return (
                <div key={message.id} className={`flex ${own ? 'justify-end' : 'justify-start'}`}>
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
                    className={`${hasImagePreview ? 'w-[320px] max-w-[72%]' : 'max-w-[72%]'} rounded-[14px] ${hasImagePreview && !isCollapsed ? 'p-2' : 'px-4 py-3'} border ${own ? 'bg-primary/20 border-primary/30' : 'bg-surface/70 border-white/[0.07]'}`}
                  >
                    {message.kind === 'text' ? (
                      <p className="text-white text-sm whitespace-pre-wrap break-words select-text cursor-default">{renderMessageContent(message.text)}</p>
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
                          <div className="relative w-full overflow-hidden rounded-[10px] border border-white/[0.07] bg-black/30 select-none">
                            <button
                              type="button"
                              onClick={() => { setImagePreviewId(message.id); setPreviewMenu(false); }}
                              className="w-full block cursor-zoom-in active:scale-[0.99] transition-transform"
                              title={t('chat.imagePreview')}
                              aria-label={t('chat.imagePreview')}
                            >
                              <img
                                src={previews[message.id]}
                                alt={message.file.name}
                                onLoad={() => { const container = scrollRef.current; if (!container) return; if (atBottomRef.current) container.scrollTop = container.scrollHeight; else { container.scrollTop += container.scrollHeight - prevScrollHeightRef.current; } prevScrollHeightRef.current = container.scrollHeight; }}
                                className="w-full max-h-72 object-cover block"
                                draggable={false}
                              />
                            </button>
                            <button
                              type="button"
                              onClick={event => {
                                event.stopPropagation();
                                setCollapsedPreviews(previous => ({ ...previous, [message.id]: true }));
                              }}
                              className="absolute top-2 right-2 z-10 w-7 h-7 rounded-lg bg-black/55 backdrop-blur-md border border-white/[0.12] text-white/80 hover:text-white hover:bg-black/75 flex items-center justify-center transition-all active:scale-95"
                              title={t('chat.collapsePreview')}
                              aria-label={t('chat.collapsePreview')}
                            >
                              <CaretUp weight="bold" size={14} />
                            </button>
                            <div className="pointer-events-none absolute inset-x-0 bottom-0 bg-gradient-to-t from-black/80 via-black/45 to-transparent px-3 pb-2 pt-7 text-left">
                              <div className="text-xs font-semibold text-white/95 truncate">{message.file.name}</div>
                              <div className="text-[11px] text-white/65">{formatSize(message.file.size, t)}</div>
                            </div>
                          </div>
                        )
                      ) : (
                      <div className="flex flex-col gap-2 min-w-[240px] select-none">
                        <div className="flex items-center gap-3 min-w-0">
                          <div className="w-10 h-10 rounded-xl bg-white/[0.06] flex items-center justify-center shrink-0"><File weight="bold" size={20} /></div>
                          <div className="min-w-0 flex-1">
                            <div className="text-white text-sm font-semibold truncate">{message.file.name}</div>
                            <div className="text-textMuted text-xs">{formatSize(message.file.size, t)}</div>
                            {message.file.transferState === 'transferring' && <div className="h-1 bg-black/30 rounded-full overflow-hidden mt-2"><div className="h-full bg-primary origin-left" style={{ transform: `scaleX(${message.file.progress})` }} /></div>}
                            {message.file.transferState === 'deleted' && <div className="text-danger text-xs mt-1">{own ? t('chat.file.deletedByYou') : t('chat.file.deletedBySender')}</div>}
                            {message.file.transferState === 'failed' && <div className="text-warning text-xs mt-1">{t('chat.file.failed')}</div>}
                            {message.file.transferState === 'sender-offline' && <div className="text-warning text-xs mt-1">{t('chat.fileUnavailableSenderOffline')}</div>}
                          </div>
                          {message.file.transferState === 'transferring' ? (
                            <button onClick={() => void chatPeer.cancelDownload(message)} className="w-9 h-9 rounded-xl bg-surface/70 hover:bg-surfaceHover/80 flex items-center justify-center active:scale-95" title={t('chat.cancel')}>
                              <X weight="bold" size={17} />
                            </button>
                          ) : (message.file.savedPath || !['deleted', 'sender-offline'].includes(message.file.transferState)) && (
                            <button onClick={() => void download(message).catch(reportChatError)} className="w-9 h-9 rounded-xl bg-surface/70 hover:bg-surfaceHover/80 flex items-center justify-center active:scale-95" title={message.file.savedPath ? t('chat.openFile') : t('chat.download')}>
                              {message.file.savedPath ? <ArrowSquareOut weight="bold" size={17} /> : <DownloadSimple weight="bold" size={17} />}
                            </button>
                          )}
                        </div>
                      </div>
                      )
                    )}
                    <div className={`${hasImagePreview && !isCollapsed ? 'px-1 mt-1' : 'mt-1.5'} text-[10px] text-white/35 text-right select-none`}>
                      {new Date(message.createdAt).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}{own ? ` · ${t(`chat.delivery.${message.delivery}`)}` : ''}
                    </div>
                  </div>
                </div>
              );
            })}
            <div ref={bottomRef} />
          </div>
        )}
      </div>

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
            <button onClick={() => { void download(menu.message).catch(reportChatError); setMenu(null); }} className="w-full text-left px-4 py-2 flex items-center gap-3 text-white hover:bg-surfaceHover/80">
              {menu.message.file.savedPath ? <ArrowSquareOut weight="bold" size={16} /> : <DownloadSimple weight="bold" size={16} />}
              {menu.message.file.savedPath ? t('chat.openFile') : t('chat.download')}
            </button>
          )}
          {menu.message.file?.storedName && <button onClick={() => { if (imagePreviewId === menu.message.id) { setImagePreviewId(null); setPreviewMenu(false); } void chatPeer.clearFile(menu.message).catch(reportChatError); setMenu(null); }} className="w-full text-left px-4 py-2 flex items-center gap-3 text-white hover:bg-surfaceHover/80"><Broom weight="bold" size={16} />{t('chat.clearFile')}</button>}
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
      {previewMessage && previewUrl && createPortal(
        <div className="fixed inset-0 z-[100000] bg-black/70 backdrop-blur-md flex items-center justify-center p-3 pt-[3.75rem]" onClick={() => { setImagePreviewId(null); setPreviewMenu(false); }}>
          <div className="glass-modal relative flex h-full max-h-[calc(100vh-4.5rem)] w-full max-w-[1200px] items-center justify-center overflow-hidden p-3" onClick={event => { event.stopPropagation(); setPreviewMenu(false); }}>
            <img src={previewUrl} alt={previewMessage.file?.name ?? ''} className="max-h-full max-w-full object-contain select-none" draggable={false} />
            <div className="absolute right-3 top-3 flex items-center gap-1.5">
              <div className="relative">
                <button type="button" onClick={event => { event.stopPropagation(); setPreviewMenu(open => !open); }} className="w-10 h-10 rounded-xl bg-surface/70 hover:bg-surfaceHover/80 text-white flex items-center justify-center transition-colors active:scale-95" title={t('chat.more')} aria-label={t('chat.more')}>
                  <DotsThree weight="bold" size={22} />
                </button>
                {previewMenu && (
                  <div className="glass-sheet absolute right-0 top-12 w-48 py-2 rounded-[14px]" onClick={event => event.stopPropagation()}>
                    <button type="button" onClick={() => { setPreviewMenu(false); void download(previewMessage).catch(reportChatError); }} className="w-full text-left px-4 py-2 flex items-center gap-3 text-white font-medium hover:bg-surfaceHover/80 transition-colors select-none">
                      {previewMessage.file?.savedPath ? <ArrowSquareOut weight="bold" size={16} /> : <DownloadSimple weight="bold" size={16} />}{previewMessage.file?.savedPath ? t('chat.openFile') : t('chat.download')}
                    </button>
                    {previewMessage.file?.storedName && (
                      <button type="button" onClick={() => { setPreviewMenu(false); setImagePreviewId(null); void chatPeer.clearFile(previewMessage).catch(reportChatError); }} className="w-full text-left px-4 py-2 flex items-center gap-3 text-danger font-medium hover:bg-surfaceHover/80 transition-colors select-none">
                        <Broom weight="bold" size={16} />{t('chat.clearFile')}
                      </button>
                    )}
                  </div>
                )}
              </div>
              <button type="button" onClick={() => { setImagePreviewId(null); setPreviewMenu(false); }} className="w-10 h-10 rounded-xl bg-surface/70 hover:bg-surfaceHover/80 text-white flex items-center justify-center transition-colors active:scale-95" title={t('common.close')} aria-label={t('common.close')}>
                <X weight="bold" size={20} />
              </button>
            </div>
          </div>
        </div>,
        document.body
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
