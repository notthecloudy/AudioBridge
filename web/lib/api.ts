export interface AudioInfo {
  sample_rate: number
  channels: number
  chunk_frames: number
  codec: 'Opus'
  bitrate: number
  mode: 'stable' | 'low_latency'
}

export interface Stats {
  frames: number
  rms: number
  peak: number
  dropouts: number
  dropped: number
}

export interface ConnectedDevice {
  device: string
  latency_ms?: number | null
}

export interface Settings {
  low_latency: boolean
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