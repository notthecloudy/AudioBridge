'use client'

import { Activity, LayoutGrid, Settings2, Smartphone } from 'lucide-react'
import { cn } from '@/lib/cn'
import type { View } from './DesktopApp'

const ITEMS: Array<{ id: View; label: string; icon: typeof LayoutGrid }> = [
  { id: 'overview', label: 'Overview', icon: LayoutGrid },
  { id: 'devices', label: 'Devices', icon: Smartphone },
  { id: 'settings', label: 'Settings', icon: Settings2 },
  { id: 'diagnostics', label: 'Diagnostics', icon: Activity },
]

interface NavProps {
  view: View
  onView: (view: View) => void
}

export function Nav({ view, onView }: NavProps) {
  return (
    <nav aria-label="Main" className="sticky top-0 z-40 border-b border-line bg-canvas">
      <div className="mx-auto flex h-14 w-full max-w-[680px] items-center gap-1 px-5 sm:px-6">
        <span className="mr-4 text-[15px] font-bold tracking-tight">AudioBridge</span>
        <div className="flex items-center gap-1 overflow-x-auto">
          {ITEMS.map(({ id, label, icon: Icon }) => (
            <button
              key={id}
              type="button"
              onClick={() => onView(id)}
              aria-current={view === id ? 'page' : undefined}
              className={cn(
                'flex items-center gap-1.5 whitespace-nowrap rounded-md px-2.5 py-1.5 text-[13px] font-medium transition-colors duration-100',
                view === id ? 'bg-panel text-ink' : 'text-sub hover:text-ink',
              )}
            >
              <Icon size={15} strokeWidth={1.5} />
              {label}
            </button>
          ))}
        </div>
      </div>
    </nav>
  )
}