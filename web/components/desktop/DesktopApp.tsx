'use client'

import { useEffect, useState } from 'react'
import { Nav } from './Nav'
import { StatusHero } from './StatusHero'
import { PairingPanel } from './PairingPanel'
import { DeviceList } from './DeviceList'
import { SettingsPanel } from './SettingsPanel'
import { DiagnosticsPanel } from './DiagnosticsPanel'
import { QRDialog } from '@/components/connection/QRDialog'
import { getStatus } from '@/lib/api'
import { usePolling } from '@/lib/usePolling'
import { useReconnecting } from '@/lib/useReconnecting'

export type View = 'overview' | 'devices' | 'settings' | 'diagnostics'

const VIEWS: View[] = ['overview', 'devices', 'settings', 'diagnostics']

export function DesktopApp() {
  const { data: status, error } = usePolling(getStatus, 1000)
  const reconnecting = useReconnecting(status)
  const [view, setView] = useState<View>('overview')
  const [qrOpen, setQrOpen] = useState(false)

  // Restore the view from ?view= on first load.
  useEffect(() => {
    const v = new URLSearchParams(window.location.search).get('view')
    if (v && (VIEWS as string[]).includes(v)) setView(v as View)
  }, [])

  // Keep the view in the URL (client-side, no router).
  useEffect(() => {
    const url = new URL(window.location.href)
    if (view === 'overview') url.searchParams.delete('view')
    else url.searchParams.set('view', view)
    window.history.replaceState(null, '', url.toString())
  }, [view])

  const showQr = () => {
    if (status) setQrOpen(true)
  }

  return (
    <div className="min-h-dvh bg-canvas">
      <Nav view={view} onView={setView} />
      <main className="mx-auto w-full max-w-[680px] px-5 pb-24 sm:px-6">
        {view === 'overview' ? (
          <>
            <StatusHero status={status} error={error} reconnecting={reconnecting} />
            <PairingPanel status={status} onShowQr={showQr} />
            <DeviceList status={status} onShowQr={showQr} onDiagnostics={() => setView('diagnostics')} />
          </>
        ) : null}

        {view === 'devices' ? (
          <div className="pt-10">
            <h1 className="text-2xl font-bold tracking-tight">Devices</h1>
            <p className="mt-2 text-[14px] leading-relaxed text-sub">Connected receivers on your network.</p>
            <DeviceList status={status} onShowQr={showQr} onDiagnostics={() => setView('diagnostics')} />
          </div>
        ) : null}

        {view === 'settings' ? <SettingsPanel status={status} /> : null}
        {view === 'diagnostics' ? <DiagnosticsPanel status={status} /> : null}
      </main>

      <QRDialog open={qrOpen} onClose={() => setQrOpen(false)} url={status?.pairing_url ?? null} />
    </div>
  )
}