import {
  readInterestReceipt, readVolumeReceipt, readStreamFrame, readStreamSnapshot, sameStreamContext, sameStreamSource, streamError, streamGeneration, streamId, validStreamContext,
  type StreamContext, type StreamFrame, type StreamInterest, type StreamSnapshot, type StreamSource
} from './stream-contract.ts';

export interface StreamDependencies {
  invoke: <T>(command: string, args: Record<string, unknown>) => Promise<T>;
  current: (context: StreamContext) => boolean;
  hidden: () => boolean;
  schedule: (callback: (time: number) => void) => number;
  cancel: (handle: number) => void;
  failure: (error: unknown) => void;
  volume?: (peer: string) => number;
}

interface Subscription {
  live: boolean;
  needsFrame: boolean;
  publish: (frame: StreamFrame | null) => void;
}

export class StreamSession {
  private snapshot: StreamSnapshot;
  private stopped = false;
  private stopTask: Promise<void> | null = null;
  private interestRevision = 0;
  private desired: StreamInterest | null = null;
  private accepted: StreamInterest | null = null;
  private interestTask: Promise<void> | null = null;
  private sentInterest: StreamInterest | null = null;
  private scheduled: number | null = null;
  private lastRead = -Infinity;
  private ipcDurationMs = 0;
  private emptyPolls = 0;
  private subscriptions = new Map<string, Set<Subscription>>();
  private cache = new Map<number, StreamFrame>();
  private inFlight = new Map<number, Promise<void>>();
  private listeners = new Set<() => void>();
  private readEpochs = [0, 0, 0];
  private captureTask: Promise<boolean> | null = null;
  private captureQuality: string | null = null;
  private captureStopped: Promise<void> | null = null;
  private snapshotTask: Promise<boolean> | null = null;
  private volumeTask: Promise<void> | null = null;
  private volumes = new Map<number, { source: StreamSource; volume: number }>();
  private restoreVolumeTask: Promise<void> | null = null;
  private restoreVolumeSources = new Map<number, StreamSource>();
  private readonly dependencies: StreamDependencies;

  constructor(dependencies: StreamDependencies, snapshot: unknown) {
    this.dependencies = dependencies;
    this.snapshot = readStreamSnapshot(snapshot);
    if (!dependencies.current(this.snapshot.context)) throw streamError('stale-native-stream-context');
  }

  state(): StreamSnapshot | null { return this.stopped || !this.current() ? null : this.snapshot; }
  has(peer: string): boolean { return this.state()?.sources.some(source => source.peer === peer) ?? false; }
  stats() { return { cached: this.cache.size, pending: this.inFlight.size, surfaces: this.surfaceCount(), interestPending: this.interestTask !== null }; }

  refreshSnapshot(): Promise<boolean> {
    if (this.snapshotTask) return this.snapshotTask;
    if (this.stopped || !this.current()) return Promise.reject(streamError('stale-native-stream-context'));
    const context = this.snapshot.context;
    const task = this.dependencies.invoke<unknown>('stream_state', { context }).then(value => this.updateSnapshot(value))
      .finally(() => { if (this.snapshotTask === task) this.snapshotTask = null; });
    this.snapshotTask = task;
    return task;
  }

  setVolume(peer: string, volume: number): Promise<void> {
    if (!Number.isInteger(volume) || volume < 0 || volume > 200) return Promise.reject(streamError('invalid-native-stream-request'));
    if (this.stopped || !this.current()) return Promise.reject(streamError('stale-native-stream-context'));
    const source = this.snapshot.sources.find(source => source.peer === peer && peer !== this.snapshot.context.owner);
    if (!source) return Promise.reject(streamError('stale-native-stream-source'));
    this.volumes.set(source.slot, { source, volume });
    if (!this.volumeTask) {
      this.volumeTask = this.drainVolumes();
    }
    return this.volumeTask;
  }

  restoreVolumes(sources: StreamSource[] = this.snapshot.sources): void {
    if (!this.dependencies.volume || this.stopped || !this.current()) return;
    for (const source of sources) if (source.peer !== this.snapshot.context.owner) this.restoreVolumeSources.set(source.slot, source);
    if (!this.restoreVolumeSources.size || this.restoreVolumeTask) return;
    this.restoreVolumeTask = this.restorePendingVolumes();
    void this.restoreVolumeTask.catch(this.dependencies.failure);
  }

  private async restorePendingVolumes(): Promise<void> {
    try {
      await Promise.resolve();
      if (this.volumeTask) await this.volumeTask.catch(() => undefined);
      while (this.restoreVolumeSources.size && !this.stopped && this.current()) {
        const [slot, source] = this.restoreVolumeSources.entries().next().value!;
        this.restoreVolumeSources.delete(slot);
        if (!this.snapshot.sources.some(current => sameStreamSource(current, source))) continue;
        try { await this.setVolume(source.peer, this.dependencies.volume!(source.peer)); }
        catch (error) { this.dependencies.failure(error); }
      }
    } finally { this.restoreVolumeTask = null; }
  }

  private async drainVolumes(): Promise<void> {
    try { do { await this.pumpVolumes(); } while (this.volumes.size && !this.stopped); }
    finally { this.volumeTask = null; }
  }

  private async pumpVolumes(): Promise<void> {
    while (this.volumes.size && !this.stopped) {
      const [slot, { source, volume }] = this.volumes.entries().next().value!;
      this.volumes.delete(slot);
      if (!this.current() || !this.snapshot.sources.some(current => sameStreamSource(current, source))) {
        this.volumes.clear();
        throw streamError('stale-native-stream-source');
      }
      const context = this.snapshot.context;
      try {
        const receipt = await this.dependencies.invoke<unknown>('stream_volume', { request: { context, slot, sourceGeneration: source.sourceGeneration, volume } });
        readVolumeReceipt(receipt, context, source, volume);
        if (this.stopped || !this.current() || !this.snapshot.sources.some(current => sameStreamSource(current, source))) throw streamError('stale-native-stream-source');
      } catch (error) { this.volumes.clear(); throw error; }
    }
  }

  async listSources(kind: 'screen' | 'window' | 'camera'): Promise<unknown> {
    if (this.stopped || !this.current()) throw streamError('stale-native-stream-context');
    const result = await this.dependencies.invoke<unknown>('stream_picker_list', { context: this.snapshot.context, kind });
    if (this.stopped || !this.current()) throw streamError('stale-native-stream-context');
    return result;
  }

  async sourcePreview(source: string, after: number): Promise<ArrayBuffer> {
    if (this.stopped || !this.current()) throw streamError('stale-native-stream-context');
    const result = await this.dependencies.invoke<ArrayBuffer>('stream_picker_frame', { context: this.snapshot.context, source, after });
    if (this.stopped || !this.current()) throw streamError('stale-native-stream-context');
    return result;
  }

  async pausePicker(): Promise<void> {
    const result = await this.dependencies.invoke<{ context?: unknown; previewsStopped?: unknown }>('stream_picker_pause', { context: this.snapshot.context });
    if (!result || !validStreamContext(result.context) || !sameStreamContext(result.context, this.snapshot.context) || result.previewsStopped !== true) {
      throw streamError('invalid-native-picker-cleanup-receipt');
    }
  }

  subscribeState(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  }

  clearLocalSource(): void {
    const owner = this.snapshot.context.owner;
    const removed = this.snapshot.sources.filter(source => source.peer === owner);
    if (!removed.length) return;
    this.snapshot = {
      ...this.snapshot,
      sources: this.snapshot.sources.filter(source => source.peer !== owner)
    };
    for (const slot of new Set(removed.map(source => source.slot))) {
      this.readEpochs[slot]++;
      this.cache.delete(slot);
      this.volumes.delete(slot);
      this.restoreVolumeSources.delete(slot);
    }
    const entries = this.subscriptions.get(owner);
    if (entries) {
      this.subscriptions.delete(owner);
      for (const subscription of entries) {
        subscription.needsFrame = true;
        this.publish(subscription, null);
      }
    }
    this.captureTask = null;
    this.captureQuality = null;
    this.captureStopped = null;
    this.notify();
  }

  updateSnapshot(value: unknown): boolean {
    const next = readStreamSnapshot(value);
    if (this.stopped || !this.dependencies.current(next.context) || !sameStreamContext(next.context, this.snapshot.context)) return false;
    if (next.revision <= this.snapshot.revision) return false;
    const previous = this.snapshot;
    this.snapshot = next;
    for (const old of previous.sources) {
      if (next.sources.some(source => sameStreamSource(source, old))) continue;
      this.readEpochs[old.slot]++;
      this.cache.delete(old.slot);
      for (const subscription of this.subscriptions.get(old.peer) ?? []) { subscription.needsFrame = true; this.publish(subscription, null); }
    }
    this.accepted = null;
    this.desired = null;
    this.restoreVolumes(next.sources.filter(source => !previous.sources.some(old => sameStreamSource(old, source))));
    this.refreshInterest();
    this.notify();
    return true;
  }

  subscribe(peer: string, live: boolean, publish: Subscription['publish']): () => void {
    if (!streamId(peer) || this.stopped || this.surfaceCount() >= 64) throw streamError('native-stream-surface-unavailable');
    const subscription: Subscription = { live, needsFrame: true, publish };
    let entries = this.subscriptions.get(peer);
    if (!entries) { entries = new Set(); this.subscriptions.set(peer, entries); }
    entries.add(subscription);
    const source = this.snapshot.sources.find(source => source.peer === peer);
    const frame = source && this.cache.get(source.slot);
    if (frame && sameStreamSource(frame.source, source!) && this.current() && !this.dependencies.hidden()) {
      subscription.needsFrame = false;
      this.publish(subscription, frame);
    } else this.publish(subscription, null);
    this.refreshInterest();
    return () => {
      if (!entries.delete(subscription)) return;
      if (entries.size === 0) this.subscriptions.delete(peer);
      this.publish(subscription, null);
      this.refreshInterest();
    };
  }

  refreshInterest(): void {
    if (this.stopped) return;
    if (!this.current()) { this.fail(streamError('stale-native-stream-context')); return; }
    const visible = !this.dependencies.hidden();
    if (!visible) {
      this.cache.clear();
      this.ipcDurationMs = 0;
      this.emptyPolls = 0;
      for (const entries of this.subscriptions.values()) for (const subscription of entries) {
        if (subscription.needsFrame) continue;
        subscription.needsFrame = true;
        this.publish(subscription, null);
      }
    }
    const slots = visible ? this.snapshot.sources.filter(source => this.wants(source.peer)).map(source => source.slot).sort((a, b) => a - b) : [];
    const focus = visible ? this.snapshot.sources.find(source => source.peer !== this.snapshot.context.owner && [...this.subscriptions.get(source.peer) ?? []].some(subscription => subscription.live))?.slot ?? null : null;
    if (this.desired && this.desired.visible === visible && this.desired.focus === focus && this.equalSlots(this.desired.slots, slots)) { this.wake(); return; }
    if (!streamGeneration(this.interestRevision + 1)) { this.fail(streamError('native-stream-generation-exhausted')); return; }
    for (let slot = 0; slot < 3; slot++) {
      if (this.desired && this.desired.slots.includes(slot) !== slots.includes(slot)) this.readEpochs[slot]++;
    }
    this.desired = { context: this.snapshot.context, revision: ++this.interestRevision, stateRevision: this.snapshot.revision, visible, slots, focus };
    this.accepted = null;
    this.cancelScheduled();
    this.startInterest();
  }

  startCapture(source: string, quality: 'high' | 'medium' | 'low' | 'camera', includeAudio: boolean, allowRemoteControl: boolean): Promise<boolean> {
    if (this.stopped || !this.current() || !streamId(source)) return Promise.reject(streamError('stale-native-stream-context'));
    if (this.captureTask && !this.captureStopped) return Promise.reject(streamError('native-stream-capture-busy'));
    const context = this.snapshot.context;
    const previousStop = this.captureStopped;
    this.captureStopped = null;
    this.captureQuality = quality;
    this.captureTask = (async () => {
      if (previousStop) await previousStop;
      if (this.stopped || !this.current()) throw streamError('stale-native-stream-context');
      const result = await this.dependencies.invoke<unknown>('stream_capture', { action: { kind: 'start', context, source, quality, includeAudio, allowRemoteControl } });
      this.checkCaptureReceipt(result, context, 'started');
      return true;
    })();
    return this.captureTask;
  }

  confirmCapture(quality: string): Promise<boolean> {
    if (this.stopped || !this.current() || !this.captureTask || quality !== this.captureQuality || this.captureStopped) return Promise.reject(streamError('native-stream-start-not-confirmed'));
    return this.captureTask;
  }

  ownsCapture(request: Promise<boolean>): boolean { return this.captureTask === request; }

  captureActive(request: Promise<boolean>): boolean { return this.ownsCapture(request) && !this.captureStopped && !this.stopped && this.current(); }

  ownsCaptureStop(request: Promise<void>): boolean { return this.captureStopped === request; }

  stopCapture(): Promise<void> {
    if (this.captureStopped) return this.captureStopped;
    if (this.stopped || !this.current()) return Promise.reject(streamError('stale-native-stream-context'));
    const context = this.snapshot.context;
    const started = this.captureTask;
    this.captureStopped = (async () => {
      if (started) await started.catch(() => undefined);
      if (this.stopped || !this.current()) throw streamError('stale-native-stream-context');
      const result = await this.dependencies.invoke<unknown>('stream_capture', { action: { kind: 'stop', context } });
      this.checkCaptureReceipt(result, context, 'stopped');
    })();
    return this.captureStopped;
  }

  stop(): Promise<void> {
    if (this.stopTask) return this.stopTask;
    const context = this.snapshot.context;
    this.stopped = true;
    this.volumes.clear();
    this.restoreVolumeSources.clear();
    this.accepted = null;
    this.cancelScheduled();
    this.cache.clear();
    this.ipcDurationMs = 0;
    this.emptyPolls = 0;
    for (const entries of this.subscriptions.values()) for (const subscription of entries) this.publish(subscription, null);
    this.subscriptions.clear();
    this.notify();
    this.stopTask = this.finish(context);
    return this.stopTask;
  }

  private async finish(context: StreamContext): Promise<void> {
    let failed: unknown;
    if (!this.dependencies.current(context)) {
      this.desired = null;
    } else if (streamGeneration(this.interestRevision + 1)) {
      this.desired = { context, revision: ++this.interestRevision, stateRevision: this.snapshot.revision, visible: false, slots: [], focus: null };
      this.startInterest();
    } else failed = streamError('native-stream-generation-exhausted');
    try {
      if (this.interestTask) await this.interestTask;
      if (this.desired !== this.sentInterest) { this.startInterest(); if (this.interestTask) await this.interestTask; }
    } catch (error) {
      const code = error instanceof Error ? error.message : error;
      if (code !== 'native-stream-sources-changed' && code !== 'stale-native-stream-context') failed ??= error;
    }
    const reads = await Promise.allSettled([...this.inFlight.values()]);
    for (const read of reads) {
      if (read.status !== 'rejected') continue;
      const code = read.reason instanceof Error ? read.reason.message : read.reason;
      if (code !== 'stale-native-stream-context') failed ??= read.reason;
    }
    await Promise.allSettled([this.captureTask, this.captureStopped, this.snapshotTask, this.volumeTask, this.restoreVolumeTask].filter((task): task is Promise<any> => task !== null));
    try {
      const receipt = await this.dependencies.invoke<{ context?: unknown; cleanupComplete?: unknown }>('stream_close_view', { context });
      if (!receipt || !validStreamContext(receipt.context) || !sameStreamContext(receipt.context, context) || receipt.cleanupComplete !== true) {
        throw streamError('invalid-native-stream-cleanup-receipt');
      }
    } catch (error) {
      const code = error instanceof Error ? error.message : error;
      if (code !== 'stale-native-stream-context') failed ??= error;
    }
    this.desired = null;
    if (failed) throw failed;
  }

  private current(): boolean { return this.dependencies.current(this.snapshot.context); }
  private surfaceCount(): number { return [...this.subscriptions.values()].reduce((sum, entries) => sum + entries.size, 0); }
  private wants(peer: string): boolean { return [...this.subscriptions.get(peer) ?? []].some(entry => entry.live || entry.needsFrame); }
  private equalSlots(left: number[], right: number[]): boolean { return left.length === right.length && left.every((slot, index) => slot === right[index]); }
  private notify(): void { for (const listener of this.listeners) listener(); }
  private publish(subscription: Subscription, frame: StreamFrame | null): void {
    try { subscription.publish(frame); } catch (error) { this.dependencies.failure(error); }
  }

  private startInterest(): void {
    if (this.interestTask) return;
    const task = this.pumpInterest().finally(() => { if (this.interestTask === task) this.interestTask = null; });
    this.interestTask = task;
    void task.catch(error => {
      if (!this.stopped && (error instanceof Error ? error.message : error) !== 'stale-native-stream-context') this.fail(error);
    });
  }

  private async pumpInterest(): Promise<void> {
    while (this.desired && this.desired !== this.sentInterest) {
      const expected: StreamInterest = this.desired;
      let reply: unknown;
      try { reply = await this.dependencies.invoke<unknown>('stream_interest', { interest: expected }); }
      catch (error) {
        const code = error instanceof Error ? error.message : error;
        if (!this.stopped && this.current() && code === 'native-stream-host-hidden' && (this.dependencies.hidden() || this.desired !== expected)) {
          this.refreshInterest();
          if (this.desired === expected) throw error;
          continue;
        }
        if (this.stopped || !this.current() || code !== 'native-stream-sources-changed') throw error;
        await this.refreshSnapshot();
        if (!this.current() || this.snapshot.revision <= expected.stateRevision || this.desired === expected) throw error;
        continue;
      }
      readInterestReceipt(reply, expected);
      this.sentInterest = expected;
      if (!this.stopped && this.current() && this.desired === expected) { this.accepted = expected; this.wake(); }
    }
  }

  private cancelScheduled(): void {
    if (this.scheduled !== null) this.dependencies.cancel(this.scheduled);
    this.scheduled = null;
  }

  private wake(): void {
    if (this.stopped || !this.current() || this.dependencies.hidden() || this.scheduled !== null || !this.accepted?.slots.length) return;
    if (!this.snapshot.sources.some(source => this.accepted!.slots.includes(source.slot) && this.wants(source.peer) && !this.inFlight.has(source.slot))) return;
    this.scheduled = this.dependencies.schedule(time => { this.scheduled = null; this.tick(time); });
  }

  private readIntervalMs(): number {
    const base = this.ipcDurationMs > 66 ? 16 : 12;
    const backoff = this.emptyPolls >= 4 ? Math.min(12 + (this.emptyPolls - 3) * 4, 28) : 12;
    return Math.max(base, backoff);
  }

  private tick(time: number): void {
    const interest = this.accepted;
    if (this.stopped || !this.current() || this.dependencies.hidden() || !interest) return;
    if (time - this.lastRead < this.readIntervalMs()) { this.wake(); return; }
    let startedAny = false;
    for (const source of this.snapshot.sources) {
      if (!interest.slots.includes(source.slot) || !this.wants(source.peer) || this.inFlight.has(source.slot)) continue;
      startedAny = true;
      const epoch = this.readEpochs[source.slot];
      const task = this.read(source, epoch).catch(error => {
        if ((error instanceof Error ? error.message : error) !== 'stale-native-stream-context' && !this.stopped
          && this.readEpochs[source.slot] === epoch && this.desired?.slots.includes(source.slot)
          && this.snapshot.sources.some(current => sameStreamSource(current, source))) this.fail(error);
      }).finally(() => {
        if (this.inFlight.get(source.slot) === task) this.inFlight.delete(source.slot);
        this.wake();
      });
      this.inFlight.set(source.slot, task);
    }
    if (startedAny) this.lastRead = time;
  }

  private async read(source: StreamSource, epoch: number): Promise<void> {
    const started = typeof performance !== 'undefined' ? performance.now() : 0;
    const buffer = await this.dependencies.invoke<ArrayBuffer>('stream_frame', { request: { context: this.snapshot.context, slot: source.slot, sourceGeneration: source.sourceGeneration } });
    if (this.stopped || !this.current() || this.dependencies.hidden() || this.readEpochs[source.slot] !== epoch || !this.desired?.slots.includes(source.slot)
      || !this.snapshot.sources.some(current => sameStreamSource(current, source)) || !this.wants(source.peer)) return;
    if (buffer instanceof ArrayBuffer && buffer.byteLength === 0) {
      this.emptyPolls = Math.min(this.emptyPolls + 1, 8);
      return;
    }
    this.emptyPolls = 0;
    if (typeof performance !== 'undefined') {
      const elapsed = Math.max(0, performance.now() - started);
      this.ipcDurationMs = this.ipcDurationMs === 0 ? elapsed : this.ipcDurationMs * 0.7 + elapsed * 0.3;
    }
    const frame = readStreamFrame(buffer, this.snapshot.context, source);
    const previous = this.cache.get(source.slot);
    if (previous && sameStreamSource(previous.source, source) && previous.sequence >= frame.sequence) return;
    this.cache.set(source.slot, frame);
    for (const subscription of this.subscriptions.get(source.peer) ?? []) {
      if (!subscription.live && !subscription.needsFrame) continue;
      subscription.needsFrame = false;
      this.publish(subscription, frame);
    }
    this.refreshInterest();
  }

  private checkCaptureReceipt(value: unknown, context: StreamContext, kind: 'started' | 'stopped'): void {
    const receipt = value as { context?: unknown; kind?: unknown; sharing?: unknown; cleanupComplete?: unknown } | null;
    if (this.stopped || !this.current() || !receipt || !validStreamContext(receipt.context) || !sameStreamContext(receipt.context, context)
      || receipt.kind !== kind || receipt.sharing !== (kind === 'started') || (kind === 'stopped' && receipt.cleanupComplete !== true)) {
      throw streamError('invalid-native-stream-capture-receipt');
    }
  }

  private fail(error: unknown): void {
    this.dependencies.failure(error);
    void this.stop().catch(cleanup => this.dependencies.failure(cleanup));
  }
}
