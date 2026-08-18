'use client'

import { Link2, QrCode } from 'lucide-react'
import { Button } from '@/components/ui/Button'
import { CopyButton } from '@/components/connection/CopyButton'
import { fmtBitrate, fmtChannels, fmtSampleRate } from '@/lib/format'
import type { Status } from '@/lib/api'

interface PairingPanelProps {
  status: Status | null
  onShowQr: () => void
}

export function PairingPanel({ status, onShowQr }: PairingPanelProps) {
  const url = status?.pairing_url ?? null
  const audio = status?.audio ?? null

  return (
    <section className="anim-rise rounded-lg border border-line bg-panel" style={{ animationDelay: '40ms' }}>
      <div className="p-5 sm:p-6">
        <div className="flex items-center gap-2 text-sm font-semibold">
          <Link2 size={15} strokeWidth={1.5} className="text-sub" />
          Pairing URL
        </div>
        {url ? (
          <p className="mt-2.5 select-all break-all text-[13px] leading-relaxed text-sub">{url}</p>
        ) : (
          <p className="mt-2.5 text-[13px] text-sub">Waiting for the server…</p>
        )}
        <div className="mt-4 flex flex-wrap gap-2">
          <CopyButton text={url ?? ''} label="Copy Address" copiedLabel="Copied" variant="primary" disabled={!url} />
          <Button variant="secondary" onClick={onShowQr} disabled={!url}>
            <QrCode size={14} strokeWidth={1.5} />
            Show QR
          </Button>
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1 border-t border-line px-5 py-3.5 text-[13px] text-sub sm:px-6">
        <span className="font-medium text-ink">Audio</span>
        <span className="text-dim">·</span>
        <span className="tabular-nums">
          {audio ? `${fmtSampleRate(audio.sample_rate)} · ${fmtChannels(audio.channels)} · ${audio.codec}` : '—'}
        </span>
        {audio ? (
          <>
            <span className="text-dim">·</span>
            <span className="tabular-nums">{fmtBitrate(audio.bitrate)}</span>
          </>
        ) : null}
        <span className="text-dim">·</span>
        <span className="rounded-sm border border-line px-1.5 py-0.5 text-[11px] font-medium text-sub">
          {audio ? (audio.mode === 'low_latency' ? 'Low Latency' : 'Stable') : '—'}
        </span>
      </div>
    </section>
  )
}