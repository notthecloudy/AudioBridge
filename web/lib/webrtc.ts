import type { SignalingClient } from './ws'

export interface ReceiverPeerOptions {
  /** packet time in ms (20 stable / 10 low-latency / 5 ultra) */
  ptime: number
  onTrack: (stream: MediaStream) => void
  onError: (err: unknown) => void
}

/**
 * Creates the recvonly peer exactly as the proven receiver did:
 * no ICE servers, one audio transceiver, offer sent over the signaling socket.
 */
export function createReceiverPeer(client: SignalingClient, opts: ReceiverPeerOptions): RTCPeerConnection {
  const pc = new RTCPeerConnection({ iceServers: [] })
  pc.addTransceiver('audio', { direction: 'recvonly' })

  pc.onicecandidate = (e) => {
    if (e.candidate) {
      client.send({ type: 'ice', candidate: e.candidate.toJSON() })
    }
  }
  pc.ontrack = (e) => {
    const stream = e.streams[0]
    if (stream) opts.onTrack(stream)
  }

  void (async () => {
    try {
      const offer = await pc.createOffer()
      await pc.setLocalDescription(offer)
      client.send({ type: 'offer', sdp: offer.sdp ?? '' })
    } catch (err) {
      opts.onError(err)
    }
  })()

  return pc
}

export interface LatencySample {
  rtt: number | null
  jitter: number | null
  packetLossPercent: number | null
}

/**
 * Polls getStats once a second, computes rtt/2 + jitter + ptime,
 * keeps a rolling window of 10 and reports the p95. Returns a stop function.
 * No fabricated values — ptime is the known frame duration.
 */
export function startLatencyReport(
  pc: RTCPeerConnection,
  ptime: number,
  report: (ms: number) => void,
  onSample?: (s: LatencySample) => void,
): () => void {
  const samples: number[] = []

  const id = window.setInterval(() => {
    void (async () => {
      try {
        const stats = await pc.getStats()
        let rtt: number | null = null
        let jitter: number | null = null
        let packetLossPercent: number | null = null

        stats.forEach((s) => {
          if (s.type === 'candidate-pair') {
            const pair = s as unknown as { state?: string; currentRoundTripTime?: number }
            if (pair.state === 'succeeded' && pair.currentRoundTripTime) {
              rtt = pair.currentRoundTripTime
            }
          }
          if (s.type === 'inbound-rtp') {
            const rtp = s as unknown as {
              jitterBufferDelay?: number
              jitterBufferEmittedCount?: number
              packetsLost?: number
              packetsReceived?: number
            }
            if (rtp.jitterBufferDelay !== undefined && rtp.jitterBufferEmittedCount) {
              jitter = rtp.jitterBufferDelay / rtp.jitterBufferEmittedCount
            }
            if (rtp.packetsLost !== undefined && rtp.packetsReceived !== undefined) {
              const lost = rtp.packetsLost
              const received = rtp.packetsReceived
              packetLossPercent = lost + received > 0 ? (lost / (lost + received)) * 100 : 0
            }
          }
        })

        onSample?.({ rtt, jitter, packetLossPercent })

        if (rtt != null || jitter != null) {
          const latency = (rtt ?? 0) / 2 + (jitter ?? 0) + ptime / 1000
          samples.push(latency)
          if (samples.length > 10) samples.shift()
          const sorted = [...samples].sort((a, b) => a - b)
          const p95 = sorted[Math.min(sorted.length - 1, Math.max(0, Math.ceil(sorted.length * 0.95) - 1))]
          report(Math.round(p95 * 1000))
        }
      } catch {
        /* stats unavailable — skip this tick */
      }
    })()
  }, 1000)

  return () => window.clearInterval(id)
}