'use client'

import type { ReactNode } from 'react'
import { cn } from '@/lib/cn'
import { fmtBitrate, fmtChannels, fmtDb, fmtMode, fmtMs, fmtSampleRate } from '@/lib/format'
import type { Status } from '@/lib/api'

interface DiagnosticsPanelProps {
  status: Status | null
}

function Row({
  label,
  value,
  bar,
  muted,
}: {
  label: string
  value: string
  bar?: number
  muted?: boolean
}) {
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
        <span
          className={cn(
            'min-w-[96px] whitespace-nowrap text-right text-[13px] tabular-nums',
            muted ? 'text-dim' : 'font-medium',
          )}
        >
          {value}
        </span>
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

/** Latency stages reported by the server. A null value means "not measured". */
const LATENCY_STAGES = [
  { label: 'Capture', key: 'capture_ms' },
  { label: 'Processing', key: 'processing_ms' },
  { label: 'Encoding', key: 'encoding_ms' },
  { label: 'Network', key: 'network_ms' },
  { label: 'Jitter Buffer', key: 'jitter_buffer_ms' },
  { label: 'WebRTC Receive', key: 'webrtc_receive_ms' },
  { label: 'Audio Output', key: 'audio_output_ms' },
  { label: 'Receiver', key: 'receiver_ms' },
  { label: 'Total', key: 'total_ms' },
] as const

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
            value={connected?.latency_ms != null ? fmtMs(connected.latency_ms) : '—'}
          />
          <Row
            label="Packet Loss"
            value={
              connected?.packet_loss_percent != null
                ? `${connected.packet_loss_percent.toFixed(1)}%`
                : 'Not measured'
            }
            muted={connected?.packet_loss_percent == null}
          />
          <Row
            label="Jitter Buffer"
            value={
              connected?.jitter_buffer_ms != null ? fmtMs(connected.jitter_buffer_ms) : 'Not measured'
            }
            muted={connected?.jitter_buffer_ms == null}
          />
          <Row label="Audio Dropouts" value={stats ? String(stats.audio_dropouts) : '—'} />
          <Row label="Queue drops" value={stats ? String(stats.capture_queue_drops) : '—'} />
          <Row label="RMS" value={stats ? fmtDb(stats.rms) : '—'} bar={stats?.rms} />
          <Row label="Peak" value={stats ? fmtDb(stats.peak) : '—'} bar={stats?.peak} />
        </Section>

        <Section title="Latency Breakdown">
          {LATENCY_STAGES.map((stage) => {
            const ms = breakdown?.[stage.key]
            const measured = ms != null
            return (
              <Row
                key={stage.key}
                label={stage.label}
                value={measured ? fmtMs(ms) : 'Not measured'}
                muted={!measured}
              />
            )
          })}
        </Section>

        <p className={cn('mt-6 text-[12px] text-dim')}>
          Updated every second from /api/status.
        </p>
      </div>
    </section>
  )
}
