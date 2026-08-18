'use client'

import { QrCode, Smartphone } from 'lucide-react'
import { Button } from '@/components/ui/Button'
import { DeviceRow } from './DeviceRow'
import type { Status } from '@/lib/api'

interface DeviceListProps {
  status: Status | null
  onShowQr: () => void
  onDiagnostics: () => void
}

export function DeviceList({ status, onShowQr, onDiagnostics }: DeviceListProps) {
  const connected = status?.connected ?? null

  return (
    <section className="anim-rise mt-12" style={{ animationDelay: '80ms' }}>
      <div className="flex items-baseline justify-between">
        <h2 className="text-sm font-semibold">Devices</h2>
        <span className="text-[13px] text-dim tabular-nums">{connected ? 1 : 0}</span>
      </div>

      {connected ? (
        <ul className="mt-3 divide-y divide-line rounded-lg border border-line">
          <DeviceRow
            device={connected.device}
            latencyMs={connected.latency_ms ?? null}
            onDiagnostics={onDiagnostics}
          />
        </ul>
      ) : (
        <div className="mt-3 rounded-lg border border-line px-6 py-10 text-center">
          <span className="mx-auto flex h-9 w-9 items-center justify-center rounded-md border border-line text-sub">
            <Smartphone size={16} strokeWidth={1.5} />
          </span>
          <p className="mt-4 text-sm font-medium">No devices connected</p>
          <p className="mx-auto mt-1.5 max-w-xs text-[13px] leading-relaxed text-sub">
            Scan the QR code or open the AudioBridge address on your phone.
          </p>
          <Button variant="secondary" size="sm" className="mt-5" onClick={onShowQr} disabled={!status}>
            <QrCode size={14} strokeWidth={1.5} />
            Show QR
          </Button>
        </div>
      )}
    </section>
  )
}