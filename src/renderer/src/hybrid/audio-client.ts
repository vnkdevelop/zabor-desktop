export interface AudioContextOwner { generation: number; owner: string }
export interface AudioDevice { deviceId: string; label: string }
export interface AudioDevices { inputs: AudioDevice[]; outputs: AudioDevice[] }
export interface AudioUserState { muted: boolean; deafened: boolean; serverMuted: boolean; serverDeafened: boolean }
export interface AudioLatencyDiagnostics {
  activeProfileUll: boolean;
  denoiserName: string;
  transportMode: string;
  aecEnabled: boolean;
  muted: boolean;
  deafened: boolean;
  ullTxActive: boolean;
  ullRxActive: boolean;
  captureCategory: string;
  capturePeriodMs: number;
  captureMinPeriodMs: number;
  captureQuantumMs: number;
  captureSampleRate: number;
  captureResampling: boolean;
  captureRaw: boolean;
  captureMmcss: boolean;
  captureDiscontinuities: number;
  captureOverruns: number;
  dspQueueWaitUs: number;
  dspAlgoDelayMs: number;
  denoiserP50Us: number;
  denoiserP99Us: number;
  denoiserLastUs: number;
  denoiserMaxUs: number;
  cpuFallbackCount: number;
  ullTxFrameMs: number;
  ullTxEncodeUs: number;
  ullTxQueueMs: number;
  ullTxBufferedBytes: number;
  ullTxPacketsSent: number;
  ullTxPacketsDropped: number;
  ullRxPackets: number;
  ullRxPlcFrames: number;
  ullRxFecRecovered: number;
  ullRxDecodeUs: number;
  ullP2pRttMs: number;
  ullP2pJitterMs: number;
  ullRouteKind: string;
  peerLossPct: number;
  localRxLossPct: number;
  jitterTargetMs: number;
  jitterBufferedMs: number;
  mixerQueueMs: number;
  activeVoiceLanes: number;
  renderCategory: string;
  wasapiPeriodMs: number;
  renderMinPeriodMs: number;
  renderPaddingMs: number;
  renderLateWriteMs: number;
  renderDelayMs: number;
  renderSampleRate: number;
  renderResampling: boolean;
  rawEnabled: boolean;
  mmcssActive: boolean;
  underrunCount: number;
}
export type AudioPreferenceKey = 'inputVolume' | 'outputVolume' | 'selectedInput' | 'selectedOutput'
  | 'noiseSuppression' | 'micThresholdMode' | 'manualThresholdValue' | 'smartNoiseModel'
  | 'speechAnalyzer' | 'echoCancellation' | 'suppressionStrength' | 'ultraLowLatency';
export interface MicTestSnapshot {
  stage: 'idle' | 'arming' | 'recording' | 'ready';
  issue: 'silent' | 'failed' | null;
  prepared: boolean;
  visible: boolean;
  playing: boolean;
  capturedSamples: number;
  storedSamples: number;
  durationSeconds: number;
  positionSeconds: number;
  peakDb: number | null;
  meterDb: number;
}
type Invoke = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;
type Snapshot = MicTestSnapshot;
type Value = Record<string, unknown>;
const preferenceKeys = new Set<AudioPreferenceKey>(['inputVolume', 'outputVolume', 'selectedInput', 'selectedOutput',
  'noiseSuppression', 'micThresholdMode', 'manualThresholdValue', 'smartNoiseModel',
  'speechAnalyzer', 'echoCancellation', 'suppressionStrength', 'ultraLowLatency']);
const invalid = () => new Error('audio-protocol-invalid');
const cancelled = () => new Error('MIC_TEST_CANCELLED');
const empty = (): Snapshot => ({ stage: 'idle', issue: null, prepared: false, visible: false, playing: false,
  capturedSamples: 0, storedSamples: 0, durationSeconds: 0, positionSeconds: 0, peakDb: null, meterDb: -100 });
const object = (value: unknown): Value => {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw invalid();
  return value as Value;
};
const number = (value: unknown, min: number, max: number, integer = false): number => {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < min || value > max || integer && !Number.isSafeInteger(value)) throw invalid();
  return value;
};
const flag = (value: unknown): boolean => { if (typeof value !== 'boolean') throw invalid(); return value; };
function snapshot(value: unknown): Snapshot {
  const item = object(value);
  if (typeof item.stage !== 'string' || !['idle', 'arming', 'recording', 'ready'].includes(item.stage)
    || item.issue !== null && item.issue !== 'silent' && item.issue !== 'failed') throw invalid();
  const decoded: Snapshot = {
    stage: item.stage as Snapshot['stage'], issue: item.issue as Snapshot['issue'],
    prepared: flag(item.prepared), visible: flag(item.visible), playing: flag(item.playing),
    capturedSamples: number(item.capturedSamples, 0, 240000, true), storedSamples: number(item.storedSamples, 0, 240000, true),
    durationSeconds: number(item.durationSeconds, 0, 5), positionSeconds: number(item.positionSeconds, 0, 5),
    peakDb: item.peakDb === null ? null : number(item.peakDb, -120, 771, true), meterDb: number(item.meterDb, -100, 0)
  };
  if (decoded.positionSeconds > decoded.durationSeconds || decoded.playing && (decoded.stage !== 'ready' || !decoded.visible)
    || decoded.stage === 'ready' && (decoded.storedSamples !== 240000 || decoded.durationSeconds !== 5 || decoded.peakDb === null)) throw invalid();
  return decoded;
}
function devices(value: unknown): AudioDevices {
  const item = object(value);
  const list = (value: unknown): AudioDevice[] => {
    if (!Array.isArray(value) || value.length > 128) throw invalid();
    return value.map(value => {
      const item = object(value);
      if (typeof item.deviceId !== 'string' || !item.deviceId || item.deviceId.length > 4096 || typeof item.label !== 'string' || item.label.length > 1024) throw invalid();
      return { deviceId: item.deviceId, label: item.label };
    });
  };
  return { inputs: list(item.inputs), outputs: list(item.outputs) };
}

function userState(value: unknown): AudioUserState {
  const item = object(value);
  return { muted: flag(item.muted), deafened: flag(item.deafened), serverMuted: flag(item.serverMuted), serverDeafened: flag(item.serverDeafened) };
}

function text(value: unknown, maxLen: number): string {
  if (typeof value !== 'string' || value.length > maxLen) throw invalid();
  return value;
}

function diagnostics(value: unknown): AudioLatencyDiagnostics {
  const item = object(value);
  return {
    activeProfileUll: flag(item.activeProfileUll),
    denoiserName: text(item.denoiserName, 64),
    transportMode: text(item.transportMode, 32),
    aecEnabled: flag(item.aecEnabled),
    muted: flag(item.muted),
    deafened: flag(item.deafened),
    ullTxActive: flag(item.ullTxActive),
    ullRxActive: flag(item.ullRxActive),
    captureCategory: text(item.captureCategory, 32),
    capturePeriodMs: number(item.capturePeriodMs, 0, 10000),
    captureMinPeriodMs: number(item.captureMinPeriodMs, 0, 10000),
    captureQuantumMs: number(item.captureQuantumMs, 0, 10000),
    captureSampleRate: number(item.captureSampleRate, 0, 768000, true),
    captureResampling: flag(item.captureResampling),
    captureRaw: flag(item.captureRaw),
    captureMmcss: flag(item.captureMmcss),
    captureDiscontinuities: number(item.captureDiscontinuities, 0, Number.MAX_SAFE_INTEGER, true),
    captureOverruns: number(item.captureOverruns, 0, Number.MAX_SAFE_INTEGER, true),
    dspQueueWaitUs: number(item.dspQueueWaitUs, 0, 10_000_000, true),
    dspAlgoDelayMs: number(item.dspAlgoDelayMs, 0, 10000),
    denoiserP50Us: number(item.denoiserP50Us, 0, 10_000_000, true),
    denoiserP99Us: number(item.denoiserP99Us, 0, 10_000_000, true),
    denoiserLastUs: number(item.denoiserLastUs, 0, 10_000_000, true),
    denoiserMaxUs: number(item.denoiserMaxUs, 0, 10_000_000, true),
    cpuFallbackCount: number(item.cpuFallbackCount, 0, Number.MAX_SAFE_INTEGER, true),
    ullTxFrameMs: number(item.ullTxFrameMs, 0, 1000),
    ullTxEncodeUs: number(item.ullTxEncodeUs, 0, 10_000_000, true),
    ullTxQueueMs: number(item.ullTxQueueMs, 0, 10000),
    ullTxBufferedBytes: number(item.ullTxBufferedBytes, 0, Number.MAX_SAFE_INTEGER, true),
    ullTxPacketsSent: number(item.ullTxPacketsSent, 0, Number.MAX_SAFE_INTEGER, true),
    ullTxPacketsDropped: number(item.ullTxPacketsDropped, 0, Number.MAX_SAFE_INTEGER, true),
    ullRxPackets: number(item.ullRxPackets, 0, Number.MAX_SAFE_INTEGER, true),
    ullRxPlcFrames: number(item.ullRxPlcFrames, 0, Number.MAX_SAFE_INTEGER, true),
    ullRxFecRecovered: number(item.ullRxFecRecovered, 0, Number.MAX_SAFE_INTEGER, true),
    ullRxDecodeUs: number(item.ullRxDecodeUs, 0, 10_000_000, true),
    ullP2pRttMs: number(item.ullP2pRttMs, 0, 10000),
    ullP2pJitterMs: number(item.ullP2pJitterMs, 0, 10000),
    ullRouteKind: text(item.ullRouteKind, 32),
    peerLossPct: number(item.peerLossPct, 0, 100, true),
    localRxLossPct: number(item.localRxLossPct, 0, 100, true),
    jitterTargetMs: number(item.jitterTargetMs, 0, 10000),
    jitterBufferedMs: number(item.jitterBufferedMs, 0, 10000),
    mixerQueueMs: number(item.mixerQueueMs, 0, 10000),
    activeVoiceLanes: number(item.activeVoiceLanes, 0, 1024, true),
    renderCategory: text(item.renderCategory, 32),
    wasapiPeriodMs: number(item.wasapiPeriodMs, 0, 10000),
    renderMinPeriodMs: number(item.renderMinPeriodMs, 0, 10000),
    renderPaddingMs: number(item.renderPaddingMs, 0, 10000),
    renderLateWriteMs: number(item.renderLateWriteMs, 0, 10000),
    renderDelayMs: number(item.renderDelayMs, 0, 10000, true),
    renderSampleRate: number(item.renderSampleRate, 0, 768000, true),
    renderResampling: flag(item.renderResampling),
    rawEnabled: flag(item.rawEnabled),
    mmcssActive: flag(item.mmcssActive),
    underrunCount: number(item.underrunCount, 0, Number.MAX_SAFE_INTEGER, true),
  };
}

export class AudioClient {
  private owner: AudioContextOwner | null = null;
  private epoch = 0;
  private sequence = 0;
  private state = empty();
  private disposed = false;
  private prepared = false;
  private prepareRevision = 0;
  private recordRevision = 0;
  private prepareTask: Promise<void> | null = null;
  private recordTask: Promise<{ durationSeconds: number; peakDb: number }> | null = null;
  private snapshotTask: Promise<void> | null = null;
  private devicesTask: Promise<AudioDevices> | null = null;
  private userStateTask: Promise<AudioUserState> | null = null;
  private diagnosticsTask: Promise<AudioLatencyDiagnostics> | null = null;
  private queue: Promise<unknown> = Promise.resolve();
  private queued = 0;
  private polling = false;
  private preferenceTask: Promise<void> | null = null;
  private readonly pendingPreferences = new Map<AudioPreferenceKey, unknown>();
  private readonly pendingPeerVolumes = new Map<string, number>();
  private pendingUserState: { muted: boolean; deafened: boolean } | null = null;
  private ended: (() => void) | null = null;
  private readonly meters = new Set<(db: number) => void>();
  private readonly snapshots = new Set<(snapshot: MicTestSnapshot) => void>();

  constructor(private readonly invoke: Invoke, private readonly context: () => AudioContextOwner | null,
    private readonly hidden: () => boolean = () => false,
    private readonly report: (error: Error) => void = () => undefined,
    private readonly delay: (ms: number) => Promise<void> = ms => new Promise(resolve => setTimeout(resolve, ms))) {}

  private current(): AudioContextOwner {
    const owner = this.context();
    if (this.disposed || !owner || !Number.isSafeInteger(owner.generation) || owner.generation < 1 || !owner.owner) {
      this.reset();
      throw cancelled();
    }
    if (!this.owner || owner.generation !== this.owner.generation || owner.owner !== this.owner.owner) {
      this.reset();
      this.owner = { ...owner };
    }
    return this.owner!;
  }

  private reset(): void {
    if (!this.owner && this.state.stage === 'idle' && !this.prepared) return;
    const playing = this.state.playing;
    this.owner = null;
    this.epoch++;
    this.sequence = 0;
    this.state = empty();
    this.prepared = false;
    this.prepareRevision++;
    this.recordRevision++;
    this.prepareTask = null;
    this.recordTask = null;
    this.devicesTask = null;
    this.userStateTask = null;
    this.diagnosticsTask = null;
    this.snapshotTask = null;
    this.preferenceTask = null;
    this.pendingPreferences.clear();
    this.pendingPeerVolumes.clear();
    this.pendingUserState = null;
    for (const meter of this.meters) meter(-100);
    for (const listener of this.snapshots) listener({ ...this.state });
    if (playing) this.ended?.();
  }

  private active(epoch: number): boolean {
    try { this.current(); return this.epoch === epoch; } catch { return false; }
  }

  private async request(request: Value, epoch: number): Promise<Value> {
    const owner = this.current();
    const revision = this.recordRevision;
    if (!this.active(epoch)) throw cancelled();
    const reply = object(await this.invoke('audio_action', { generation: owner.generation, request }));
    if (!this.active(epoch)) throw cancelled();
    if (!['devices', 'patch', 'peer-volume', 'user-state', 'set-user-state', 'diagnostics'].includes(String(request.kind)) && revision !== this.recordRevision) throw cancelled();
    if (reply.generation !== owner.generation) throw invalid();
    const result = object(reply.result);
    if (['user-state', 'set-user-state'].includes(String(request.kind)) && result.kind !== 'user-state') throw invalid();
    if (request.kind === 'diagnostics' && result.kind !== 'diagnostics') throw invalid();
    if (result.kind === 'snapshot') {
      const sequence = number(result.sequence, 1, Number.MAX_SAFE_INTEGER, true);
      const next = snapshot(result.snapshot);
      if (sequence > this.sequence) {
        const ended = this.state.playing && !next.playing && next.stage === 'ready' && next.positionSeconds === next.durationSeconds;
        this.state = next;
        this.sequence = sequence;
        for (const meter of this.meters) meter(this.hidden() ? -100 : next.meterDb);
        for (const listener of this.snapshots) listener({ ...next });
        if (ended) this.ended?.();
      }
    } else if (result.kind === 'user-state' && ['user-state', 'set-user-state'].includes(String(request.kind))) {
      userState(result.state);
    } else if (result.kind === 'diagnostics' && request.kind === 'diagnostics') {
      diagnostics(result.diagnostics);
    } else if (result.kind !== 'devices' && !(result.kind === 'applied' && ['patch', 'peer-volume'].includes(String(request.kind)))) throw invalid();
    return result;
  }

  private command(request: Value): Promise<Value> {
    this.current();
    const epoch = this.epoch;
    const revision = this.recordRevision;
    if (this.queued >= 8) return Promise.reject(new Error('audio-command-busy'));
    this.queued++;
    const task = this.queue.then(() => {
      if (request.kind !== 'meter' && revision !== this.recordRevision) throw cancelled();
      return this.request(request, epoch);
    });
    this.queue = task.catch(() => undefined).finally(() => { this.queued--; });
    return task;
  }

  private fire(request: Value): void {
    try {
      void this.command(request).catch(error => {
        if ((error as Error)?.message === 'MIC_TEST_CANCELLED') return;
        this.report(new Error('audio-operation-failed'));
        if (this.state.playing) this.ended?.();
      });
    } catch (error) {
      if ((error as Error)?.message !== 'MIC_TEST_CANCELLED') this.report(new Error('audio-operation-failed'));
    }
  }

  private fetchSnapshot(): Promise<void> {
    if (this.snapshotTask) return this.snapshotTask;
    this.current();
    const epoch = this.epoch;
    const task = this.request({ kind: 'snapshot' }, epoch).then(result => {
      if (result.kind !== 'snapshot') throw invalid();
    }).finally(() => { if (this.snapshotTask === task) this.snapshotTask = null; });
    this.snapshotTask = task;
    return task;
  }

  private startPolling(): void {
    if (this.polling || this.disposed) return;
    this.polling = true;
    void (async () => {
      try {
        while (!this.disposed && (this.prepared || this.meters.size || this.recordTask || this.state.playing)) {
          if (!this.hidden() || this.recordTask) {
            try { await this.fetchSnapshot(); } catch (error) {
              if ((error as Error)?.message !== 'MIC_TEST_CANCELLED') throw error;
              if (this.disposed || !this.context()) return;
            }
          }
          await this.delay(this.hidden() ? 250 : 50);
        }
      } catch (error) {
        if ((error as Error)?.message !== 'MIC_TEST_CANCELLED') this.report(new Error('audio-snapshot-failed'));
      } finally { this.polling = false; }
    })();
  }

  prepareMicTest(): Promise<void> {
    try { this.current(); } catch (error) { return Promise.reject(error); }
    if (this.prepareTask) return this.prepareTask;
    this.prepared = true;
    const epoch = this.epoch, revision = ++this.prepareRevision;
    const task = (async () => {
      if (this.preferenceTask || this.pendingPreferences.size) await this.flushPreferences();
      if (!this.active(epoch) || revision !== this.prepareRevision || !this.prepared) throw cancelled();
      const result = await this.command({ kind: 'prepare' });
      if (result.kind !== 'snapshot') throw invalid();
      for (let elapsed = 0; elapsed <= 35000; elapsed += 50) {
        if (!this.active(epoch) || revision !== this.prepareRevision || !this.prepared) throw cancelled();
        if (this.state.issue === 'failed') throw new Error('MIC_TEST_PREPARATION_FAILED');
        if (this.state.prepared) { this.startPolling(); return; }
        await this.delay(50);
        await this.fetchSnapshot();
      }
      throw new Error('MIC_TEST_PREPARATION_TIMEOUT');
    })().finally(() => { if (this.prepareTask === task) this.prepareTask = null; });
    this.prepareTask = task;
    return task;
  }

  releaseMicTestPreparation(): void {
    this.prepared = false;
    this.prepareRevision++;
    this.prepareTask = null;
    this.fire({ kind: 'release' });
  }

  recordMicTest(onArmed?: () => void, durationMs = 5000): Promise<{ durationSeconds: number; peakDb: number }> {
    if (durationMs !== 5000) return Promise.reject(new Error('audio-duration-not-supported'));
    try { this.current(); } catch (error) { return Promise.reject(error); }
    if (this.recordTask) return this.recordTask;
    const epoch = this.epoch, revision = ++this.recordRevision;
    const task = (async () => {
      await this.prepareMicTest();
      if (this.preferenceTask || this.pendingPreferences.size) await this.flushPreferences();
      if (!this.active(epoch) || revision !== this.recordRevision) throw cancelled();
      const result = await this.command({ kind: 'record' });
      if (result.kind !== 'snapshot') throw invalid();
      let armed = false;
      for (let elapsed = 0; elapsed <= 40000; elapsed += 50) {
        if (!this.active(epoch) || revision !== this.recordRevision) throw cancelled();
        if (this.state.stage === 'recording' && !armed) { armed = true; onArmed?.(); }
        if (this.state.issue === 'failed') throw new Error('MIC_TEST_RECORDING_FAILED');
        if (this.state.stage === 'ready') return { durationSeconds: this.state.durationSeconds, peakDb: this.state.peakDb! };
        if (this.state.stage === 'idle') throw cancelled();
        await this.delay(50);
        await this.fetchSnapshot();
      }
      throw new Error('MIC_TEST_RECORDING_TIMEOUT');
    })().finally(() => { if (this.recordTask === task) this.recordTask = null; });
    this.recordTask = task;
    this.startPolling();
    return task;
  }

  private presentation(): Snapshot { try { this.current(); } catch {} return this.state; }
  getMicTestDuration(): number { return this.presentation().durationSeconds; }
  getMicTestPosition(): number { return this.presentation().positionSeconds; }
  isMicTestRecording(): boolean { return ['arming', 'recording'].includes(this.presentation().stage) || this.recordTask !== null; }
  isMicTestPlaying(): boolean { return this.presentation().playing; }
  onMicTestEnded(listener: (() => void) | null): void { this.ended = listener; }
  subscribeMicTestState(listener: (snapshot: MicTestSnapshot) => void): () => void {
    if (this.snapshots.size >= 32) throw new Error('audio-subscriber-limit');
    const subscription = (snapshot: MicTestSnapshot) => listener(snapshot);
    this.snapshots.add(subscription);
    listener({ ...this.presentation() });
    return () => { this.snapshots.delete(subscription); };
  }
  playMicTest(offset?: number): boolean {
    const state = this.presentation();
    if (state.stage !== 'ready' || !this.prepared || this.hidden() || offset != null && (!Number.isFinite(offset) || offset < 0 || offset > 5)) return false;
    this.fire({ kind: 'play', offset: offset ?? null });
    this.startPolling();
    return true;
  }
  pauseMicTest(): void { this.fire({ kind: 'pause' }); }
  seekMicTest(seconds: number): void {
    if (!Number.isFinite(seconds) || this.presentation().stage !== 'ready') return;
    this.fire({ kind: 'seek', seconds: Math.max(0, Math.min(5, seconds)) });
  }
  disposeMicTest(): void {
    this.prepared = false;
    this.prepareRevision++;
    this.recordRevision++;
    this.snapshotTask = null;
    this.prepareTask = null;
    this.fire({ kind: 'dispose' });
  }
  subscribeMicLevel(listener: (db: number) => void): () => void {
    if (this.meters.size >= 32) throw new Error('audio-subscriber-limit');
    const subscription = (db: number) => listener(db);
    this.meters.add(subscription);
    listener(this.presentation().meterDb);
    if (this.meters.size === 1) this.fire({ kind: 'meter', enabled: true });
    this.startPolling();
    return () => {
      if (this.meters.delete(subscription) && !this.meters.size) this.fire({ kind: 'meter', enabled: false });
    };
  }
  getAudioDevices(): Promise<AudioDevices> {
    try { this.current(); } catch (error) { return Promise.reject(error); }
    if (this.devicesTask) return this.devicesTask;
    const epoch = this.epoch;
    const task = this.request({ kind: 'devices' }, epoch).then(result => {
      if (result.kind !== 'devices') throw invalid();
      return devices(result.devices);
    }).finally(() => { if (this.devicesTask === task) this.devicesTask = null; });
    this.devicesTask = task;
    return task;
  }
  editPreference(key: AudioPreferenceKey, value: unknown): void {
    try {
      this.current();
      if (!preferenceKeys.has(key) || typeof value === 'string' && value.length > 4096) throw invalid();
      this.pendingPreferences.set(key, value);
      this.flushPreferences();
    } catch (error) {
      if ((error as Error)?.message !== 'MIC_TEST_CANCELLED') this.report(new Error('audio-preference-edit-failed'));
    }
  }
  setPeerVolume(id: string, volume: number): void {
    try {
      this.current();
      if (!id || id.length > 4096 || !Number.isFinite(volume) || !this.pendingPeerVolumes.has(id) && this.pendingPeerVolumes.size >= 32) throw invalid();
      this.pendingPeerVolumes.set(id, Math.max(0, Math.min(200, volume)));
      this.flushPreferences();
    } catch (error) {
      if ((error as Error)?.message !== 'MIC_TEST_CANCELLED') this.report(new Error('audio-preference-edit-failed'));
    }
  }
  getUserState(): Promise<AudioUserState> {
    try { this.current(); } catch (error) { return Promise.reject(error); }
    if (this.userStateTask) return this.userStateTask;
    const epoch = this.epoch;
    const task = this.request({ kind: 'user-state' }, epoch).then(result => {
      if (result.kind !== 'user-state') throw invalid();
      return userState(result.state);
    }).finally(() => { if (this.userStateTask === task) this.userStateTask = null; });
    this.userStateTask = task;
    return task;
  }
  getDiagnostics(): Promise<AudioLatencyDiagnostics> {
    try { this.current(); } catch (error) { return Promise.reject(error); }
    if (this.diagnosticsTask) return this.diagnosticsTask;
    const epoch = this.epoch;
    const task = this.request({ kind: 'diagnostics' }, epoch).then(result => {
      if (result.kind !== 'diagnostics') throw invalid();
      return diagnostics(result.diagnostics);
    }).finally(() => { if (this.diagnosticsTask === task) this.diagnosticsTask = null; });
    this.diagnosticsTask = task;
    return task;
  }
  setUserState(muted: boolean, deafened: boolean): Promise<void> {
    try {
      this.current();
      this.pendingUserState = { muted: flag(muted), deafened: flag(deafened) };
      return this.flushPreferences();
    } catch (error) {
      if ((error as Error)?.message !== 'MIC_TEST_CANCELLED') this.report(new Error('audio-user-state-failed'));
      return Promise.reject(error);
    }
  }
  private flushPreferences(): Promise<void> {
    if (this.preferenceTask) return this.preferenceTask;
    const epoch = this.epoch;
    const task = Promise.resolve().then(async () => {
      while (this.active(epoch) && (this.pendingPreferences.size || this.pendingPeerVolumes.size || this.pendingUserState)) {
        const edits = [...this.pendingPreferences].map(([key, value]) => ({ key, value }));
        const peers = [...this.pendingPeerVolumes];
        const state = this.pendingUserState;
        this.pendingPreferences.clear();
        this.pendingPeerVolumes.clear();
        this.pendingUserState = null;
        if (state) {
          const result = await this.request({ kind: 'set-user-state', ...state }, epoch);
          if (result.kind !== 'user-state') throw invalid();
          const applied = userState(result.state);
          if (applied.muted !== state.muted || applied.deafened !== state.deafened) throw invalid();
        }
        if (edits.length && (await this.request({ kind: 'patch', edits }, epoch)).kind !== 'applied') throw invalid();
        for (const [id, volume] of peers) {
          if ((await this.request({ kind: 'peer-volume', id, volume }, epoch)).kind !== 'applied') throw invalid();
        }
      }
    }).catch(error => {
      if (!this.active(epoch)) throw cancelled();
      this.pendingPreferences.clear();
      this.pendingPeerVolumes.clear();
      this.pendingUserState = null;
      if ((error as Error)?.message !== 'MIC_TEST_CANCELLED') this.report(new Error('audio-preference-edit-failed'));
      throw error;
    }).finally(() => { if (this.preferenceTask === task) this.preferenceTask = null; });
    this.preferenceTask = task;
    void task.catch(() => undefined);
    return task;
  }
  visibilityChanged(): void {
    if (this.hidden()) for (const meter of this.meters) meter(-100);
    this.startPolling();
  }
  dispose(): void {
    const owner = this.context();
    if (!this.disposed && owner) {
      void this.invoke('audio_action', { generation: owner.generation, request: { kind: 'close' } }).catch(() => undefined);
    }
    this.disposed = true;
    this.reset();
    this.meters.clear();
    this.snapshots.clear();
    this.ended = null;
  }
}
