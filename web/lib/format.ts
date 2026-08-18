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

export function fmtLevel(v: number): string {
  return v.toFixed(3)
}