'use client'

import { Dialog, DialogCloseButton } from '@/components/ui/Dialog'
import { CopyButton } from '@/components/connection/CopyButton'

interface QRDialogProps {
  open: boolean
  onClose: () => void
  url: string | null
}

export function QRDialog({ open, onClose, url }: QRDialogProps) {
  return (
    <Dialog open={open} onClose={onClose} labelledBy="qr-dialog-title">
      <div className="flex items-center justify-between px-5 pt-4">
        <h2 id="qr-dialog-title" className="text-[15px] font-semibold tracking-tight">
          Pair your phone
        </h2>
        <DialogCloseButton onClick={onClose} />
      </div>
      <div className="px-5 pb-5 pt-4">
        <div className="flex justify-center rounded-md border border-line bg-white p-3">
          {/* eslint-disable-next-line @next/next/no-img-element */}
          <img src="/qr" alt="Pairing QR code" width={208} height={208} className="h-52 w-52" />
        </div>
        {url ? (
          <p className="mt-4 select-all break-all text-center text-[13px] leading-relaxed text-sub">{url}</p>
        ) : null}
        <div className="mt-5 flex justify-center">
          <CopyButton text={url ?? ''} label="Copy Link" copiedLabel="Copied" variant="primary" disabled={!url} />
        </div>
        <p className="mt-4 text-center text-[12px] text-dim">Press Escape to close</p>
      </div>
    </Dialog>
  )
}