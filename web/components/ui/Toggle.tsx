'use client'

import { cn } from '@/lib/cn'

interface ToggleProps {
  checked: boolean
  onChange: (checked: boolean) => void
  label: string
  disabled?: boolean
}

export function Toggle({ checked, onChange, label, disabled }: ToggleProps) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={cn(
        'relative h-6 w-10 shrink-0 rounded-full border transition-colors duration-150 ease-out',
        checked ? 'border-ink bg-ink' : 'border-line-strong bg-transparent',
        'disabled:pointer-events-none disabled:opacity-40',
      )}
    >
      <span
        className={cn(
          'absolute top-1/2 h-4 w-4 -translate-y-1/2 rounded-full transition-all duration-150 ease-out',
          checked ? 'left-[calc(100%-18px)] bg-canvas' : 'left-[3px] bg-sub',
        )}
      />
    </button>
  )
}