export interface StreamContext {
  accountGeneration: number;
  viewGeneration: number;
  owner: string;
  voice: { kind: 'channel' | 'call'; id: string };
}

export interface StreamSource {
  slot: number;
  peer: string;
  sourceGeneration: number;
  nativeGeneration: string;
  sourceEpoch: string | null;
}

export interface StreamSnapshot {
  context: StreamContext;
  revision: number;
  sharing: boolean;
  sources: StreamSource[];
}

export interface StreamInterest {
  context: StreamContext;
  revision: number;
  stateRevision: number;
  visible: boolean;
  slots: number[];
  focus: number | null;
}

export interface StreamInterestReceipt {
  context: StreamContext;
  revision: number;
    slots: number[];
}

export interface StreamFrame {
  context: StreamContext;
  source: StreamSource;
  sequence: number;
  width: number;
  height: number;
  format: 'rgba' | 'i420';
  rgba: Uint8ClampedArray<ArrayBuffer> | null;
  y?: Uint8Array<ArrayBuffer>;
  u?: Uint8Array<ArrayBuffer>;
  v?: Uint8Array<ArrayBuffer>;
}

export function streamError(code: string): Error { return new Error(code); }

function row(value: unknown, keys: string[]): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(key => Object.prototype.hasOwnProperty.call(value, key));
}

export function streamId(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && new TextEncoder().encode(value).length <= 4096 && !/[\u0000-\u001f\u007f-\u009f]/u.test(value);
}

export function streamGeneration(value: unknown): value is number {
  return Number.isInteger(value) && (value as number) > 0 && (value as number) <= 0xffffffff;
}

export function streamU64(value: unknown): value is string {
  return typeof value === 'string' && /^(0|[1-9][0-9]{0,19})$/.test(value) && BigInt(value) <= 0xffffffffffffffffn;
}

export function validStreamContext(value: unknown): value is StreamContext {
  return row(value, ['accountGeneration', 'viewGeneration', 'owner', 'voice'])
    && streamGeneration(value.accountGeneration) && streamGeneration(value.viewGeneration) && streamId(value.owner)
    && row(value.voice, ['kind', 'id']) && (value.voice.kind === 'channel' || value.voice.kind === 'call') && streamId(value.voice.id);
}

export function sameStreamContext(left: StreamContext, right: StreamContext): boolean {
  return left.accountGeneration === right.accountGeneration && left.viewGeneration === right.viewGeneration
    && left.owner === right.owner && left.voice.kind === right.voice.kind && left.voice.id === right.voice.id;
}

export function sameStreamSource(left: StreamSource, right: StreamSource): boolean {
  return left.slot === right.slot && left.peer === right.peer && left.sourceGeneration === right.sourceGeneration
    && left.nativeGeneration === right.nativeGeneration && left.sourceEpoch === right.sourceEpoch;
}

export function readStreamSnapshot(value: unknown): StreamSnapshot {
  if (!row(value, ['context', 'revision', 'sharing', 'sources']) || !validStreamContext(value.context)
    || !streamGeneration(value.revision) || typeof value.sharing !== 'boolean' || !Array.isArray(value.sources) || value.sources.length > 3) {
    throw streamError('invalid-native-stream-snapshot');
  }
  const peers = new Set<string>();
  const slots = new Set<number>();
  const generations = new Set<number>();
  const context: StreamContext = Object.freeze({ ...value.context, voice: Object.freeze({ ...value.context.voice }) });
  const sources = value.sources.map(source => {
    if (!row(source, ['slot', 'peer', 'sourceGeneration', 'nativeGeneration', 'sourceEpoch'])
      || !Number.isInteger(source.slot) || (source.slot as number) < 0 || (source.slot as number) > 2
      || !streamId(source.peer) || (context.voice.kind === 'call' && source.peer !== context.voice.id && source.peer !== context.owner)
      || !streamGeneration(source.sourceGeneration) || !streamU64(source.nativeGeneration)
      || (source.sourceEpoch !== null && !streamU64(source.sourceEpoch))
      || slots.has(source.slot as number) || peers.has(source.peer) || generations.has(source.sourceGeneration)) {
      throw streamError('invalid-native-stream-source');
    }
    slots.add(source.slot as number);
    peers.add(source.peer);
    generations.add(source.sourceGeneration);
    return Object.freeze({ ...source }) as unknown as StreamSource;
  });
  return Object.freeze({ context, revision: value.revision, sharing: value.sharing, sources: Object.freeze(sources) as unknown as StreamSource[] });
}

export function readInterestReceipt(value: unknown, expected: StreamInterest): StreamInterestReceipt {
  if (!row(value, ['context', 'revision', 'slots']) || !validStreamContext(value.context)
    || !sameStreamContext(value.context, expected.context) || value.revision !== expected.revision || !Array.isArray(value.slots)
    || value.slots.length !== expected.slots.length || !value.slots.every((slot, index) => slot === expected.slots[index])) {
    throw streamError('invalid-native-stream-interest-receipt');
  }
  return { context: expected.context, revision: expected.revision, slots: [...expected.slots] };
}

export function readVolumeReceipt(value: unknown, context: StreamContext, source: StreamSource, volume: number): void {
  if (!row(value, ['context', 'source', 'volume', 'configured']) || !validStreamContext(value.context)
    || !sameStreamContext(value.context, context) || !row(value.source, ['slot', 'peer', 'sourceGeneration', 'nativeGeneration', 'sourceEpoch'])
    || !sameStreamSource(value.source as unknown as StreamSource, source) || value.volume !== volume || value.configured !== true) {
    throw streamError('invalid-native-stream-volume-receipt');
  }
}

export function readStreamFrame(buffer: ArrayBuffer, context: StreamContext, source: StreamSource): StreamFrame {
  if (!(buffer instanceof ArrayBuffer) || buffer.byteLength < 64) throw streamError('invalid-native-stream-frame');
  const header = new DataView(buffer);
  const u32 = (index: number) => header.getUint32(index * 4, true);
  const version = u32(1);
  const formatCode = u32(15);
  const isRgba = version === 1 && formatCode === 0;
  const isI420 = version === 2 && formatCode === 1;
  if (u32(0) !== 0x4653425a || u32(2) !== 64 || (!isRgba && !isI420)) throw streamError('invalid-native-stream-header');
  const nativeGeneration = (BigInt(u32(10)) | (BigInt(u32(11)) << 32n)).toString();
  const sourceEpoch = u32(14) === 1 ? (BigInt(u32(12)) | (BigInt(u32(13)) << 32n)).toString() : null;
  if (u32(3) !== context.accountGeneration || u32(4) !== context.viewGeneration || u32(5) !== source.slot
    || u32(6) !== source.sourceGeneration || nativeGeneration !== source.nativeGeneration || sourceEpoch !== source.sourceEpoch
    || u32(14) > 1 || (u32(14) === 0 && (u32(12) !== 0 || u32(13) !== 0))) throw streamError('stale-native-stream-frame');
  const width = u32(8);
  const height = u32(9);
  if (u32(7) === 0 || width === 0 || height === 0 || width > 1920 || height > 1080) {
    throw streamError('invalid-native-stream-pixels');
  }
  if (isI420) {
    if ((width & 1) !== 0 || (height & 1) !== 0) throw streamError('invalid-native-stream-pixels');
    const yLen = width * height;
    const uvLen = (width >> 1) * (height >> 1);
    if (buffer.byteLength !== 64 + yLen + uvLen * 2) throw streamError('invalid-native-stream-pixels');
    return {
      context,
      source,
      sequence: u32(7),
      width,
      height,
      format: 'i420',
      rgba: null,
      y: new Uint8Array(buffer, 64, yLen),
      u: new Uint8Array(buffer, 64 + yLen, uvLen),
      v: new Uint8Array(buffer, 64 + yLen + uvLen, uvLen),
    };
  }
  if (buffer.byteLength !== 64 + width * height * 4) {
    throw streamError('invalid-native-stream-pixels');
  }
  return { context, source, sequence: u32(7), width, height, format: 'rgba', rgba: new Uint8ClampedArray(buffer, 64) };
}
