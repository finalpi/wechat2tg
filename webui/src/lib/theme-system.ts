import {useCallback, useEffect, useState} from 'react'

export type ThemeMode = 'light' | 'dark'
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

function readInitialTheme(): ThemeMode {
  const saved = localStorage.getItem(THEME_KEY)
  if (saved === 'dark' || saved === 'light') return saved
  return window.matchMedia?.('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
}

function readInitialSurface(): SurfaceMaterial {
  const saved = localStorage.getItem(SURFACE_KEY) as SurfaceMaterial | null
  return SURFACE_OPTIONS.some(o => o.id === saved) ? saved! : 'carbon'
}

function readInitialAccent(): AccentPalette {
  const saved = localStorage.getItem(ACCENT_KEY) as AccentPalette | null
  return ACCENT_OPTIONS.some(o => o.id === saved) ? saved! : 'emerald'
}

export interface ThemeSystem {
  theme: ThemeMode
  surface: SurfaceMaterial
  accent: AccentPalette
  setTheme: (next: ThemeMode) => void
  toggleTheme: () => void
  setSurface: (next: SurfaceMaterial) => void
  setAccent: (next: AccentPalette) => void
}

export function useThemeSystem(persist = true): ThemeSystem {
  const [theme, setThemeState] = useState<ThemeMode>(readInitialTheme)
  const [surface, setSurfaceState] = useState<SurfaceMaterial>(readInitialSurface)
  const [accent, setAccentState] = useState<AccentPalette>(readInitialAccent)

  useEffect(() => {
    const root = document.documentElement
    root.classList.toggle('dark', theme === 'dark')
    const meta = document.querySelector('meta[name="theme-color"]')
    if (meta) {
      meta.setAttribute('content', theme === 'dark' ? '#0f1117' : '#ffffff')
    }
    if (persist) localStorage.setItem(THEME_KEY, theme)
  }, [theme, persist])

  useEffect(() => {
    document.documentElement.setAttribute('data-surface', surface)
    if (persist) localStorage.setItem(SURFACE_KEY, surface)
  }, [surface, persist])

  useEffect(() => {
    document.documentElement.setAttribute('data-accent', accent)
    if (persist) localStorage.setItem(ACCENT_KEY, accent)
  }, [accent, persist])

  const setTheme = useCallback((next: ThemeMode) => setThemeState(next), [])
  const toggleTheme = useCallback(() => setThemeState(prev => (prev === 'dark' ? 'light' : 'dark')), [])
  const setSurface = useCallback((next: SurfaceMaterial) => setSurfaceState(next), [])
  const setAccent = useCallback((next: AccentPalette) => setAccentState(next), [])

  return {theme, surface, accent, setTheme, toggleTheme, setSurface, setAccent}
}
