'use client'

import { useEffect, useRef, useState } from 'react'
import type { Status } from './api'

const GRACE_MS = 10_000

/**
 * Derives a real "Reconnecting" signal from the polled /api/status:
 * when a device that was connected disappears, hold Reconnecting for
 * a ~10s grace period; if a device reappears, return to Connected;
 * if the grace period expires with no device, fall back to Ready.
 * No invented values — everything derives from the poll stream.
 */
export function useReconnecting(status: Status | null): boolean {
  const wasConnectedRef = useRef(false)
  const graceEndRef = useRef(0)
  const [reconnecting, setReconnecting] = useState(false)

  useEffect(() => {
    if (!status) return
    const now = Date.now()
    if (status.connected) {
      wasConnectedRef.current = true
      graceEndRef.current = 0
      setReconnecting(false)
      return
    }
    if (!wasConnectedRef.current) return
    if (graceEndRef.current === 0) {
      graceEndRef.current = now + GRACE_MS
      setReconnecting(true)
    } else if (now >= graceEndRef.current) {
      wasConnectedRef.current = false
      graceEndRef.current = 0
      setReconnecting(false)
    }
  }, [status])

  return reconnecting
}