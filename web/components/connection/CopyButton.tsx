'use client'

import { useEffect, useRef, useState } from 'react'
import { Check, Copy } from 'lucide-react'
import { Button, type ButtonProps } from '@/components/ui/Button'
import { cn } from '@/lib/cn'

interface CopyButtonProps extends Omit<ButtonProps, 'children' | 'onClick'> {
  text: string
  label?: string
  copiedLabel?: string
}

/** Copies `text`, morphing the label to "Copied" for ~1.5s. */
export function CopyButton({ text, label = 'Copy', copiedLabel = 'Copied', className, ...rest }: CopyButtonProps) {
  const [copied, setCopied] = useState(false)
  const timerRef = useRef<number | null>(null)

  useEffect(() => {
    return () => {
      if (timerRef.current) window.clearTimeout(timerRef.current)
    }
  }, [])

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text)
    } catch {
      const ta = document.createElement('textarea')
      ta.value = text
      ta.style.position = 'fixed'
      ta.style.opacity = '0'
      document.body.appendChild(ta)
      ta.select()
      try {
        document.execCommand('copy')
      } catch {
        /* clipboard unavailable */
      }
      ta.remove()
    }
    setCopied(true)
    if (timerRef.current) window.clearTimeout(timerRef.current)
    timerRef.current = window.setTimeout(() => setCopied(false), 1500)
  }

  return (
    <Button onClick={copy} className={cn(className)} {...rest}>
      {copied ? <Check size={14} strokeWidth={1.5} /> : <Copy size={14} strokeWidth={1.5} />}
      <span className="relative block h-4 overflow-hidden text-left leading-4" aria-live="polite">
        <span
          className={cn(
            'block transition-transform duration-150 ease-out',
            copied ? '-translate-y-full' : 'translate-y-0',
          )}
        >
          {label}
        </span>
        <span
          className={cn(
            'absolute inset-0 transition-transform duration-150 ease-out',
            copied ? 'translate-y-0' : 'translate-y-full',
          )}
        >
          {copiedLabel}
        </span>
      </span>
    </Button>
  )
}