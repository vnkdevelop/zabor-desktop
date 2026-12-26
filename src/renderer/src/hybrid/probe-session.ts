import { decodeProbeFrame, type ProbeFrame } from './frame.ts';

export interface ProbeContext {
  generation: number;
  width: number;
  height: number;
}

interface ProbeDependencies {
  invoke: <T>(command: string, args: Record<string, unknown>) => Promise<T>;
  schedule: (callback: (time: number) => void) => number;
  cancel: (handle: number) => void;
  hidden: () => boolean;
  failure: (error: unknown) => void;
}

interface Subscription {
  live: boolean;
  needsFrame: boolean;
  publish: (frame: ProbeFrame | null) => void;
}

export class ProbeSession {
  private revision = 0;
  private context: ProbeContext | null = null;
  private starting: Promise<void> | null = null;
  private scheduled = 0;
  private lastRead = -Infinity;
  private subscriptions = new Map<number, Set<Subscription>>();
  private cache = new Map<number, ProbeFrame>();
  private inFlight = new Map<number, Promise<void>>();
  private frames = 0;
  private peakReads = 0;

  private readonly dependencies: ProbeDependencies;

  constructor(dependencies: ProbeDependencies) { this.dependencies = dependencies; }

  stats() {
    return { generation: this.context?.generation ?? null, frames: this.frames, pending: this.inFlight.size, peakReads: this.peakReads, surfaces: [...this.subscriptions.values()].reduce((count, entries) => count + entries.size, 0) };
  }

  subscribe(stream: number, live: boolean, publish: (frame: ProbeFrame | null) => void): () => void {
    if (!Number.isInteger(stream) || stream < 0 || stream > 2) throw new Error('invalid-probe-stream');
    const subscription: Subscription = { live, needsFrame: true, publish };
    let subscriptions = this.subscriptions.get(stream);
    if (!subscriptions) { subscriptions = new Set(); this.subscriptions.set(stream, subscriptions); }
    subscriptions.add(subscription);
    const frame = this.cache.get(stream);
    if (frame && !this.dependencies.hidden()) {
      publish(frame);
      subscription.needsFrame = false;
    } else publish(null);
    this.wake();
    return () => {
      if (!subscriptions.delete(subscription)) return;
      if (subscriptions.size === 0) this.subscriptions.delete(stream);
      publish(null);
      if (this.subscriptions.size === 0) this.cancelScheduled();
    };
  }

  start(width: number, height: number): Promise<void> {
    if (this.starting) return Promise.reject(new Error('probe-transition-in-progress'));
    const ticket = ++this.revision;
    const previous = this.context;
    this.reset();
    const task = this.begin(ticket, previous, width, height).finally(() => {
      if (this.starting === task) this.starting = null;
    });
    this.starting = task;
    return task;
  }

  async stop(): Promise<void> {
    this.revision++;
    const previous = this.context;
    this.reset();
    const starting = this.starting;
    if (previous) await this.dependencies.invoke('probe_stop', { generation: previous.generation });
    if (starting) await starting;
  }

  wake(): void {
    if (!this.context || this.scheduled || this.dependencies.hidden()) return;
    if (![...this.subscriptions.values()].some(entries => [...entries].some(entry => entry.live || entry.needsFrame))) return;
    this.scheduled = this.dependencies.schedule(time => {
      this.scheduled = 0;
      this.tick(time);
    });
  }

  private cancelScheduled(): void {
    if (this.scheduled) this.dependencies.cancel(this.scheduled);
    this.scheduled = 0;
  }

  private reset(): void {
    this.cancelScheduled();
    this.context = null;
    this.lastRead = -Infinity;
    this.cache.clear();
    for (const subscriptions of this.subscriptions.values()) {
      for (const subscription of subscriptions) { subscription.needsFrame = true; subscription.publish(null); }
    }
  }

  private async begin(ticket: number, previous: ProbeContext | null, width: number, height: number): Promise<void> {
    if (previous) await this.dependencies.invoke('probe_stop', { generation: previous.generation });
    if (ticket !== this.revision) return;
    const context = await this.dependencies.invoke<ProbeContext>('probe_start', { width, height });
    if (ticket !== this.revision) {
      await this.dependencies.invoke('probe_stop', { generation: context.generation });
      return;
    }
    if (!Number.isInteger(context.generation) || context.generation <= 0 || context.generation > 0xffffffff || context.width !== width || context.height !== height) {
      if (Number.isInteger(context.generation) && context.generation > 0 && context.generation <= 0xffffffff) {
        await this.dependencies.invoke('probe_stop', { generation: context.generation });
      }
      throw new Error('invalid-probe-context');
    }
    this.context = context;
    this.wake();
  }

  private tick(time: number): void {
    const context = this.context;
    if (!context || this.dependencies.hidden()) return;
    if (time - this.lastRead < 1000 / 30) { this.wake(); return; }
    const ticket = this.revision;
    const streams = [...this.subscriptions.entries()].filter(([stream, entries]) => !this.inFlight.has(stream) && [...entries].some(entry => entry.live || entry.needsFrame)).map(([stream]) => stream);
    if (streams.length === 0) return;
    this.lastRead = time;
    for (const stream of streams) {
      const task = this.read(ticket, context, stream).catch(error => {
        if (ticket !== this.revision) return;
        this.revision++;
        this.reset();
        void this.dependencies.invoke('probe_stop', { generation: context.generation }).catch(this.dependencies.failure);
        this.dependencies.failure(error);
      }).finally(() => {
        if (this.inFlight.get(stream) === task) this.inFlight.delete(stream);
        this.wake();
      });
      this.inFlight.set(stream, task);
      this.peakReads = Math.max(this.peakReads, this.inFlight.size);
    }
  }

  private async read(ticket: number, context: ProbeContext, stream: number): Promise<void> {
    const buffer = await this.dependencies.invoke<ArrayBuffer>('probe_frame', { request: { generation: context.generation, stream } });
    if (ticket !== this.revision || this.context !== context || this.dependencies.hidden()) return;
    if (buffer instanceof ArrayBuffer && buffer.byteLength === 0) return;
    const frame = decodeProbeFrame(buffer, context.generation, stream);
    if (frame.width > context.width || frame.height > context.height) throw new Error('probe-frame-size-mismatch');
    const previous = this.cache.get(stream);
    if (previous && frame.sequence <= previous.sequence) return;
    this.cache.set(stream, frame);
    this.frames++;
    for (const subscription of this.subscriptions.get(stream) ?? []) {
      if (!subscription.live && !subscription.needsFrame) continue;
      subscription.needsFrame = false;
      subscription.publish(frame);
    }
  }
}
