import {useCallback, useEffect, useMemo, useRef, useState} from 'react'
import {
  runThemeTransition,
  type ResolvedTheme,
  type ThemePreference,
  type ThemeTransitionTrigger,
} from './theme-transition'
import {
  DEFAULT_THEME_PLUGIN_ID,
  applyAdoptedCustomCss,
  applyThemeLayoutToRoot,
  applyThemeTokensToRoot,
  compileThemeCss,
  getBuiltinThemes,
  loadCustomThemes,
  resolvePluginVariants,
  resolveSelectionForPlugin,
  resolveThemeLayout,
  resolveThemePlugin,
  sanitizeLayoutConfig,
  saveCustomThemes,
  serializeThemePlugin,
  validateThemePlugin,
  type ResolvedThemeLayout,
  type ThemeAccentVariant,
  type ThemeBubbleVariant,
  type ThemeLayoutConfig,
  type ThemePlugin,
  type ThemeSelection,
  type ThemeSurfaceVariant,
  type ThemeTokenMap,
} from '@/themes'

export type ThemeMode = ResolvedTheme
export type {
  ThemePreference,
  ThemeTransitionTrigger,
  ThemePlugin,
  ThemeSurfaceVariant,
  ThemeAccentVariant,
  ThemeBubbleVariant,
  ThemeLayoutConfig,
  ResolvedThemeLayout,
}
export type SurfaceMaterial = string
export type LightSurfaceMaterial = string
export type BubbleStyle = string
export type AccentPalette = string

export const THEME_KEY = 'webui-theme'
export const THEME_PLUGIN_KEY = 'webui-theme-plugin'
export const THEME_BOOT_TOKENS_KEY = 'webui-theme-boot-tokens'
export const THEME_META_COLOR_KEY = 'webui-theme-meta-color'
export const THEME_PLUGIN_PREFS_KEY = 'webui-theme-plugin-prefs-v1'
export const THEME_LAYOUT_OVERRIDES_KEY = 'webui-theme-layout-overrides-v1'
export const SURFACE_KEY = 'webui-surface'
export const LIGHT_SURFACE_KEY = 'webui-light-surface'
export const BUBBLE_STYLE_KEY = 'webui-bubble-style'
export const ACCENT_KEY = 'webui-accent'

type PluginPrefsMap = Record<string, Partial<ThemeSelection>>
type PluginLayoutOverridesMap = Record<string, ThemeLayoutConfig>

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

function readInitialPluginId(): string {
  try {
    const saved = localStorage.getItem(THEME_PLUGIN_KEY)
    if (saved && saved.trim()) return saved.trim()
  } catch {
    // Ignore storage errors.
  }
  return DEFAULT_THEME_PLUGIN_ID
}

function readPluginPrefs(): PluginPrefsMap {
  const out: PluginPrefsMap = {}
  try {
    const raw = localStorage.getItem(THEME_PLUGIN_PREFS_KEY)
    if (raw) {
      const parsed = JSON.parse(raw)
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
        Object.assign(out, parsed)
      }
    }
    // Preserve legacy standalone keys for the default Campfire plugin.
    const legacySurface = localStorage.getItem(SURFACE_KEY)
    const legacyLightSurface = localStorage.getItem(LIGHT_SURFACE_KEY)
    const legacyBubble = localStorage.getItem(BUBBLE_STYLE_KEY)
    const legacyAccent = localStorage.getItem(ACCENT_KEY)
    if (!out[DEFAULT_THEME_PLUGIN_ID]) out[DEFAULT_THEME_PLUGIN_ID] = {}
    if (legacySurface && !out[DEFAULT_THEME_PLUGIN_ID].surface) out[DEFAULT_THEME_PLUGIN_ID].surface = legacySurface
    if (legacyLightSurface && !out[DEFAULT_THEME_PLUGIN_ID].lightSurface) {
      out[DEFAULT_THEME_PLUGIN_ID].lightSurface = legacyLightSurface
    }
    if (legacyBubble && !out[DEFAULT_THEME_PLUGIN_ID].bubbleStyle) out[DEFAULT_THEME_PLUGIN_ID].bubbleStyle = legacyBubble
    if (legacyAccent && !out[DEFAULT_THEME_PLUGIN_ID].accent) out[DEFAULT_THEME_PLUGIN_ID].accent = legacyAccent
  } catch {
    // Ignore storage errors.
  }
  return out
}

function readLayoutOverrides(): PluginLayoutOverridesMap {
  const out: PluginLayoutOverridesMap = {}
  try {
    const raw = localStorage.getItem(THEME_LAYOUT_OVERRIDES_KEY)
    if (!raw) return out
    const parsed = JSON.parse(raw)
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
        const clean = sanitizeLayoutConfig(v)
        if (Object.keys(clean).length > 0) out[k] = clean
      }
    }
  } catch {
    // Ignore storage errors.
  }
  return out
}

function applyThemeDom(
  theme: ThemeMode,
  preference?: ThemePreference,
  metaColor?: {light: string; dark: string},
  tokensPair?: {light: ThemeTokenMap; dark: ThemeTokenMap},
): void {
  const root = document.documentElement
  root.classList.toggle('dark', theme === 'dark')
  if (preference) {
    root.setAttribute('data-theme-preference', preference)
  }
  if (tokensPair) {
    applyThemeTokensToRoot(theme === 'dark' ? tokensPair.dark : tokensPair.light)
  }
  const meta = document.querySelector('meta[name="theme-color"]')
  if (meta) {
    const color = theme === 'dark' ? (metaColor?.dark || '#0f1117') : (metaColor?.light || '#ffffff')
    meta.setAttribute('content', color)
  }
}

export type ThemeImportResult =
  | {ok: true; plugin: ThemePlugin; replaced: boolean}
  | {ok: false; reason: 'invalidJson' | 'invalidId' | 'missingTokens' | 'unsafeCss' | 'builtinConflict'}

export interface ThemeSystem {
  theme: ThemeMode
  preference: ThemePreference
  pluginId: string
  activePlugin: ThemePlugin
  plugins: ThemePlugin[]
  lightSurfaces: ThemeSurfaceVariant[]
  darkSurfaces: ThemeSurfaceVariant[]
  bubbleStyles: ThemeBubbleVariant[]
  accents: ThemeAccentVariant[]
  surface: SurfaceMaterial
  lightSurface: LightSurfaceMaterial
  bubbleStyle: BubbleStyle
  accent: AccentPalette
  layout: ResolvedThemeLayout
  hasLayoutOverride: boolean
  setTheme: (next: ThemeMode, trigger?: ThemeTransitionTrigger) => void
  setPreference: (next: ThemePreference, trigger?: ThemeTransitionTrigger) => void
  toggleTheme: (trigger?: ThemeTransitionTrigger) => void
  setPlugin: (id: string) => void
  setSurface: (next: SurfaceMaterial) => void
  setLightSurface: (next: LightSurfaceMaterial) => void
  setBubbleStyle: (next: BubbleStyle) => void
  setAccent: (next: AccentPalette) => void
  setLayoutOption: <K extends keyof ResolvedThemeLayout>(key: K, value: ResolvedThemeLayout[K]) => void
  resetLayout: () => void
  importPluginJson: (rawJson: string) => ThemeImportResult
  removeCustomPlugin: (id: string) => void
  exportActivePluginJson: () => string
}

export function useThemeSystem(persist = true): ThemeSystem {
  const builtinThemes = useMemo(() => getBuiltinThemes(), [])
  const [customThemes, setCustomThemes] = useState<ThemePlugin[]>(() => (persist ? loadCustomThemes() : []))
  const plugins = useMemo(() => [...builtinThemes, ...customThemes], [builtinThemes, customThemes])

  const [preference, setPreferenceState] = useState<ThemePreference>(readInitialPreference)
  const [systemTheme, setSystemTheme] = useState<ThemeMode>(readSystemTheme)
  const [pluginId, setPluginIdState] = useState<string>(readInitialPluginId)
  const [pluginPrefs, setPluginPrefs] = useState<PluginPrefsMap>(readPluginPrefs)
  const [layoutOverrides, setLayoutOverrides] = useState<PluginLayoutOverridesMap>(readLayoutOverrides)

  const activePlugin = useMemo(() => resolveThemePlugin(plugins, pluginId), [plugins, pluginId])
  const variants = useMemo(() => resolvePluginVariants(activePlugin), [activePlugin])
  const selection = useMemo(
    () => resolveSelectionForPlugin(activePlugin, pluginPrefs[activePlugin.id] || {}),
    [activePlugin, pluginPrefs],
  )
  const activeLayoutOverride = layoutOverrides[activePlugin.id]
  const defaultPluginLayout = useMemo(() => resolveThemeLayout(activePlugin), [activePlugin])
  const layout = useMemo(
    () => resolveThemeLayout(activePlugin, activeLayoutOverride),
    [activePlugin, activeLayoutOverride],
  )
  const hasLayoutOverride = useMemo(
    () =>
      (Object.keys(defaultPluginLayout) as Array<keyof ResolvedThemeLayout>).some(
        key => layout[key] !== defaultPluginLayout[key],
      ),
    [layout, defaultPluginLayout],
  )
  const compiled = useMemo(() => compileThemeCss(activePlugin, selection), [activePlugin, selection])

  const theme: ThemeMode = preference === 'system' ? systemTheme : preference
  const themeRef = useRef<ThemeMode>(theme)
  themeRef.current = theme
  const systemThemeRef = useRef<ThemeMode>(systemTheme)
  systemThemeRef.current = systemTheme
  const metaColorRef = useRef(activePlugin.metaThemeColor)
  metaColorRef.current = activePlugin.metaThemeColor
  const tokensPairRef = useRef({light: compiled.lightTokens, dark: compiled.darkTokens})
  tokensPairRef.current = {light: compiled.lightTokens, dark: compiled.darkTokens}

  useEffect(() => {
    const media = window.matchMedia?.('(prefers-color-scheme: dark)')
    if (!media) return
    const onChange = (event: MediaQueryListEvent) => {
      setSystemTheme(event.matches ? 'dark' : 'light')
    }
    media.addEventListener('change', onChange)
    return () => media.removeEventListener('change', onChange)
  }, [])

  // Apply light/dark class, CSSOM tokens, attributes, optional adoptedStyleSheets, and zero-FOUC boot cache
  useEffect(() => {
    const root = document.documentElement
    root.setAttribute('data-theme-plugin', activePlugin.id)
    root.setAttribute('data-surface', selection.surface)
    root.setAttribute('data-light-surface', selection.lightSurface)
    root.setAttribute('data-bubble-style', compiled.contrastMode)
    root.setAttribute('data-accent', selection.accent)

    applyThemeDom(theme, preference, activePlugin.metaThemeColor, {
      light: compiled.lightTokens,
      dark: compiled.darkTokens,
    })
    applyThemeLayoutToRoot(layout)
    applyAdoptedCustomCss(compiled.customCss)

    if (persist) {
      try {
        localStorage.setItem(THEME_KEY, preference)
        localStorage.setItem(THEME_PLUGIN_KEY, activePlugin.id)
        localStorage.setItem(
          THEME_BOOT_TOKENS_KEY,
          JSON.stringify({
            light: compiled.lightTokens,
            dark: compiled.darkTokens,
            contrastMode: compiled.contrastMode,
            layout,
          }),
        )
        localStorage.setItem(
          THEME_META_COLOR_KEY,
          JSON.stringify(activePlugin.metaThemeColor || {light: '#ffffff', dark: '#0f1117'}),
        )
        localStorage.setItem(THEME_PLUGIN_PREFS_KEY, JSON.stringify(pluginPrefs))
        localStorage.setItem(THEME_LAYOUT_OVERRIDES_KEY, JSON.stringify(layoutOverrides))
        if (activePlugin.id === DEFAULT_THEME_PLUGIN_ID) {
          localStorage.setItem(SURFACE_KEY, selection.surface)
          localStorage.setItem(LIGHT_SURFACE_KEY, selection.lightSurface)
          localStorage.setItem(BUBBLE_STYLE_KEY, selection.bubbleStyle)
          localStorage.setItem(ACCENT_KEY, selection.accent)
        }
      } catch {
        // Ignore storage errors.
      }
    }
  }, [theme, preference, activePlugin, selection, compiled, layout, pluginPrefs, layoutOverrides, persist])

  const setPreference = useCallback((next: ThemePreference, trigger?: ThemeTransitionTrigger) => {
    const resolvedNext: ThemeMode = next === 'system' ? systemThemeRef.current : next
    const current = themeRef.current
    if (resolvedNext === current) {
      setPreferenceState(next)
      return
    }
    runThemeTransition({
      currentTheme: current,
      nextTheme: resolvedNext,
      trigger,
      animate: trigger !== undefined,
      applyDom: resolved => applyThemeDom(resolved, next, metaColorRef.current, tokensPairRef.current),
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
    runThemeTransition({
      currentTheme: current,
      nextTheme: next,
      trigger,
      animate: true,
      applyDom: resolved => applyThemeDom(resolved, next, metaColorRef.current, tokensPairRef.current),
      commitState: () => setPreferenceState(next),
    })
  }, [])

  const setPlugin = useCallback((id: string) => {
    setPluginIdState(id)
  }, [])

  const updateCurrentPluginPref = useCallback(
    (patch: Partial<ThemeSelection>) => {
      setPluginPrefs(prev => ({
        ...prev,
        [activePlugin.id]: {
          ...(prev[activePlugin.id] || {}),
          ...patch,
        },
      }))
    },
    [activePlugin.id],
  )

  const setSurface = useCallback((next: SurfaceMaterial) => updateCurrentPluginPref({surface: next}), [updateCurrentPluginPref])
  const setLightSurface = useCallback((next: LightSurfaceMaterial) => updateCurrentPluginPref({lightSurface: next}), [updateCurrentPluginPref])
  const setBubbleStyle = useCallback((next: BubbleStyle) => updateCurrentPluginPref({bubbleStyle: next}), [updateCurrentPluginPref])
  const setAccent = useCallback((next: AccentPalette) => updateCurrentPluginPref({accent: next}), [updateCurrentPluginPref])

  const setLayoutOption = useCallback(
    <K extends keyof ResolvedThemeLayout>(key: K, value: ResolvedThemeLayout[K]) => {
      setLayoutOverrides(prev => {
        const current = {...(prev[activePlugin.id] || {})}
        if (defaultPluginLayout[key] === value) {
          delete current[key]
        } else {
          current[key] = value
        }
        const next = {...prev}
        if (Object.keys(current).length === 0) {
          delete next[activePlugin.id]
        } else {
          next[activePlugin.id] = current
        }
        return next
      })
    },
    [activePlugin.id, defaultPluginLayout],
  )

  const resetLayout = useCallback(() => {
    setLayoutOverrides(prev => {
      if (!(activePlugin.id in prev)) return prev
      const next = {...prev}
      delete next[activePlugin.id]
      return next
    })
  }, [activePlugin.id])

  const importPluginJson = useCallback(
    (rawJson: string): ThemeImportResult => {
      let parsed: unknown
      try {
        parsed = JSON.parse(rawJson)
      } catch {
        return {ok: false, reason: 'invalidJson'}
      }
      const checked = validateThemePlugin(parsed)
      if (!checked.ok) return checked
      if (builtinThemes.some(t => t.id === checked.plugin.id)) {
        return {ok: false, reason: 'builtinConflict'}
      }
      let replaced = false
      setCustomThemes(prev => {
        replaced = prev.some(t => t.id === checked.plugin.id)
        const next = replaced
          ? prev.map(t => (t.id === checked.plugin.id ? checked.plugin : t))
          : [...prev, checked.plugin]
        if (persist) saveCustomThemes(next)
        return next
      })
      setPluginIdState(checked.plugin.id)
      return {ok: true, plugin: checked.plugin, replaced}
    },
    [builtinThemes, persist],
  )

  const removeCustomPlugin = useCallback(
    (id: string) => {
      setCustomThemes(prev => {
        const next = prev.filter(t => t.id !== id)
        if (persist) saveCustomThemes(next)
        return next
      })
      setPluginIdState(curr => (curr === id ? DEFAULT_THEME_PLUGIN_ID : curr))
    },
    [persist],
  )

  const exportActivePluginJson = useCallback(
    () => serializeThemePlugin(activePlugin, layout),
    [activePlugin, layout],
  )

  return {
    theme,
    preference,
    pluginId: activePlugin.id,
    activePlugin,
    plugins,
    lightSurfaces: variants.lightSurfaces,
    darkSurfaces: variants.darkSurfaces,
    bubbleStyles: variants.bubbleStyles,
    accents: variants.accents,
    surface: selection.surface,
    lightSurface: selection.lightSurface,
    bubbleStyle: selection.bubbleStyle,
    accent: selection.accent,
    layout,
    hasLayoutOverride,
    setTheme,
    setPreference,
    toggleTheme,
    setPlugin,
    setSurface,
    setLightSurface,
    setBubbleStyle,
    setAccent,
    setLayoutOption,
    resetLayout,
    importPluginJson,
    removeCustomPlugin,
    exportActivePluginJson,
  }
}
