'use client'

import type { CSSProperties, PointerEvent } from 'react'
import { cn } from '@/lib/cn'

interface SliderProps {
  value: number
  onChange: (value: number) => void
  min?: number
  max?: number
  step?: number
  label: string
  thumbSize?: number
  className?: string
  onPointerDown?: (e: PointerEvent<HTMLInputElement>) => void
  onPointerUp?: (e: PointerEvent<HTMLInputElement>) => void
}

export function Slider({
  value,
  onChange,
  min = 0,
  max = 1,
  step = 0.01,
  label,
  thumbSize = 14,
  className,
  onPointerDown,
  onPointerUp,
}: SliderProps) {
  const pct = max === min ? 0 : ((value - min) / (max - min)) * 100
  return (
    <input
      type="range"
      className={cn('slider', className)}
      style={
        {
          '--fill': `${Math.min(100, Math.max(0, pct))}%`,
          '--slider-thumb': `${thumbSize}px`,
        } as CSSProperties
      }
      min={min}
      max={max}
      step={step}
      value={value}
      onChange={(e) => onChange(Number(e.target.value))}
      onPointerDown={onPointerDown}
      onPointerUp={onPointerUp}
      aria-label={label}
      aria-valuetext={String(value)}
    />
  )
}