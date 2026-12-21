import {useCallback, useEffect, useRef, useState} from 'react'
import {
  runCircularThemeTransition,
  type ResolvedTheme,
  type ThemePreference,
  type ThemeTransitionTrigger,
} from './theme-transition'

export type ThemeMode = ResolvedTheme
export type {ThemePreference, ThemeTransitionTrigger}
export type SurfaceMaterial = 'carbon' | 'onyx' | 'slate' | 'midnight' | 'graphite'
export type AccentPalette = 'emerald' | 'sky' | 'indigo' | 'amber' | 'rose' | 'cyan'

export const THEME_KEY = 'webui-theme'
export const SURFACE_KEY = 'webui-surface'
export const ACCENT_KEY = 'webui-accent'

export const SURFACE_OPTIONS: ReadonlyArray<{
  id: SurfaceMaterial
  label: string
  enLabel: string
  hint: string
  enHint: string
  swatchClass: string
}> = [
  {id: 'carbon', label: '炭黑 Carbon', enLabel: 'Carbon', hint: '默认微蓝灰', enHint: 'Default cool tint', swatchClass: 'swatch-surface-carbon'},
  {id: 'onyx', label: '曜石 Onyx', enLabel: 'Onyx', hint: '高对比深黑', enHint: 'High-contrast deep dark', swatchClass: 'swatch-surface-onyx'},
  {id: 'slate', label: '岩板 Slate', enLabel: 'Slate', hint: '冷静蓝灰', enHint: 'Cool slate gray', swatchClass: 'swatch-surface-slate'},
  {id: 'midnight', label: '午夜 Midnight', enLabel: 'Midnight', hint: '深邃夜蓝', enHint: 'Deep midnight blue', swatchClass: 'swatch-surface-midnight'},
  {id: 'graphite', label: '暖石墨 Graphite', enLabel: 'Graphite', hint: '柔和暖调', enHint: 'Soft warm graphite', swatchClass: 'swatch-surface-graphite'},
]

export const ACCENT_OPTIONS: ReadonlyArray<{
  id: AccentPalette
  label: string
  enLabel: string
  swatchClass: string
}> = [
  {id: 'emerald', label: '翡翠绿', enLabel: 'Emerald', swatchClass: 'swatch-accent-emerald'},
  {id: 'sky', label: '星际蓝', enLabel: 'Sky', swatchClass: 'swatch-accent-sky'},
  {id: 'indigo', label: '靛紫', enLabel: 'Indigo', swatchClass: 'swatch-accent-indigo'},
  {id: 'amber', label: '琥珀', enLabel: 'Amber', swatchClass: 'swatch-accent-amber'},
  {id: 'rose', label: '珊瑚红', enLabel: 'Rose', swatchClass: 'swatch-accent-rose'},
  {id: 'cyan', label: '青碧', enLabel: 'Cyan', swatchClass: 'swatch-accent-cyan'},
]

function readSystemTheme(): ThemeMode {
  return typeof window !== 'undefined' && window.matchMedia?.('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
}

function readInitialPreference(): ThemePreference {
  try {
    const saved = localStorage.getItem(THEME_KEY)
    if (saved === 'dark' || saved === 'light' || saved === 'system') return saved
  } catch {
    // Ignore storage access errors in restricted contexts.
  }
  return 'system'
}

function readInitialSurface(): SurfaceMaterial {
  try {
    const saved = localStorage.getItem(SURFACE_KEY) as SurfaceMaterial | null
    return SURFACE_OPTIONS.some(o => o.id === saved) ? saved! : 'carbon'
  } catch {
    return 'carbon'
  }
}

function readInitialAccent(): AccentPalette {
  try {
    const saved = localStorage.getItem(ACCENT_KEY) as AccentPalette | null
    return ACCENT_OPTIONS.some(o => o.id === saved) ? saved! : 'emerald'
  } catch {
    return 'emerald'
  }
}

function applyThemeDom(theme: ThemeMode, preference?: ThemePreference): void {
  const root = document.documentElement
  root.classList.toggle('dark', theme === 'dark')
  if (preference) {
    root.setAttribute('data-theme-preference', preference)
  }
  const meta = document.querySelector('meta[name="theme-color"]')
  if (meta) {
    meta.setAttribute('content', theme === 'dark' ? '#0f1117' : '#ffffff')
  }
}

export interface ThemeSystem {
  theme: ThemeMode
  preference: ThemePreference
  surface: SurfaceMaterial
  accent: AccentPalette
  setTheme: (next: ThemeMode, trigger?: ThemeTransitionTrigger) => void
  setPreference: (next: ThemePreference, trigger?: ThemeTransitionTrigger) => void
  toggleTheme: (trigger?: ThemeTransitionTrigger) => void
  setSurface: (next: SurfaceMaterial) => void
  setAccent: (next: AccentPalette) => void
}

export function useThemeSystem(persist = true): ThemeSystem {
  const [preference, setPreferenceState] = useState<ThemePreference>(readInitialPreference)
  const [systemTheme, setSystemTheme] = useState<ThemeMode>(readSystemTheme)
  const [surface, setSurfaceState] = useState<SurfaceMaterial>(readInitialSurface)
  const [accent, setAccentState] = useState<AccentPalette>(readInitialAccent)

  const theme: ThemeMode = preference === 'system' ? systemTheme : preference
  const themeRef = useRef<ThemeMode>(theme)
  themeRef.current = theme
  const systemThemeRef = useRef<ThemeMode>(systemTheme)
  systemThemeRef.current = systemTheme

  useEffect(() => {
    const media = window.matchMedia?.('(prefers-color-scheme: dark)')
    if (!media) return
    const onChange = (event: MediaQueryListEvent) => {
      setSystemTheme(event.matches ? 'dark' : 'light')
    }
    media.addEventListener('change', onChange)
    return () => media.removeEventListener('change', onChange)
  }, [])

  useEffect(() => {
    applyThemeDom(theme, preference)
    if (persist) {
      try {
        localStorage.setItem(THEME_KEY, preference)
      } catch {
        // Ignore quota / privacy mode write errors.
      }
    }
  }, [theme, preference, persist])

  useEffect(() => {
    document.documentElement.setAttribute('data-surface', surface)
    if (persist) {
      try {
        localStorage.setItem(SURFACE_KEY, surface)
      } catch {
        // Ignore storage errors.
      }
    }
  }, [surface, persist])

  useEffect(() => {
    document.documentElement.setAttribute('data-accent', accent)
    if (persist) {
      try {
        localStorage.setItem(ACCENT_KEY, accent)
      } catch {
        // Ignore storage errors.
      }
    }
  }, [accent, persist])

  const setPreference = useCallback((next: ThemePreference, trigger?: ThemeTransitionTrigger) => {
    const resolvedNext: ThemeMode = next === 'system' ? systemThemeRef.current : next
    const current = themeRef.current
    if (resolvedNext === current) {
      setPreferenceState(next)
      return
    }
    runCircularThemeTransition({
      currentTheme: current,
      nextTheme: resolvedNext,
      trigger,
      animate: trigger !== undefined,
      applyDom: resolved => applyThemeDom(resolved, next),
      commitState: () => setPreferenceState(next),
    })
  }, [])

  const setTheme = useCallback(
    (next: ThemeMode, trigger?: ThemeTransitionTrigger) => {
      setPreference(next, trigger)
    },
    [setPreference],
  )

  const toggleTheme = useCallback((trigger?: ThemeTransitionTrigger) => {
    const current = themeRef.current
    const next: ThemeMode = current === 'dark' ? 'light' : 'dark'
    runCircularThemeTransition({
      currentTheme: current,
      nextTheme: next,
      trigger,
      animate: true,
      applyDom: resolved => applyThemeDom(resolved, next),
      commitState: () => setPreferenceState(next),
    })
  }, [])

  const setSurface = useCallback((next: SurfaceMaterial) => setSurfaceState(next), [])
  const setAccent = useCallback((next: AccentPalette) => setAccentState(next), [])

  return {
    theme,
    preference,
    surface,
    accent,
    setTheme,
    setPreference,
    toggleTheme,
    setSurface,
    setAccent,
  }
}
