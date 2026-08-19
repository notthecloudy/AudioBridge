export function fmtSampleRate(hz: number): string {
  if (hz >= 1000) return `${Math.round(hz / 1000)} kHz`
  return `${hz} Hz`
}

export function fmtBitrate(bps: number): string {
  if (bps >= 1_000_000) {
    const mbps = bps / 1_000_000
    return `${Number.isInteger(mbps) ? mbps : mbps.toFixed(1)} Mbps`
  }
  if (bps >= 1000) return `${Math.round(bps / 1000)} kbps`
  return `${bps} bps`
}

export function fmtChannels(n: number): string {
  if (n === 1) return '1 (Mono)'
  return `${n} (Stereo)`
}

/**
 * Linear amplitude (0..1) → decibels relative to full scale.
 * Silence (0) renders as −∞ dBFS.
 */
export function fmtDb(v: number): string {
  if (!Number.isFinite(v) || v <= 0) return '-∞ dBFS'
  return `${(20 * Math.log10(v)).toFixed(1)} dBFS`
}

export function fmtMs(v: number): string {
  return `${Math.round(v)} ms`
}

const MODE_LABELS = {
  stable: 'Stable',
  low_latency: 'Low Latency',
  ultra: 'Ultra',
} as const

export function fmtMode(mode: keyof typeof MODE_LABELS): string {
  return MODE_LABELS[mode]
}