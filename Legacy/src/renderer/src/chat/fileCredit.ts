import type { ChatChunkHeader } from './types';

const receiptPrefix = new Uint8Array([0, 0, 0, 0, 90, 66, 70, 67, 1]);
export const FILE_CREDIT_MAX_CHUNK = 192 * 1024;

export function fileReceipt(header: ChatChunkHeader, length: number) {
  if (header.receiveCredit !== 1 || typeof header.creditId !== 'string' || !/^[a-f0-9]{32}$/i.test(header.creditId)) return null;
  if (!header.messageId || header.messageId.length > 128 || !header.transferId || header.transferId.length > 128) return null;
  let phase: 'begin' | 'chunk' | 'complete';
  let offset = 0;
  if (header.type === 'file-chunk') {
    if (header.offset === undefined || !Number.isSafeInteger(header.offset) || header.offset < 0
      || length <= 0 || length > FILE_CREDIT_MAX_CHUNK) return null;
    phase = 'chunk';
    offset = header.offset + length;
    if (!Number.isSafeInteger(offset)) return null;
  } else {
    if (length !== 0 || header.offset !== undefined) return null;
    if (header.type === 'file-begin') phase = 'begin';
    else if (header.type === 'file-complete') phase = 'complete';
    else return null;
  }
  return { senderId: header.targetId, targetId: header.senderId, messageId: header.messageId,
    transferId: header.transferId, creditId: header.creditId, phase, offset };
}

type Receipt = NonNullable<ReturnType<typeof fileReceipt>>;

export function isFileReceipt(data: ArrayBuffer): boolean {
  if (data.byteLength < receiptPrefix.length) return false;
  const bytes = new Uint8Array(data, 0, receiptPrefix.length);
  return receiptPrefix.every((byte, index) => bytes[index] === byte);
}

export function encodeFileReceipt(receipt: Receipt): Uint8Array<ArrayBuffer> {
  const json = new TextEncoder().encode(JSON.stringify(receipt));
  const frame = new Uint8Array(receiptPrefix.length + json.length);
  frame.set(receiptPrefix);
  frame.set(json, receiptPrefix.length);
  return frame;
}

export function waitForFileReceipt(channel: RTCDataChannel, expected: Receipt, stop: AbortSignal, timeout: number) {
  let cancel = () => {};
  const result = new Promise<boolean>(resolve => {
    const finish = (ok: boolean) => {
      clearTimeout(timer);
      stop.removeEventListener('abort', cancel);
      channel.removeEventListener('close', cancel);
      channel.removeEventListener('error', cancel);
      channel.removeEventListener('message', receive);
      resolve(ok);
    };
    const receive = ({ data }: MessageEvent) => {
      if (!(data instanceof ArrayBuffer) || !isFileReceipt(data) || data.byteLength > receiptPrefix.length + 64 * 1024) return;
      try {
        const receipt: unknown = JSON.parse(new TextDecoder().decode(new Uint8Array(data, receiptPrefix.length)));
        if (receipt && typeof receipt === 'object' && Object.keys(receipt).length === Object.keys(expected).length
          && Object.entries(expected).every(([key, value]) => (receipt as Record<string, unknown>)[key] === value)) finish(true);
      } catch { }
    };
    cancel = () => finish(false);
    const timer = setTimeout(cancel, timeout);
    stop.addEventListener('abort', cancel, { once: true });
    channel.addEventListener('close', cancel, { once: true });
    channel.addEventListener('error', cancel, { once: true });
    channel.addEventListener('message', receive);
    if (stop.aborted || channel.readyState !== 'open') cancel();
  });
  return { result, cancel };
}
