'use client'

import { useEffect, useRef, useState, type ReactNode } from 'react'
import { X } from 'lucide-react'
import { cn } from '@/lib/cn'

interface DialogProps {
  open: boolean
  onClose: () => void
  labelledBy: string
  children: ReactNode
  className?: string
}

const FOCUSABLE =
  'button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])'

export function Dialog({ open, onClose, labelledBy, children, className }: DialogProps) {
  const [render, setRender] = useState(open)
  const [leaving, setLeaving] = useState(false)
  const panelRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    if (open) {
      setRender(true)
      setLeaving(false)
    } else if (render) {
      setLeaving(true)
      const t = window.setTimeout(() => {
        setRender(false)
        setLeaving(false)
      }, 170)
      return () => window.clearTimeout(t)
    }
  }, [open, render])

  useEffect(() => {
    if (!render) return
    const prev = document.activeElement as HTMLElement | null
    panelRef.current?.focus()

    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation()
        onClose()
        return
      }
      if (e.key === 'Tab') {
        const panel = panelRef.current
        if (!panel) return
        const items = Array.from(panel.querySelectorAll<HTMLElement>(FOCUSABLE))
        if (items.length === 0) return
        const first = items[0]
        const last = items[items.length - 1]
        if (e.shiftKey && document.activeElement === first) {
          e.preventDefault()
          last.focus()
        } else if (!e.shiftKey && document.activeElement === last) {
          e.preventDefault()
          first.focus()
        }
      }
    }

    document.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('keydown', onKey)
      prev?.focus()
    }
  }, [render, onClose])

  if (!render) return null

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center p-4">
      <div
        className={cn('absolute inset-0', leaving ? 'anim-fade-out' : 'anim-fade-in')}
        style={{ background: 'var(--overlay)' }}
        onClick={onClose}
        aria-hidden="true"
      />
      <div
        ref={panelRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby={labelledBy}
        tabIndex={-1}
        className={cn(
          'relative w-full max-w-sm rounded-xl border border-line bg-panel shadow-float outline-none',
          leaving ? 'anim-pop-out' : 'anim-pop-in',
          className,
        )}
      >
        {children}
      </div>
    </div>
  )
}

export function DialogCloseButton({ onClick, label = 'Close' }: { onClick: () => void; label?: string }) {
  return (
    <button
      type="button"
      onClick={onClick}
      aria-label={label}
      className="flex h-8 w-8 items-center justify-center rounded-md text-sub transition-colors duration-100 hover:text-ink hover:bg-panel"
    >
      <X size={16} strokeWidth={1.5} />
    </button>
  )
}