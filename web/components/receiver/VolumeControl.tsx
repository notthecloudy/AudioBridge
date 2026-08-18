'use client'

import { Volume1, Volume2, VolumeX } from 'lucide-react'
import { Slider } from '@/components/ui/Slider'
import { cn } from '@/lib/cn'

interface VolumeControlProps {
  volume: number
  onVolume: (volume: number) => void
  onDragStart?: () => void
  onDragEnd?: () => void
  className?: string
}

export function VolumeControl({ volume, onVolume, onDragStart, onDragEnd, className }: VolumeControlProps) {
  const Icon = volume === 0 ? VolumeX : volume < 0.5 ? Volume1 : Volume2

  return (
    <div className={cn('flex items-center gap-3', className)}>
      <Icon size={18} strokeWidth={1.5} className="shrink-0 text-sub" aria-hidden="true" />
      <Slider
        value={volume}
        onChange={onVolume}
        min={0}
        max={1}
        step={0.01}
        label="Volume"
        thumbSize={22}
        className="flex-1"
        onPointerDown={onDragStart}
        onPointerUp={onDragEnd}
      />
      <span className="w-11 shrink-0 text-right text-[13px] text-sub tabular-nums">
        {Math.round(volume * 100)}%
      </span>
    </div>
  )
}