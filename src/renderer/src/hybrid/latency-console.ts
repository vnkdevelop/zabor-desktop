import { audioClient, isAudioFixture } from './audio';
import type { AudioLatencyDiagnostics } from './audio-client';
import { getNativeRelayOnly, signalRService } from './signalr';
import { useAppStore } from '../store/useAppStore';

export interface LatencyReport {
  timestamp: string;
  profile: 'ull' | 'hq';
  denoiser: string;
  transport: string;
  relayOnly: boolean;
  aec: boolean;
  muted: boolean;
  deafened: boolean;
  inVoice: boolean;
  ipcRttMs: number;
  capture: {
    category: string;
    periodMs: number;
    minPeriodMs: number;
    quantumMs: number;
    sampleRate: number;
    resampling: boolean;
    resamplingEstMs: number;
    raw: boolean;
    mmcss: boolean;
    discontinuities: number;
    overruns: number;
  };
  dsp: {
    queueWaitUs: number;
    queueWaitMs: number;
    algoDelayMs: number;
    lastUs: number;
    p50Us: number;
    p99Us: number;
    maxUs: number;
    lastMs: number;
    p50Ms: number;
    p99Ms: number;
    maxMs: number;
    cpuFallbacks: number;
  };
  tx: {
    ullActive: boolean;
    frameMs: number;
    codecLookaheadMs: number;
    encodeUs: number;
    encodeMs: number;
    queueMs: number;
    bufferedBytes: number;
    packetsSent: number;
    packetsDropped: number;
  };
  network: {
    rttMs: number;
    oneWayEstMs: number;
    jitterMs: number;
    p2pRttMs: number;
    p2pOneWayMs: number;
    p2pJitterMs: number;
    routeKind: string;
    signalrLossPct: number;
    missedPings: number;
    peerLossPct: number;
    localRxLossPct: number;
  };
  rx: {
    mode: 'ull' | 'rtp';
    packets: number;
    plcFrames: number;
    fecRecovered: number;
    decodeUs: number;
    decodeMs: number;
    jitterTargetMs: number;
    jitterBufferedMs: number;
    mixerQueueMs: number;
    activeVoiceLanes: number;
  };
  render: {
    category: string;
    periodMs: number;
    minPeriodMs: number;
    paddingMs: number;
    lateWriteMs: number;
    effectivePaddingMs: number;
    delayMs: number;
    sampleRate: number;
    resampling: boolean;
    resamplingEstMs: number;
    raw: boolean;
    mmcss: boolean;
    underruns: number;
  };
  totals: {
    txLocalMs: number;
    rxLocalMs: number;
    localLoopbackMs: number;
    estimatedOneWayMs: number | null;
  };
}

export interface ZaborLatencyApi {
  now: () => Promise<LatencyReport | null>;
  start: (intervalMs?: number) => void;
  stop: () => void;
  auto: (enabled?: boolean) => void;
  raw: () => Promise<{ diagnostics: AudioLatencyDiagnostics; ping: ReturnType<typeof signalRService.getPingStats>; ipcRttMs: number } | null>;
  help: () => void;
}

declare global {
  interface Window {
    zaborLatency?: ZaborLatencyApi;
  }
}

const RESAMPLER_EST_MS = 2.67;

function round2(value: number): number {
  return Math.round(value * 100) / 100;
}

function isVoiceOrTestActive(): boolean {
  const state = useAppStore.getState();
  if (state.currentChannelId || state.currentCallUser || state.callStatus !== 'idle') return true;
  if (!isAudioFixture()) return false;
  try {
    const client = audioClient();
    return client.isMicTestRecording() || client.isMicTestPlaying();
  } catch {
    return false;
  }
}

function buildReport(d: AudioLatencyDiagnostics, ipcRttMs: number, relayOnly: boolean): LatencyReport {
  const ping = signalRService.getPingStats();
  const state = useAppStore.getState();
  const inVoice = Boolean(state.currentChannelId || state.currentCallUser || state.callStatus !== 'idle');
  const captureResamplingEstMs = d.captureResampling ? RESAMPLER_EST_MS : 0;
  const renderResamplingEstMs = d.renderResampling ? RESAMPLER_EST_MS : 0;
  const dspQueueWaitMs = d.dspQueueWaitUs / 1000;
  const denoiserLastMs = d.denoiserLastUs / 1000;
  const denoiserP50Ms = d.denoiserP50Us / 1000;
  const denoiserP99Ms = d.denoiserP99Us / 1000;
  const denoiserMaxMs = d.denoiserMaxUs / 1000;
  const ullTxEncodeMs = d.ullTxEncodeUs / 1000;
  const ullRxDecodeMs = d.ullRxDecodeUs / 1000;
  const codecLookaheadMs = (d.transportMode === 'dc-adpcm-2ms' || d.transportMode === 'udp-adpcm-2ms') ? 0 : 2.5;
  const activeFrameMs = d.activeProfileUll ? (d.ullTxFrameMs > 0 ? d.ullTxFrameMs : 2.0) : 10.0;
  const extraFrameWaitMs = Math.max(0, activeFrameMs - d.captureQuantumMs);
  const txPacketizationMs = d.activeProfileUll
    ? extraFrameWaitMs + codecLookaheadMs + d.ullTxQueueMs + ullTxEncodeMs
    : extraFrameWaitMs + codecLookaheadMs;
  const txLocalMs =
    d.capturePeriodMs +
    d.captureQuantumMs +
    captureResamplingEstMs +
    dspQueueWaitMs +
    d.dspAlgoDelayMs +
    denoiserLastMs +
    txPacketizationMs;
  const rxJitterMs = d.ullRxActive
    ? Math.max(d.jitterTargetMs, d.jitterBufferedMs) + ullRxDecodeMs
    : 20.0;
  const effectivePaddingMs = d.renderPaddingMs > 0
    ? Math.max(0.5, d.renderPaddingMs - d.renderLateWriteMs)
    : 0;
  const rxLocalMs = rxJitterMs + d.mixerQueueMs + renderResamplingEstMs + effectivePaddingMs;
  const localLoopbackMs = txLocalMs + rxLocalMs;
  const p2pOneWayMs = d.ullP2pRttMs > 0 ? d.ullP2pRttMs / 2 : -1;
  const oneWayEstMs = p2pOneWayMs >= 0 ? p2pOneWayMs : (ping.ping >= 0 ? ping.ping / 2 : -1);
  const estimatedOneWayMs = oneWayEstMs >= 0 ? round2(localLoopbackMs + oneWayEstMs) : null;

  return {
    timestamp: new Date().toISOString(),
    profile: d.activeProfileUll ? 'ull' : 'hq',
    denoiser: d.denoiserName,
    transport: d.transportMode,
    relayOnly,
    aec: d.aecEnabled,
    muted: d.muted,
    deafened: d.deafened,
    inVoice,
    ipcRttMs: round2(ipcRttMs),
    capture: {
      category: d.captureCategory,
      periodMs: round2(d.capturePeriodMs),
      minPeriodMs: round2(d.captureMinPeriodMs),
      quantumMs: round2(d.captureQuantumMs),
      sampleRate: d.captureSampleRate,
      resampling: d.captureResampling,
      resamplingEstMs: round2(captureResamplingEstMs),
      raw: d.captureRaw,
      mmcss: d.captureMmcss,
      discontinuities: d.captureDiscontinuities,
      overruns: d.captureOverruns,
    },
    dsp: {
      queueWaitUs: d.dspQueueWaitUs,
      queueWaitMs: round2(dspQueueWaitMs),
      algoDelayMs: round2(d.dspAlgoDelayMs),
      lastUs: d.denoiserLastUs,
      p50Us: d.denoiserP50Us,
      p99Us: d.denoiserP99Us,
      maxUs: d.denoiserMaxUs,
      lastMs: round2(denoiserLastMs),
      p50Ms: round2(denoiserP50Ms),
      p99Ms: round2(denoiserP99Ms),
      maxMs: round2(denoiserMaxMs),
      cpuFallbacks: d.cpuFallbackCount,
    },
    tx: {
      ullActive: d.ullTxActive,
      frameMs: round2(d.ullTxFrameMs),
      codecLookaheadMs,
      encodeUs: d.ullTxEncodeUs,
      encodeMs: round2(ullTxEncodeMs),
      queueMs: round2(d.ullTxQueueMs),
      bufferedBytes: d.ullTxBufferedBytes,
      packetsSent: d.ullTxPacketsSent,
      packetsDropped: d.ullTxPacketsDropped,
    },
    network: {
      rttMs: ping.ping >= 0 ? round2(ping.ping) : -1,
      oneWayEstMs: oneWayEstMs >= 0 ? round2(oneWayEstMs) : -1,
      jitterMs: round2(ping.jitter),
      p2pRttMs: d.ullP2pRttMs > 0 ? round2(d.ullP2pRttMs) : -1,
      p2pOneWayMs: p2pOneWayMs >= 0 ? round2(p2pOneWayMs) : -1,
      p2pJitterMs: round2(d.ullP2pJitterMs),
      routeKind: d.ullRouteKind,
      signalrLossPct: round2(ping.loss),
      missedPings: ping.missed,
      peerLossPct: d.peerLossPct,
      localRxLossPct: d.localRxLossPct,
    },
    rx: {
      mode: d.ullRxActive ? 'ull' : 'rtp',
      packets: d.ullRxPackets,
      plcFrames: d.ullRxPlcFrames,
      fecRecovered: d.ullRxFecRecovered,
      decodeUs: d.ullRxDecodeUs,
      decodeMs: round2(ullRxDecodeMs),
      jitterTargetMs: round2(d.jitterTargetMs),
      jitterBufferedMs: round2(d.jitterBufferedMs),
      mixerQueueMs: round2(d.mixerQueueMs),
      activeVoiceLanes: d.activeVoiceLanes,
    },
    render: {
      category: d.renderCategory,
      periodMs: round2(d.wasapiPeriodMs),
      minPeriodMs: round2(d.renderMinPeriodMs),
      paddingMs: round2(d.renderPaddingMs),
      lateWriteMs: round2(d.renderLateWriteMs),
      effectivePaddingMs: round2(effectivePaddingMs),
      delayMs: d.renderDelayMs,
      sampleRate: d.renderSampleRate,
      resampling: d.renderResampling,
      resamplingEstMs: round2(renderResamplingEstMs),
      raw: d.rawEnabled,
      mmcss: d.mmcssActive,
      underruns: d.underrunCount,
    },
    totals: {
      txLocalMs: round2(txLocalMs),
      rxLocalMs: round2(rxLocalMs),
      localLoopbackMs: round2(localLoopbackMs),
      estimatedOneWayMs,
    },
  };
}

function formatLine(r: LatencyReport): string {
  const est = r.totals.estimatedOneWayMs !== null ? `${r.totals.estimatedOneWayMs}ms` : 'n/a';
  const net = r.network.p2pRttMs >= 0
    ? `p2p:${r.network.p2pRttMs}ms(1w=${r.network.p2pOneWayMs}ms,jit=${r.network.p2pJitterMs}ms,${r.network.routeKind})/sig:${r.network.rttMs >= 0 ? `${r.network.rttMs}ms` : 'n/a'}`
    : (r.network.rttMs >= 0 ? `${r.network.rttMs}ms(1w=${r.network.oneWayEstMs}ms,jit=${r.network.jitterMs}ms)` : 'n/a');
  return [
    `[zabor:latency]`,
    `mode=${r.profile}/${r.denoiser}/${r.transport}${r.relayOnly ? '/relay' : ''}`,
    `est1w=${est}`,
    `local=${r.totals.localLoopbackMs}ms(tx=${r.totals.txLocalMs},rx=${r.totals.rxLocalMs})`,
    `cap=${r.capture.periodMs}ms(min=${r.capture.minPeriodMs}ms)/q=${r.capture.quantumMs}ms@${r.capture.sampleRate}Hz(${r.capture.category},raw=${r.capture.raw ? 1 : 0},mmcss=${r.capture.mmcss ? 1 : 0},resamp=${r.capture.resampling ? 1 : 0},disc=${r.capture.discontinuities},ovr=${r.capture.overruns})`,
    `dsp=wait:${r.dsp.queueWaitUs}us/algo:${r.dsp.algoDelayMs}ms/cpu:last=${r.dsp.lastUs}us,p50=${r.dsp.p50Us}us,p99=${r.dsp.p99Us}us,max=${r.dsp.maxUs}us,fb=${r.dsp.cpuFallbacks}`,
    `tx=fr:${r.tx.frameMs}ms/la:${r.tx.codecLookaheadMs}ms/enc:${r.tx.encodeUs}us/q:${r.tx.queueMs}ms/buf:${r.tx.bufferedBytes}B/ok:${r.tx.packetsSent}/drop:${r.tx.packetsDropped}`,
    `net=${net}/peerLoss=${r.network.peerLossPct}%/rxLoss=${r.network.localRxLossPct}%`,
    `rx=${r.rx.mode}/pkt:${r.rx.packets}/plc:${r.rx.plcFrames}/fec:${r.rx.fecRecovered}/dec:${r.rx.decodeUs}us/jitTgt:${r.rx.jitterTargetMs}ms/jitBuf:${r.rx.jitterBufferedMs}ms/mixQ:${r.rx.mixerQueueMs}ms/lanes:${r.rx.activeVoiceLanes}`,
    `ren=${r.render.periodMs}ms(min=${r.render.minPeriodMs}ms)/pad:${r.render.paddingMs}ms(lateW:${r.render.lateWriteMs}ms,eff:${r.render.effectivePaddingMs}ms)/aecDly:${r.render.delayMs}ms@${r.render.sampleRate}Hz(${r.render.category},raw=${r.render.raw ? 1 : 0},mmcss=${r.render.mmcss ? 1 : 0},resamp=${r.render.resampling ? 1 : 0},undr=${r.render.underruns})`,
    `ipc=${r.ipcRttMs}ms`,
  ].join(' | ');
}

function logTable(r: LatencyReport): void {
  console.groupCollapsed(formatLine(r));
  console.table({
    '1. capture wasapi': {
      category: r.capture.category,
      periodMs: r.capture.periodMs,
      minPeriodMs: r.capture.minPeriodMs,
      quantumMs: r.capture.quantumMs,
      sampleRate: r.capture.sampleRate,
      resampling: r.capture.resampling,
      raw: r.capture.raw,
      mmcss: r.capture.mmcss,
      discontinuities: r.capture.discontinuities,
      overruns: r.capture.overruns,
    },
    '2. dsp mic': {
      denoiser: r.denoiser,
      queueWaitUs: r.dsp.queueWaitUs,
      algoDelayMs: r.dsp.algoDelayMs,
      lastUs: r.dsp.lastUs,
      p50Us: r.dsp.p50Us,
      p99Us: r.dsp.p99Us,
      maxUs: r.dsp.maxUs,
      cpuFallbacks: r.dsp.cpuFallbacks,
    },
    '3. tx transport': {
      transport: r.transport,
      ullActive: r.tx.ullActive,
      frameMs: r.tx.frameMs,
      codecLookaheadMs: r.tx.codecLookaheadMs,
      encodeUs: r.tx.encodeUs,
      queueMs: r.tx.queueMs,
      bufferedBytes: r.tx.bufferedBytes,
      packetsSent: r.tx.packetsSent,
      packetsDropped: r.tx.packetsDropped,
    },
    '4. network': {
      rttMs: r.network.rttMs,
      oneWayEstMs: r.network.oneWayEstMs,
      jitterMs: r.network.jitterMs,
      p2pRttMs: r.network.p2pRttMs,
      p2pOneWayMs: r.network.p2pOneWayMs,
      p2pJitterMs: r.network.p2pJitterMs,
      routeKind: r.network.routeKind,
      signalrLossPct: r.network.signalrLossPct,
      peerLossPct: r.network.peerLossPct,
      localRxLossPct: r.network.localRxLossPct,
      relayOnly: r.relayOnly,
    },
    '5. rx jitter & mixer': {
      mode: r.rx.mode,
      packets: r.rx.packets,
      plcFrames: r.rx.plcFrames,
      fecRecovered: r.rx.fecRecovered,
      decodeUs: r.rx.decodeUs,
      jitterTargetMs: r.rx.jitterTargetMs,
      jitterBufferedMs: r.rx.jitterBufferedMs,
      mixerQueueMs: r.rx.mixerQueueMs,
      activeVoiceLanes: r.rx.activeVoiceLanes,
    },
    '6. render wasapi': {
      category: r.render.category,
      periodMs: r.render.periodMs,
      minPeriodMs: r.render.minPeriodMs,
      paddingMs: r.render.paddingMs,
      lateWriteMs: r.render.lateWriteMs,
      effectivePaddingMs: r.render.effectivePaddingMs,
      delayMs: r.render.delayMs,
      sampleRate: r.render.sampleRate,
      resampling: r.render.resampling,
      raw: r.render.raw,
      mmcss: r.render.mmcss,
      underruns: r.render.underruns,
    },
    '7. totals': {
      txLocalMs: r.totals.txLocalMs,
      rxLocalMs: r.totals.rxLocalMs,
      localLoopbackMs: r.totals.localLoopbackMs,
      estimatedOneWayMs: r.totals.estimatedOneWayMs,
      ipcRttMs: r.ipcRttMs,
    },
  });
  console.groupEnd();
}

export function installLatencyConsole(): () => void {
  let manualTimer: number | null = null;
  let autoEnabled = true;
  let disposed = false;

  const fetchRaw = async () => {
    if (disposed || !isAudioFixture()) return null;
    const t0 = performance.now();
    try {
      const diagnostics = await audioClient().getDiagnostics();
      const ipcRttMs = performance.now() - t0;
      return { diagnostics, ping: signalRService.getPingStats(), ipcRttMs };
    } catch {
      return null;
    }
  };

  const sampleOnce = async (verbose: boolean): Promise<LatencyReport | null> => {
    const raw = await fetchRaw();
    if (!raw) {
      if (verbose) console.warn('[zabor:latency] audio session is not active yet (log in first)');
      return null;
    }
    const relayOnly = await getNativeRelayOnly().catch(() => false);
    const report = buildReport(raw.diagnostics, raw.ipcRttMs, relayOnly);
    if (verbose) logTable(report);
    else console.info(formatLine(report));
    return report;
  };

  const stopManual = () => {
    if (manualTimer !== null) {
      window.clearInterval(manualTimer);
      manualTimer = null;
    }
  };

  const autoTimer = window.setInterval(() => {
    if (disposed || !autoEnabled || manualTimer !== null) return;
    if (!isVoiceOrTestActive()) return;
    void sampleOnce(false);
  }, 2000);

  const api: ZaborLatencyApi = {
    now: () => sampleOnce(true),
    start: (intervalMs = 1000) => {
      stopManual();
      const period = Math.max(250, Math.floor(Number.isFinite(intervalMs) ? intervalMs : 1000));
      console.info(`[zabor:latency] continuous logging started (${period}ms)`);
      void sampleOnce(false);
      manualTimer = window.setInterval(() => {
        if (disposed) {
          stopManual();
          return;
        }
        void sampleOnce(false);
      }, period);
    },
    stop: () => {
      stopManual();
      autoEnabled = false;
      console.info('[zabor:latency] logging stopped (call zaborLatency.start() or zaborLatency.auto(true) to resume)');
    },
    auto: (enabled = true) => {
      autoEnabled = Boolean(enabled);
      console.info(`[zabor:latency] auto-logging in voice/mic-test = ${autoEnabled}`);
    },
    raw: fetchRaw,
    help: () => {
      console.info(
        '[zabor:latency] commands:\n' +
        '  await zaborLatency.now()       -> full latency breakdown table (capture, dsp, tx, net, rx, render, totals)\n' +
        '  zaborLatency.start(1000)       -> continuous single-line logging every N ms (min 250ms)\n' +
        '  zaborLatency.stop()            -> stop continuous and auto logging\n' +
        '  zaborLatency.auto(true/false)  -> toggle automatic 2s logging during voice calls / mic test\n' +
        '  await zaborLatency.raw()       -> raw JSON counters from Rust + SignalR ping + IPC RTT'
      );
    },
  };

  window.zaborLatency = api;
  console.info('[zabor:latency] ready — zaborLatency.now() | zaborLatency.start(1000) | zaborLatency.stop() | zaborLatency.raw() | zaborLatency.help()');

  return () => {
    disposed = true;
    stopManual();
    window.clearInterval(autoTimer);
    if (window.zaborLatency === api) delete window.zaborLatency;
  };
}
