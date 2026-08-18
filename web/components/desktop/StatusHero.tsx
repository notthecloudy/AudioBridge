'use client'

import { cn } from '@/lib/cn'
import type { Status } from '@/lib/api'

export type HeroState = 'ready' | 'connected' | 'connecting' | 'reconnecting' | 'attention' | 'offline'

const DOT: Record<HeroState, { dot: string; label: string; sub?: string }> = {
  ready: { dot: 'bg-sub', label: 'Ready' },
  connected: { dot: 'bg-ink', label: 'Connected' },
  connecting: { dot: 'bg-sub dot-pulse', label: 'Starting…' },
  reconnecting: { dot: 'bg-sub dot-pulse-slow', label: 'Reconnecting' },
  attention: { dot: 'bg-accent', label: 'Not running' },
  offline: { dot: 'bg-accent', label: "Couldn't reach the server" },
}

export function heroState(status: Status | null, error: Error | null): HeroState {
  if (error) return 'offline'
  if (!status) return 'offline'
  if (!status.running) return 'attention'
  if (!status.ready) return 'connecting'
  return status.connected ? 'connected' : 'ready'
}

interface StatusHeroProps {
  status: Status | null
  error: Error | null
  /** Derived from poll history: a device just dropped off. */
  reconnecting?: boolean
}

export function StatusHero({ status, error, reconnecting = false }: StatusHeroProps) {
  const base = heroState(status, error)
  const state: HeroState = base === 'ready' && reconnecting ? 'reconnecting' : base
  const { dot, label, sub } = DOT[state]

  return (
    <section className="anim-rise pt-14 pb-10 sm:pt-16">
      <h1 className="text-4xl font-bold tracking-tight">AudioBridge</h1>
      <p className="mt-3 max-w-md text-[17px] leading-relaxed text-sub">
        Turn your phone into a wireless speaker.
      </p>
      <div className="mt-6 flex items-center gap-2 text-sm">
        <span className={cn('h-2 w-2 rounded-full', dot)} aria-hidden="true" />
        <span className="font-medium">{label}</span>
        {sub ? <span className="text-sub">{sub}</span> : null}
      </div>
    </section>
  )
}