'use client'

import { Link2 } from 'lucide-react'

export function NeedsTokenView() {
  return (
    <main className="flex min-h-dvh flex-col items-center justify-center px-6 text-center">
      <span className="flex h-10 w-10 items-center justify-center rounded-lg border border-line text-sub">
        <Link2 size={17} strokeWidth={1.5} />
      </span>
      <h1 className="mt-6 text-xl font-bold tracking-tight">This page needs a pairing token.</h1>
      <p className="mt-2 max-w-sm text-[14px] leading-relaxed text-sub">
        Scan the QR code in AudioBridge or open the full URL it shows.
      </p>
    </main>
  )
}