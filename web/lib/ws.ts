export type ServerMessage =
  | {
      type: 'hello'
      sample_rate: number
      channels: number
      chunk_frames: number
      buffer_ms: number
      ptime: 20 | 10 | 5
      mode: 'stable' | 'low_latency' | 'ultra'
    }
  | { type: 'answer'; sdp: string }
  | { type: 'ice'; candidate: RTCIceCandidateInit | null }
  | { type: 'state'; state: string }
  | {
      type: 'stats'
      frames: number
      rms: number
      peak: number
      dropouts: number
      dropped: number
    }
  | { type: 'error'; message: string }
  | { type: 'volume'; value: number }
  | { type: 'disconnect' }
  | { type: 'device_changed' }

export interface LatencyReportMessage {
  type: 'latency_report'
  network_ms: number | null
  jitter_buffer_ms: number | null
  packet_loss_percent: number | null
}

export type ClientMessage =
  | { type: 'offer'; sdp: string }
  | { type: 'ice'; candidate: RTCIceCandidateInit }
  | { type: 'identify'; device: string }
  | { type: 'latency'; ms: number }
  | LatencyReportMessage

export interface SignalingCloseInfo {
  code: number
  reason: string
  clean: boolean
}

export interface SignalingHandlers {
  onOpen?: () => void
  onMessage: (msg: ServerMessage) => void
  onClose?: (info: SignalingCloseInfo) => void
  onError?: () => void
}

export const CLOSE_CODES = {
  MISSING_TOKEN: 4001,
  WRONG_TOKEN: 4002,
  /** Server closed a genuinely dead session (ping timeout). */
  SESSION_TIMEOUT: 4003,
} as const

export class SignalingClient {
  private ws: WebSocket | null = null
  private closedByUser = false

  constructor(url: string, private handlers: SignalingHandlers) {
    const ws = new WebSocket(url)
    this.ws = ws

    ws.onopen = () => this.handlers.onOpen?.()
    ws.onmessage = (e) => {
      try {
        this.handlers.onMessage(JSON.parse(String(e.data)) as ServerMessage)
      } catch {
        /* ignore malformed frames */
      }
    }
    ws.onclose = (e) => {
      this.ws = null
      if (!this.closedByUser) {
        this.handlers.onClose?.({ code: e.code, reason: e.reason, clean: e.wasClean })
      }
    }
    ws.onerror = () => this.handlers.onError?.()
  }

  static urlFor(token: string): string {
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:'
    return `${proto}//${window.location.host}/ws?token=${encodeURIComponent(token)}`
  }

  get readyState(): number {
    return this.ws?.readyState ?? WebSocket.CLOSED
  }

  send(msg: ClientMessage): void {
    if (this.ws?.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify(msg))
    }
  }

  close(): void {
    this.closedByUser = true
    try {
      this.ws?.close()
    } catch {
      /* already closing */
    }
    this.ws = null
  }
}