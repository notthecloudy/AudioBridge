'use client'

import type { ReactNode } from 'react'
import { cn } from '@/lib/cn'
import { fmtBitrate, fmtChannels, fmtLevel, fmtMode, fmtSampleRate } from '@/lib/format'
import type { Status } from '@/lib/api'

interface DiagnosticsPanelProps {
  status: Status | null
}

function Row({ label, value, bar }: { label: string; value: string; bar?: number }) {
  return (
    <div className="flex items-center justify-between gap-4 px-4 py-2.5">
      <span className="text-[13px] text-sub">{label}</span>
      <span className="flex items-center gap-3">
        {bar != null ? (
          <span className="h-1 w-16 overflow-hidden rounded-full bg-line-strong" aria-hidden="true">
            <span
              className="block h-full rounded-full bg-ink"
              style={{ width: `${Math.min(100, Math.max(0, bar * 100))}%` }}
            />
          </span>
        ) : null}
        <span className="min-w-[72px] text-right text-[13px] font-medium tabular-nums">{value}</span>
      </span>
    </div>
  )
}

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="mt-8 first:mt-0">
      <h2 className="text-[12px] font-semibold uppercase tracking-[0.12em] text-dim">{title}</h2>
      <div className="mt-2 divide-y divide-line rounded-lg border border-line bg-panel">{children}</div>
    </section>
  )
}

export function DiagnosticsPanel({ status }: DiagnosticsPanelProps) {
  const connected = status?.connected ?? null
  const audio = status?.audio ?? null
  const stats = status?.stats ?? null
  const breakdown = connected?.latency_breakdown ?? null

  return (
    <section className="anim-rise pt-10">
      <h1 className="text-2xl font-bold tracking-tight">Diagnostics</h1>
      <p className="mt-2 text-[14px] leading-relaxed text-sub">Live values from the AudioBridge engine.</p>

      <div className="mt-8">
        <Section title="Connection">
          <Row label="WebRTC" value={connected ? 'Active' : 'Standby'} />
          <Row label="Transport" value={connected ? 'Established' : 'Idle'} />
          <Row label="Peer" value={connected?.device ?? '—'} />
        </Section>

        <Section title="Audio">
          <Row label="Sample Rate" value={audio ? fmtSampleRate(audio.sample_rate) : '—'} />
          <Row label="Channels" value={audio ? fmtChannels(audio.channels) : '—'} />
          <Row label="Codec" value={audio?.codec ?? '—'} />
          <Row label="Bitrate" value={audio ? fmtBitrate(audio.bitrate) : '—'} />
          <Row label="Mode" value={audio ? fmtMode(audio.mode) : '—'} />
        </Section>

        <Section title="Performance">
          <Row
            label="Latency"
            value={connected?.latency_ms != null ? `${Math.round(connected.latency_ms)} ms` : '—'}
          />
          <Row label="RMS" value={stats ? fmtLevel(stats.rms) : '—'} bar={stats?.rms} />
          <Row label="Peak" value={stats ? fmtLevel(stats.peak) : '—'} bar={stats?.peak} />
          <Row label="Dropouts" value={stats ? String(stats.dropouts) : '—'} />
          <Row label="Dropped" value={stats ? String(stats.dropped) : '—'} />
        </Section>

        <Section title="Latency Breakdown">
          <Row label="Capture" value={breakdown?.capture_ms != null ? `${Math.round(breakdown.capture_ms)} ms` : '—'} />
          <Row label="Network" value={breakdown?.network_ms != null ? `${Math.round(breakdown.network_ms)} ms` : '—'} />
          <Row label="Receiver" value={breakdown?.receiver_ms != null ? `${Math.round(breakdown.receiver_ms)} ms` : '—'} />
          <Row label="Total" value={breakdown?.total_ms != null ? `${Math.round(breakdown.total_ms)} ms` : '—'} />
        </Section>

        <p className={cn('mt-6 text-[12px] text-dim')}>
          Updated every second from /api/status.
        </p>
      </div>
    </section>
  )
}