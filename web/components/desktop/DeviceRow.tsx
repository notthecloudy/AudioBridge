'use client'

import { useEffect, useRef, useState } from 'react'
import { ChevronRight, MoreHorizontal, Smartphone, Unplug } from 'lucide-react'
import { Button } from '@/components/ui/Button'
import { Slider } from '@/components/ui/Slider'
import { cn } from '@/lib/cn'
import { postDisconnect, postVolume } from '@/lib/api'

interface DeviceRowProps {
  device: string
  latencyMs: number | null
  onDiagnostics: () => void
}

export function DeviceRow({ device, latencyMs, onDiagnostics }: DeviceRowProps) {
  const [menuOpen, setMenuOpen] = useState(false)
  const [volume, setVolume] = useState(1)
  const menuRef = useRef<HTMLDivElement>(null)
  const volumeTimerRef = useRef<number | null>(null)

  useEffect(() => {
    if (!menuOpen) return
    const onPointerDown = (e: PointerEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) setMenuOpen(false)
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setMenuOpen(false)
    }
    document.addEventListener('pointerdown', onPointerDown)
    document.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown)
      document.removeEventListener('keydown', onKey)
    }
  }, [menuOpen])

  useEffect(() => {
    return () => {
      if (volumeTimerRef.current) window.clearTimeout(volumeTimerRef.current)
    }
  }, [])

  const changeVolume = (v: number) => {
    setVolume(v)
    if (volumeTimerRef.current) window.clearTimeout(volumeTimerRef.current)
    volumeTimerRef.current = window.setTimeout(() => {
      void postVolume(v).catch(() => undefined)
    }, 250)
  }

  const disconnect = () => {
    setMenuOpen(false)
    void postDisconnect().catch(() => undefined)
  }

  return (
    <li className="flex items-center gap-3 px-4 py-3.5">
      <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-md border border-line text-sub">
        <Smartphone size={15} strokeWidth={1.5} />
      </span>
      <div className="min-w-0 flex-1">
        <p className="truncate text-sm font-medium">{device}</p>
        <p className="text-[13px] text-sub tabular-nums">
          {latencyMs != null ? `Connected · ${Math.round(latencyMs)} ms` : 'Connected'}
        </p>
      </div>

      <div className="relative" ref={menuRef}>
        <Button
          variant="ghost"
          size="sm"
          className="h-8 w-8 px-0"
          aria-label={`Actions for ${device}`}
          aria-expanded={menuOpen}
          onClick={() => setMenuOpen((o) => !o)}
        >
          <MoreHorizontal size={16} strokeWidth={1.5} />
        </Button>

        {menuOpen ? (
          <div className="anim-menu-in absolute right-0 top-full z-30 mt-1.5 w-64 rounded-lg border border-line bg-panel shadow-float">
            <div className="px-4 py-3">
              <div className="flex items-center justify-between gap-3">
                <span className="text-[13px] font-medium">Volume</span>
                <span className="text-[12px] text-sub tabular-nums">{Math.round(volume * 100)}%</span>
              </div>
              <Slider
                value={volume}
                onChange={changeVolume}
                label={`Volume for ${device}`}
                thumbSize={12}
                className="mt-1.5"
              />
            </div>
            <div className="border-t border-line py-1">
              <button
                type="button"
                onClick={disconnect}
                className="flex w-full items-center gap-2 px-4 py-2 text-left text-[13px] font-medium text-accent transition-colors duration-100 hover:bg-panel"
              >
                <Unplug size={14} strokeWidth={1.5} />
                Disconnect
              </button>
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false)
                  onDiagnostics()
                }}
                className={cn(
                  'flex w-full items-center justify-between gap-2 px-4 py-2 text-left text-[13px] font-medium text-sub',
                  'transition-colors duration-100 hover:bg-panel hover:text-ink',
                )}
              >
                <span className="flex items-center gap-2">
                  <ChevronRight size={14} strokeWidth={1.5} />
                  Diagnostics
                </span>
              </button>
            </div>
          </div>
        ) : null}
      </div>
    </li>
  )
}