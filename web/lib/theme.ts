export type ThemePreference = 'light' | 'dark' | 'system'

const KEY = 'audiobridge:theme'

export function getTheme(): ThemePreference {
  if (typeof window === 'undefined') return 'system'
  const v = localStorage.getItem(KEY)
  return v === 'light' || v === 'dark' ? v : 'system'
}

export function getResolvedTheme(pref: ThemePreference): 'light' | 'dark' {
  if (pref !== 'system') return pref
  return window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
}

export function applyTheme(pref: ThemePreference): void {
  document.documentElement.classList.toggle('dark', getResolvedTheme(pref) === 'dark')
}

export function setTheme(pref: ThemePreference): void {
  try {
    localStorage.setItem(KEY, pref)
  } catch {
    /* storage unavailable — theme still applies for this session */
  }
  applyTheme(pref)
  window.dispatchEvent(new CustomEvent('audiobridge:theme', { detail: pref }))
}