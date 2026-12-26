export interface DevLoadConnection {
  id: string
  kind: 'p2p' | 'sfu-pub' | 'sfu-sub'
  pc: RTCPeerConnection
}

export interface DevLoadStream {
  streamerId: string
  mode: 'p2p' | 'sfu'
  epoch: number
}

export interface DevLoadContext {
  channelId: string | null
  callUserId: string | null
  voiceUsers: number
  relayOnly: boolean
  ultra: boolean
  muted: boolean
  deafened: boolean
  sfuPubActive: boolean
  sfuPubEpoch: number
  sfuSubs: number
  streams: DevLoadStream[]
}

export interface DevLoadTarget {
  connections: DevLoadConnection[]
  context: DevLoadContext
}

export interface DevLoadRow {
  id: string
  kind: 'p2p' | 'sfu-pub' | 'sfu-sub'
  state: RTCPeerConnectionState
  route: 'p2p' | 'turn' | 'sfu' | 'unknown'
  transport: string
  rttMs: number
  inKbps: number
  outKbps: number
  lossPct: number
  jitterMs: number
  concealed: number
  videoInKbps: number
  videoOutKbps: number
  fps: number
  resolution: string
  totalInMb: number
  totalOutMb: number
}

export interface DevLoadSummary {
  time: string
  channelId: string | null
  callUserId: string | null
  voiceUsers: number
  connections: number
  p2p: number
  turn: number
  sfu: number
  inKbps: number
  outKbps: number
  rttMaxMs: number
  lossPct: number
  relayOnly: boolean
  ultra: boolean
  muted: boolean
  deafened: boolean
  sfuPubActive: boolean
  sfuPubEpoch: number
  sfuSubs: number
  streams: DevLoadStream[]
  rows: DevLoadRow[]
}

type CounterSample = {
  ts: number
  inBytes: number
  outBytes: number
  inPackets: number
  lostPackets: number
  concealed: number
  videoInBytes: number
  videoOutBytes: number
}

const round = (value: number, digits: number): number => {
  const factor = 10 ** digits
  return Math.round(value * factor) / factor
}

const rate = (delta: number, elapsedMs: number): number => {
  if (delta <= 0 || elapsedMs <= 0) return 0
  return (delta * 8) / elapsedMs
}

export class DevLoadMonitor {
  private timer: ReturnType<typeof setInterval> | null = null
  private inFlight = false
  private previous = new Map<string, CounterSample>()
  private readonly provider: () => DevLoadTarget
  private readonly intervalMs: number

  constructor(provider: () => DevLoadTarget, intervalMs = 5000) {
    this.provider = provider
    this.intervalMs = intervalMs
  }

  start(): void {
    if (this.timer) return
    this.timer = setInterval(() => {
      void this.tick()
    }, this.intervalMs)
  }

  stop(): void {
    if (this.timer) {
      clearInterval(this.timer)
      this.timer = null
    }
    this.previous.clear()
  }

  private async tick(): Promise<void> {
    if (this.inFlight) return
    this.inFlight = true
    try {
      const target = this.provider()
      const rows: DevLoadRow[] = []
      let totalInKbps = 0
      let totalOutKbps = 0
      let rttMaxMs = 0
      let totalDeltaPackets = 0
      let totalDeltaLost = 0

      for (const connection of target.connections) {
        if (connection.pc.connectionState === 'closed') continue
        try {
          const stats = await connection.pc.getStats()
          const now = performance.now()
          let route: DevLoadRow['route'] = connection.kind === 'p2p' ? 'unknown' : 'sfu'
          let transport = 'unknown'
          let rttMs = 0
          let inBytes = 0
          let outBytes = 0
          let videoInBytes = 0
          let videoOutBytes = 0
          let inPackets = 0
          let lostPackets = 0
          let concealed = 0
          let jitterMs = 0
          let fps = 0
          let resolution = ''

          stats.forEach((report) => {
            if (report.type === 'candidate-pair' && (report.nominated || report.selected)) {
              if (typeof report.currentRoundTripTime === 'number') rttMs = report.currentRoundTripTime * 1000
              const local = stats.get(report.localCandidateId)
              const remote = stats.get(report.remoteCandidateId)
              if (connection.kind === 'p2p') {
                const relay = local?.candidateType === 'relay' || remote?.candidateType === 'relay'
                route = relay ? 'turn' : 'p2p'
              }
              const protocol = local?.protocol || remote?.protocol
              if (protocol === 'udp' || protocol === 'tcp') transport = protocol
            }
            if (report.type === 'inbound-rtp') {
              const bytes = report.bytesReceived ?? 0
              inBytes += bytes
              inPackets += report.packetsReceived ?? 0
              lostPackets += report.packetsLost ?? 0
              concealed += report.concealedSamples ?? 0
              if (typeof report.jitter === 'number') jitterMs = Math.max(jitterMs, report.jitter * 1000)
              if (report.kind === 'video') {
                videoInBytes += bytes
                if (typeof report.framesPerSecond === 'number') fps = report.framesPerSecond
                if (report.frameWidth && report.frameHeight) resolution = `${report.frameWidth}x${report.frameHeight}`
              }
            }
            if (report.type === 'outbound-rtp') {
              const bytes = report.bytesSent ?? 0
              outBytes += bytes
              if (report.kind === 'video') videoOutBytes += bytes
            }
          })

          const key = `${connection.kind}:${connection.id}`
          const prev = this.previous.get(key)
          let inKbps = 0
          let outKbps = 0
          let videoInKbps = 0
          let videoOutKbps = 0
          let lossPct = 0
          let concealedDelta = 0
          let deltaInPackets = 0
          let deltaLostPackets = 0
          if (prev) {
            const elapsed = now - prev.ts
            const deltaInBytes = Math.max(0, inBytes - prev.inBytes)
            const deltaOutBytes = Math.max(0, outBytes - prev.outBytes)
            const deltaVideoInBytes = Math.max(0, videoInBytes - prev.videoInBytes)
            const deltaVideoOutBytes = Math.max(0, videoOutBytes - prev.videoOutBytes)
            deltaInPackets = Math.max(0, inPackets - prev.inPackets)
            deltaLostPackets = Math.max(0, lostPackets - prev.lostPackets)
            const observed = deltaInPackets + deltaLostPackets
            inKbps = rate(deltaInBytes, elapsed)
            outKbps = rate(deltaOutBytes, elapsed)
            videoInKbps = rate(deltaVideoInBytes, elapsed)
            videoOutKbps = rate(deltaVideoOutBytes, elapsed)
            concealedDelta = Math.max(0, concealed - prev.concealed)
            if (observed > 0) lossPct = (deltaLostPackets / observed) * 100
            totalDeltaPackets += deltaInPackets
            totalDeltaLost += deltaLostPackets
          }
          this.previous.set(key, {
            ts: now,
            inBytes,
            outBytes,
            inPackets,
            lostPackets,
            concealed,
            videoInBytes,
            videoOutBytes
          })

          totalInKbps += inKbps
          totalOutKbps += outKbps
          rttMaxMs = Math.max(rttMaxMs, rttMs)

          rows.push({
            id: connection.id,
            kind: connection.kind,
            state: connection.pc.connectionState,
            route,
            transport,
            rttMs: round(rttMs, 1),
            inKbps: round(inKbps, 1),
            outKbps: round(outKbps, 1),
            lossPct: round(lossPct, 2),
            jitterMs: round(jitterMs, 1),
            concealed: concealedDelta,
            videoInKbps: round(videoInKbps, 1),
            videoOutKbps: round(videoOutKbps, 1),
            fps: round(fps, 1),
            resolution,
            totalInMb: round(inBytes / 1048576, 2),
            totalOutMb: round(outBytes / 1048576, 2)
          })
        } catch {
        }
      }

      for (const key of this.previous.keys()) {
        if (!target.connections.some((connection) => `${connection.kind}:${connection.id}` === key)) {
          this.previous.delete(key)
        }
      }

      if (rows.length === 0 && target.context.sfuSubs === 0 && !target.context.sfuPubActive) return

      const observedPackets = totalDeltaPackets + totalDeltaLost
      const lossPct = observedPackets > 0 ? (totalDeltaLost / observedPackets) * 100 : 0
      const summary: DevLoadSummary = {
        time: new Date().toISOString(),
        channelId: target.context.channelId,
        callUserId: target.context.callUserId,
        voiceUsers: target.context.voiceUsers,
        connections: rows.length,
        p2p: rows.filter((row) => row.route === 'p2p').length,
        turn: rows.filter((row) => row.route === 'turn').length,
        sfu: rows.filter((row) => row.kind !== 'p2p').length,
        inKbps: round(totalInKbps, 1),
        outKbps: round(totalOutKbps, 1),
        rttMaxMs: round(rttMaxMs, 1),
        lossPct: round(lossPct, 2),
        relayOnly: target.context.relayOnly,
        ultra: target.context.ultra,
        muted: target.context.muted,
        deafened: target.context.deafened,
        sfuPubActive: target.context.sfuPubActive,
        sfuPubEpoch: target.context.sfuPubEpoch,
        sfuSubs: target.context.sfuSubs,
        streams: target.context.streams,
        rows
      }

      try {
        const devWindow = window as unknown as { __zaborDevLoad?: DevLoadSummary }
        devWindow.__zaborDevLoad = summary
      } catch {
      }

      const streamModes = summary.streams.map((stream) => `${stream.mode}:${stream.epoch}`).join(',') || '-'
      console.log(
        `[DevLoad] ${summary.time.slice(11, 19)} users=${summary.voiceUsers} conns=${summary.connections} ` +
        `p2p=${summary.p2p} turn=${summary.turn} sfu=${summary.sfu} in=${summary.inKbps}kbps out=${summary.outKbps}kbps ` +
        `rttMax=${summary.rttMaxMs}ms loss=${summary.lossPct}% sfuPub=${summary.sfuPubActive ? 1 : 0} sfuSubs=${summary.sfuSubs} streams=${streamModes}`
      )
      if (rows.length > 0) console.table(rows)
    } finally {
      this.inFlight = false
    }
  }
}
