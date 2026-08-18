import type { ReactNode } from 'react'

interface FieldProps {
  title: string
  description?: string
  children: ReactNode
}

/** Linear/Raycast-style settings row: label left, control right. */
export function Field({ title, description, children }: FieldProps) {
  return (
    <div className="flex items-center justify-between gap-6 py-4">
      <div className="min-w-0">
        <div className="text-sm font-medium">{title}</div>
        {description ? <p className="mt-0.5 text-[13px] leading-relaxed text-sub">{description}</p> : null}
      </div>
      <div className="shrink-0">{children}</div>
    </div>
  )
}