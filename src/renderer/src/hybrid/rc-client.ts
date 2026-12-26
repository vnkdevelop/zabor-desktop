import { readRcCleanup, readRcProjection, readRcSubmission, sameRcContext, validRcInput } from './rc-contract.ts';
import type { RcAction, RcContext, RcInput, RcOperation, RcProjection, RcReference } from './rc-contract.ts';

export interface RcPorts {
  invoke(command: string, args: Record<string, unknown>): Promise<unknown>;
  current(context: RcContext): boolean;
  project(value: RcProjection): void;
  failure(error: unknown): void;
}

function nativeCode(error: unknown): string | undefined {
  return typeof error === 'string' ? error : (error as { code?: string; message?: string })?.code ?? (error as Error)?.message;
}

export class RcClient {
  private readonly ports: RcPorts;
  private projection: RcProjection;
  private queue: RcAction[] = [];
  private sequence = 0;
  private running: Promise<void> | null = null;
  private cleanupTask: Promise<void> | null = null;
  private stopTask: Promise<void> | null = null;
  private pollTask: Promise<void> | null = null;
  private hintsTask: Promise<void> | null = null;
  private closed = false;
  private failed = false;

  constructor(ports: RcPorts, initial: unknown) {
    this.ports = ports;
    this.projection = readRcProjection(initial);
    if (!ports.current(this.projection.context)) throw new Error('stale-native-rc-context');
    ports.project(this.projection);
  }

  accept(value: unknown): boolean {
    const next = readRcProjection(value);
    if (this.closed || this.failed || !this.ports.current(next.context) || !sameRcContext(next.context, this.projection.context)
      || next.revision <= this.projection.revision) return false;
    const old = this.projection.target ?? this.projection.host;
    const current = next.target ?? next.host;
    if (old?.handle !== current?.handle || old?.sourceHandle !== current?.sourceHandle) {
      this.queue = [];
      this.sequence = 0;
    }
    this.projection = next;
    this.ports.project(next);
    if (next.phase === 'failed' || next.cleanup === 'failed') this.fail(new Error('native-rc-cleanup-incomplete'));
    return true;
  }

  private target(peer: string, host = false): RcReference {
    const reference = host ? this.projection.host : this.projection.target;
    if (this.closed || this.failed || !this.ports.current(this.projection.context) || !reference || reference.peer !== peer) throw new Error('native-rc-reference-required');
    return reference;
  }

  validateReference(peer: string): void { this.target(peer); }

  state(): RcProjection { return this.projection; }

  refresh(): Promise<void> {
    if (this.pollTask) return this.pollTask;
    if (this.closed || this.failed || !this.ports.current(this.projection.context)) return Promise.reject(new Error('stale-native-rc-context'));
    const context = this.projection.context;
    const task = this.ports.invoke('rc_state', { context }).then(value => { if (!this.closed && !this.failed) this.accept(value); })
      .catch(error => { if (this.closed && nativeCode(error) === 'rc-stale') return; this.fail(error); throw error; })
      .finally(() => { if (this.pollTask === task) this.pollTask = null; });
    this.pollTask = task;
    return task;
  }

  operation(peer: string, operation: RcOperation): void {
    const reference = this.target(peer, operation.kind === 'revoke-host');
    if (operation.kind === 'stop' || operation.kind === 'reset') {
      void this.stop().catch(error => this.ports.failure(error));
      return;
    }
    if (operation.kind === 'input') {
      if (!validRcInput(operation.input)) throw new Error('invalid-native-rc-input');
      const release = (operation.input.kind === 'key' || operation.input.kind === 'mouse') && !operation.input.down;
      if (this.projection.phase !== 'ready' || (this.projection.hostActive && !release)) return;
    }
    if (operation.kind === 'start' && this.projection.phase !== 'inactive') throw new Error('stale-native-rc-request');
    if (this.sequence === 0xffffffff) { this.fail(new Error('native-rc-sequence-exhausted')); return; }
    const action: RcAction = { context: this.projection.context, handle: reference.handle, sourceHandle: reference.sourceHandle,
      sequence: ++this.sequence, operation: structuredClone(operation) };
    const move = operation.kind === 'input' && operation.input.kind === 'move';
    const last = this.queue.at(-1);
    if (move && last?.operation.kind === 'input' && last.operation.input.kind === 'move') this.queue[this.queue.length - 1] = action;
    else if (this.queue.length < 32) this.queue.push(action);
    else if (!move) { this.fail(new Error('native-rc-input-queue-full')); return; }
    this.drain();
  }

  input(peer: string, input: RcInput): void { this.operation(peer, { kind: 'input', input }); }

  private drain(): void {
    if (this.running || this.closed || this.failed) return;
    this.running = (async () => {
      while (this.queue.length && !this.closed && !this.failed) {
        const action = this.queue.shift()!;
        if (!this.ports.current(action.context)) { this.fail(new Error('stale-native-rc-context')); break; }
        let result: unknown;
        try { result = await this.ports.invoke('rc_action', { action }); }
        catch (error) {
          const code = typeof error === 'string' ? error : (error as { code?: string; message?: string })?.code ?? (error as Error)?.message;
          if (action.operation.kind === 'input' && action.operation.input.kind === 'move' && code === 'rc-queue-full') continue;
          throw error;
        }
        const reference = action.operation.kind === 'revoke-host' ? this.projection.host : this.projection.target;
        if (!this.closed && !this.failed && sameRcContext(action.context, this.projection.context)
          && reference?.handle === action.handle && reference.sourceHandle === action.sourceHandle) readRcSubmission(result, action);
      }
    })().catch(error => this.fail(error)).finally(() => { this.running = null; if (this.queue.length) this.drain(); });
  }

  hints(peer: string, bounds: [number, number, number, number], blocked: boolean): Promise<void> {
    const reference = this.target(peer);
    if (!bounds.every(Number.isFinite) || bounds[2] <= 0 || bounds[3] <= 0 || typeof blocked !== 'boolean') throw new Error('invalid-native-rc-surface');
    if (this.hintsTask) return this.hintsTask;
    const task = this.ports.invoke('rc_surface_hints', { context: this.projection.context, sourceHandle: reference.sourceHandle, bounds, blocked }).then(() => undefined)
      .catch(error => { if (this.closed && nativeCode(error) === 'rc-stale') return; this.fail(error); throw error; })
      .finally(() => { if (this.hintsTask === task) this.hintsTask = null; });
    this.hintsTask = task;
    return task;
  }

  private fail(error: unknown): void {
    if (this.failed) return;
    this.failed = true;
    this.queue = [];
    this.ports.failure(error);
    void this.closeNative().catch(failure => this.ports.failure(failure));
  }

  private closeNative(): Promise<void> {
    if (this.cleanupTask) return this.cleanupTask;
    try {
      const context = this.projection.context;
      this.cleanupTask = this.ports.invoke('rc_close_view', { context }).then(value => readRcCleanup(value, context));
    } catch (error) {
      this.cleanupTask = Promise.reject(error);
    }
    return this.cleanupTask;
  }

  stop(): Promise<void> {
    if (this.stopTask) return this.stopTask;
    this.closed = true;
    this.queue = [];
    this.stopTask = (async () => {
      const [cleanup, input, poll, hints] = await Promise.allSettled([this.closeNative(), this.running, this.pollTask, this.hintsTask]);
      if (cleanup.status === 'rejected') throw cleanup.reason;
      if (input.status === 'rejected') throw input.reason;
      if (poll.status === 'rejected') throw poll.reason;
      if (hints.status === 'rejected') throw hints.reason;
    })();
    return this.stopTask;
  }
}
