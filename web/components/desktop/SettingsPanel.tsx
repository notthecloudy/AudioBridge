'use client'

import { useEffect, useRef, useState } from 'react'
import { Field } from '@/components/ui/Field'
import { Toggle } from '@/components/ui/Toggle'
import { cn } from '@/lib/cn'
import { postSettings } from '@/lib/api'
import { getTheme, setTheme, type ThemePreference } from '@/lib/theme'
import type { Settings as ServerSettings, Status } from '@/lib/api'

const THEME_OPTIONS: ThemePreference[] = ['dark', 'light', 'system']

interface SettingsPanelProps {
  status: Status | null
}

export function SettingsPanel({ status }: SettingsPanelProps) {
  const [settings, setSettings] = useState<ServerSettings | null>(status?.settings ?? null)
  const [theme, setThemePref] = useState<ThemePreference>(() => getTheme())
  const pendingRef = useRef(false)

  useEffect(() => {
    if (status?.settings && !pendingRef.current) setSettings(status.settings)
  }, [status?.settings])

  const update = async (patch: Parameters<typeof postSettings>[0]) => {
    if (!settings) return
    pendingRef.current = true
    const prev = settings
    setSettings({ ...settings, ...patch })
    try {
      const res = await postSettings(patch)
      pendingRef.current = false
      if (res.settings) setSettings(res.settings)
    } catch {
      pendingRef.current = false
      setSettings(prev)
    }
  }

  return (
    <section className="anim-rise pt-10">
      <h1 className="text-2xl font-bold tracking-tight">Settings</h1>
      <p className="mt-2 text-[14px] leading-relaxed text-sub">Preferences for the running server.</p>

      {!status ? (
        <div className="mt-8 rounded-lg border border-line px-6 py-10 text-center">
          <p className="text-sm font-medium">Server unreachable</p>
          <p className="mx-auto mt-1.5 max-w-xs text-[13px] leading-relaxed text-sub">
            Settings can&apos;t be loaded until AudioBridge is running.
          </p>
        </div>
      ) : (
        <div className="mt-8">
          <h2 className="text-[12px] font-semibold uppercase tracking-[0.12em] text-dim">Audio</h2>
          <div className="mt-2 divide-y divide-line rounded-lg border border-line bg-panel px-5">
            <Field title="Low Latency Mode" description="Reduce buffering for lower delay">
              <Toggle
                checked={settings?.low_latency ?? false}
                onChange={(v) => void update({ low_latency: v })}
                label="Low Latency Mode"
              />
            </Field>
          </div>

          <h2 className="mt-8 text-[12px] font-semibold uppercase tracking-[0.12em] text-dim">System</h2>
          <div className="mt-2 divide-y divide-line rounded-lg border border-line bg-panel px-5">
            <Field title="Launch at startup" description="Start AudioBridge with Windows">
              <Toggle
                checked={settings?.launch_at_startup ?? false}
                onChange={(v) => void update({ launch_at_startup: v })}
                label="Launch at startup"
              />
            </Field>
          </div>

          <h2 className="mt-8 text-[12px] font-semibold uppercase tracking-[0.12em] text-dim">Appearance</h2>
          <div className="mt-2 divide-y divide-line rounded-lg border border-line bg-panel px-5">
            <Field title="Theme" description="Color theme for this page">
              <div className="flex overflow-hidden rounded-md border border-line">
                {THEME_OPTIONS.map((option) => (
                  <button
                    key={option}
                    type="button"
                    aria-pressed={theme === option}
                    onClick={() => {
                      setThemePref(option)
                      setTheme(option)
                    }}
                    className={cn(
                      'h-8 px-3 text-[13px] capitalize transition-colors duration-100',
                      theme === option ? 'bg-ink text-canvas' : 'text-sub hover:text-ink',
                    )}
                  >
                    {option}
                  </button>
                ))}
              </div>
            </Field>
          </div>
        </div>
      )}
    </section>
  )
}