'use client'

import { useEffect, useState } from 'react'
import { DesktopApp } from '@/components/desktop/DesktopApp'
import { NeedsTokenView } from '@/components/desktop/NeedsTokenView'
import { ReceiverApp } from '@/components/receiver/ReceiverApp'

type TopView = 'loading' | 'desktop' | 'receiver' | 'needs-token'

function isLoopback(hostname: string): boolean {
  return hostname === 'localhost' || hostname === '127.0.0.1' || hostname === '::1' || hostname === '[::1]'
}

function resolveView(): { view: TopView; token: string | null } {
  const token = new URLSearchParams(window.location.search).get('token')
  if (token) return { view: 'receiver', token }
  if (isLoopback(window.location.hostname)) return { view: 'desktop', token: null }
  return { view: 'needs-token', token: null }
}

export default function Page() {
  const [top, setTop] = useState<{ view: TopView; token: string | null }>({ view: 'loading', token: null })

  useEffect(() => {
    setTop(resolveView())
    const onPop = () => setTop(resolveView())
    window.addEventListener('popstate', onPop)
    return () => window.removeEventListener('popstate', onPop)
  }, [])

  if (top.view === 'loading') return <div className="min-h-dvh bg-canvas" />
  if (top.view === 'receiver') return <ReceiverApp token={top.token ?? ''} />
  if (top.view === 'desktop') return <DesktopApp />
  return <NeedsTokenView />
}