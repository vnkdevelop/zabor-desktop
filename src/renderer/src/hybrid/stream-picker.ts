import { sameStreamContext, streamError, streamGeneration, validStreamContext, type StreamContext } from './stream-contract.ts';
import type { StreamSession } from './stream-session.ts';

export interface PickerSource { id: string; name: string; kind: 'screen' | 'window' | 'camera'; previewRevision: number }
export interface PickerSnapshot { context: StreamContext; revision: number; sources: PickerSource[] }
export interface PickerFrame { width: number; height: number; revision: number; rgba: Uint8ClampedArray<ArrayBuffer> }

export function readPickerSnapshot(value: unknown, context: StreamContext): PickerSnapshot {
  const data = value as PickerSnapshot;
  if (!data || !validStreamContext(data.context) || !sameStreamContext(data.context, context) || !streamGeneration(data.revision)
    || !Array.isArray(data.sources) || data.sources.length > 64 || Object.keys(data).sort().join(',') !== 'context,revision,sources') throw streamError('invalid-native-picker-snapshot');
  const ids = new Set<string>();
  const sources = data.sources.map((source, slot) => {
    if (!source) throw streamError('invalid-native-picker-source');
    const expected = `${source.kind === 'camera' ? 'camera:' : ''}native-source:${context.viewGeneration}:${data.revision}:${slot}`;
    if (!source || Object.keys(source).sort().join(',') !== 'id,kind,name,previewRevision' || source.id !== expected || ids.has(source.id)
      || !['screen', 'window', 'camera'].includes(source.kind) || typeof source.name !== 'string' || [...source.name].length > 1024
      || /[\u0000-\u001f\u007f-\u009f]/u.test(source.name) || !Number.isInteger(source.previewRevision) || source.previewRevision < 0 || source.previewRevision > 0xffffffff) throw streamError('invalid-native-picker-source');
    ids.add(source.id);
    return Object.freeze({ ...source });
  });
  const ownedContext = Object.freeze({ ...context, voice: Object.freeze({ ...context.voice }) });
  return Object.freeze({ context: ownedContext, revision: data.revision, sources: Object.freeze(sources) as unknown as PickerSource[] });
}

export function readPickerFrame(buffer: ArrayBuffer, snapshot: PickerSnapshot, source: PickerSource): PickerFrame {
  if (!(buffer instanceof ArrayBuffer) || buffer.byteLength < 48) throw streamError('invalid-native-picker-frame');
  const view = new DataView(buffer);
  const field = (index: number) => view.getUint32(index * 4, true);
  const slot = snapshot.sources.findIndex(item => item.id === source.id);
  const width = field(8), height = field(9);
  if (slot < 0 || field(0) !== 0x5053425a || field(1) !== 1 || field(2) !== 48 || field(3) !== snapshot.context.accountGeneration
    || field(4) !== snapshot.context.viewGeneration || field(5) !== snapshot.revision || field(6) !== slot || !streamGeneration(field(7))
    || field(10) !== 0 || field(11) !== 0 || width === 0 || height === 0 || width > 320 || height > 180 || buffer.byteLength !== 48 + width * height * 4) throw streamError('invalid-native-picker-frame');
  return { width, height, revision: field(7), rgba: new Uint8ClampedArray(buffer, 48) };
}

export class StreamPickerClient {
  private snapshot: PickerSnapshot | null = null;
  private pending = 0;
  private listTask: Promise<PickerSnapshot> | null = null;
  private epoch = 0;
  private presentation: symbol | null = null;
  private pauseTask: Promise<void> | null = null;
  private pauseComplete = false;
  private readonly session: StreamSession;

  constructor(session: StreamSession) { this.session = session; }

  claimPresentation(): () => void {
    if (this.presentation || !this.session.state()) throw streamError('native-picker-presentation-unavailable');
    const owner = Symbol();
    this.presentation = owner;
    return () => { if (this.presentation === owner) this.presentation = null; };
  }

  list(kind: PickerSource['kind']): Promise<PickerSnapshot> {
    if (this.listTask) return Promise.reject(streamError('native-picker-busy'));
    if (this.pauseTask && !this.pauseComplete) return Promise.reject(streamError('native-picker-cleanup-incomplete'));
    const context = this.session.state()?.context;
    if (!context) return Promise.reject(streamError('stale-native-stream-context'));
    this.pauseTask = null;
    this.pauseComplete = false;
    this.snapshot = null;
    const epoch = ++this.epoch;
    const task = this.session.listSources(kind).then(value => {
      if (this.epoch !== epoch || !this.session.state()) throw streamError('stale-native-stream-context');
      const snapshot = readPickerSnapshot(value, context);
      if (snapshot.sources.some(source => source.kind !== kind)) throw streamError('invalid-native-picker-source');
      this.snapshot = snapshot;
      return snapshot;
    }).finally(() => { if (this.listTask === task) this.listTask = null; });
    this.listTask = task;
    return task;
  }

  async frame(id: string, after = 0) {
    const snapshot = this.snapshot;
    const source = snapshot?.sources.find(source => source.id === id);
    if (!snapshot || !source || !this.session.state()) throw streamError('stale-native-picker-source');
    if (this.pending >= 3) return null;
    const epoch = this.epoch;
    this.pending++;
    try {
      const buffer = await this.session.sourcePreview(id, after);
      if (epoch !== this.epoch || this.snapshot !== snapshot || !this.session.state()) return null;
      if (buffer instanceof ArrayBuffer && buffer.byteLength === 0) return null;
      const frame = readPickerFrame(buffer, snapshot, source);
      return frame.revision > after ? frame : null;
    } finally { this.pending--; }
  }

  pause(): Promise<void> {
    if (this.pauseTask) return this.pauseTask;
    this.epoch++;
    this.snapshot = null;
    const listed = this.listTask;
    this.pauseTask = (async () => {
      if (listed) await listed.catch(() => undefined);
      if (this.session.state()) await this.session.pausePicker();
      else await this.session.stop();
      this.pauseComplete = true;
    })();
    return this.pauseTask;
  }
}
