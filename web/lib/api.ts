export type AudioMode = 'stable' | 'low_latency' | 'ultra'

export interface AudioInfo {
  sample_rate: number
  channels: number
  chunk_frames: number
  codec: 'Opus'
  bitrate: number
  mode: AudioMode
}

export interface Stats {
  frames: number
  rms: number
  peak: number
  dropouts: number
  /** Stream-error (audio dropout) counter — same value as `dropouts`. */
  audio_dropouts: number
  /** Chunks dropped because the encode queue was full. */
  capture_queue_drops: number
  /** Legacy alias of `capture_queue_drops`. */
  dropped: number
}

export interface LatencyBreakdown {
  capture_ms: number | null
  processing_ms: number | null
  encoding_ms: number | null
  network_ms: number | null
  webrtc_receive_ms: number | null
  jitter_buffer_ms: number | null
  audio_output_ms: number | null
  receiver_ms: number | null
  total_ms: number | null
}

export interface ConnectedDevice {
  device: string
  latency_ms?: number | null
  jitter_buffer_ms?: number | null
  packet_loss_percent?: number | null
  latency_breakdown?: LatencyBreakdown | null
}

export interface Settings {
  mode: AudioMode
  /** Legacy field — kept for older servers; prefer `mode`. */
  low_latency?: boolean
  launch_at_startup: boolean
}

export interface Status {
  running: boolean
  ready: boolean
  lan_ip: string
  port: number
  token: string
  pairing_url: string
  audio: AudioInfo
  stats: Stats
  connected: ConnectedDevice | null
  settings: Settings
}

export interface PublicState {
  running: boolean
  connected: ConnectedDevice | null
  audio: AudioInfo
  stats: Stats
}

export interface SettingsUpdate {
  mode?: AudioMode
  /** Legacy field — the server still accepts it. */
  low_latency?: boolean
  launch_at_startup?: boolean
}

export interface SettingsResponse {
  ok: boolean
  settings?: Settings
}

async function json<T>(res: Response): Promise<T> {
  if (!res.ok) throw new Error(`HTTP ${res.status}`)
  return (await res.json()) as T
}

/** Loopback-only: the desktop dashboard. */
export function getStatus(): Promise<Status> {
  return fetch('/api/status', { headers: { accept: 'application/json' } }).then((r) => json<Status>(r))
}

/** Public: the receiver polls this once a second. */
export function getState(): Promise<PublicState> {
  return fetch('/api/state', { headers: { accept: 'application/json' } }).then((r) => json<PublicState>(r))
}

/** Loopback-only. */
export function postSettings(update: SettingsUpdate): Promise<SettingsResponse> {
  return fetch('/api/settings', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(update),
  }).then((r) => json<SettingsResponse>(r))
}

/** Loopback-only. Closes the receiver session. */
export function postDisconnect(): Promise<{ ok: boolean }> {
  return fetch('/api/disconnect', { method: 'POST' }).then((r) => json<{ ok: boolean }>(r))
}

/** Loopback-only. Forwards volume to the receiver. */
export function postVolume(volume: number): Promise<{ ok: boolean }> {
  return fetch('/api/volume', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ volume }),
  }).then((r) => json<{ ok: boolean }>(r))
}