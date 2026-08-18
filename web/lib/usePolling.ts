'use client'

import { useEffect, useRef, useState } from 'react'

export interface PollResult<T> {
  data: T | null
  error: Error | null
}

export function usePolling<T>(fn: () => Promise<T>, ms: number): PollResult<T> {
  const [data, setData] = useState<T | null>(null)
  const [error, setError] = useState<Error | null>(null)
  const fnRef = useRef(fn)

  useEffect(() => {
    fnRef.current = fn
  })

  useEffect(() => {
    let alive = true
    const tick = async () => {
      try {
        const d = await fnRef.current()
        if (!alive) return
        setData(d)
        setError(null)
      } catch (e) {
        if (!alive) return
        setError(e instanceof Error ? e : new Error(String(e)))
      }
    }
    void tick()
    const id = window.setInterval(() => void tick(), ms)
    return () => {
      alive = false
      window.clearInterval(id)
    }
  }, [ms])

  return { data, error }
}