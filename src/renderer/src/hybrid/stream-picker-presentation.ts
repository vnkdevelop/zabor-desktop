import { streamError } from './stream-contract.ts';
import type { PickerSnapshot, PickerSource, StreamPickerClient } from './stream-picker.ts';

export interface PickerPresentationState {
  kind: PickerSource['kind'];
  loading: boolean;
  snapshot: PickerSnapshot | null;
  error: unknown;
}

export class StreamPickerPresentation {
  private stopped = false;
  private dirty = false;
  private task: Promise<void> | null = null;
  private cleanup: Promise<void> | null = null;
  private state: PickerPresentationState;
  private readonly release: () => void;
  readonly client: StreamPickerClient;
  private readonly publish: (state: PickerPresentationState) => void;

  constructor(client: StreamPickerClient, kind: PickerSource['kind'], publish: (state: PickerPresentationState) => void) {
    this.client = client;
    this.publish = publish;
    this.release = client.claimPresentation();
    this.state = { kind, loading: true, snapshot: null, error: null };
  }

  change(kind: PickerSource['kind'], force = false): Promise<void> {
    if (this.stopped) return Promise.reject(streamError('native-picker-presentation-closed'));
    const sameKind = kind === this.state.kind;
    if (sameKind && this.task) return this.task;
    if (sameKind && !force && this.state.snapshot && !this.state.error && this.state.snapshot.sources.length > 0) return Promise.resolve();
    this.state = sameKind && this.state.snapshot
      ? { ...this.state, loading: false, error: null }
      : { kind, loading: true, snapshot: null, error: null };
    this.publish(this.state);
    this.dirty = true;
    if (this.task) return this.task;
    const task = this.pump().finally(() => { if (this.task === task) this.task = null; });
    this.task = task;
    return task;
  }

  private async pump(): Promise<void> {
    while (this.dirty && !this.stopped) {
      this.dirty = false;
      const expected = this.state;
      try {
        const snapshot = await this.client.list(expected.kind);
        if (this.stopped || this.state !== expected) continue;
        this.state = { ...expected, snapshot, loading: false };
        this.publish(this.state);
      } catch (error) {
        if (this.stopped || this.state !== expected) continue;
        this.state = { ...expected, loading: false, error };
        this.publish(this.state);
      }
    }
  }

  close(): Promise<void> {
    if (this.cleanup) return this.cleanup;
    this.stopped = true;
    this.dirty = false;
    this.cleanup = (async () => {
      let failed: unknown;
      try { if (this.task) await this.task; } catch (error) { failed = error; }
      await this.client.pause();
      if (failed) throw failed;
      this.release();
    })();
    return this.cleanup;
  }
}
