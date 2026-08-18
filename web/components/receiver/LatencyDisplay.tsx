'use client'

import { cn } from '@/lib/cn'

interface LatencyDisplayProps {
  ms: number | null
  className?: string
}

export function LatencyDisplay({ ms, className }: LatencyDisplayProps) {
  return (
    <div className={cn('flex flex-col items-center', className)}>
      <div className="flex items-baseline gap-1.5">
        <span className="text-[40px] font-bold leading-none tracking-tight tabular-nums">{ms ?? '—'}</span>
        {ms != null ? <span className="text-[15px] font-medium text-sub">ms</span> : null}
      </div>
      <p className="mt-1.5 text-[12px] text-dim">estimated latency</p>
    </div>
  )
}