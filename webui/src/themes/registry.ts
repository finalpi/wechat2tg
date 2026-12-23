import {validateThemePlugin} from './compiler'
import type {ThemePlugin} from './types'

export const CUSTOM_THEMES_STORAGE_KEY = 'webui-custom-themes-v1'
export const DEFAULT_THEME_PLUGIN_ID = 'campfire'
const MAX_CUSTOM_THEMES = 24

type BuiltinModule = {default?: ThemePlugin}

const builtinModules = import.meta.glob<BuiltinModule>('./builtin/*.ts', {eager: true})

const BUILTIN_THEMES: ThemePlugin[] = Object.values(builtinModules)
  .map(mod => mod.default)
  .filter((plugin): plugin is ThemePlugin => Boolean(plugin && plugin.id))
  .map(plugin => ({...plugin, source: 'builtin' as const}))
  .sort((a, b) => (a.order ?? 100) - (b.order ?? 100) || a.id.localeCompare(b.id))

export function getBuiltinThemes(): ThemePlugin[] {
  return BUILTIN_THEMES
}

export function loadCustomThemes(): ThemePlugin[] {
  if (typeof window === 'undefined' || !window.localStorage) return []
  try {
    const raw = window.localStorage.getItem(CUSTOM_THEMES_STORAGE_KEY)
    if (!raw) return []
    const parsed = JSON.parse(raw)
    if (!Array.isArray(parsed)) return []
    const builtinIds = new Set(BUILTIN_THEMES.map(t => t.id))
    const seen = new Set<string>()
    const out: ThemePlugin[] = []
    for (const item of parsed) {
      const checked = validateThemePlugin(item)
      if (!checked.ok) continue
      if (builtinIds.has(checked.plugin.id) || seen.has(checked.plugin.id)) continue
      seen.add(checked.plugin.id)
      out.push(checked.plugin)
      if (out.length >= MAX_CUSTOM_THEMES) break
    }
    return out
  } catch {
    return []
  }
}

export function saveCustomThemes(themes: ThemePlugin[]): void {
  if (typeof window === 'undefined' || !window.localStorage) return
  try {
    const stripped = themes.slice(0, MAX_CUSTOM_THEMES).map(({source, order, ...rest}) => {
      void source
      void order
      return rest
    })
    window.localStorage.setItem(CUSTOM_THEMES_STORAGE_KEY, JSON.stringify(stripped))
  } catch {
    // Ignore quota / privacy mode errors.
  }
}

export function resolveThemePlugin(allPlugins: ThemePlugin[], id: string): ThemePlugin {
  return (
    allPlugins.find(p => p.id === id) ||
    allPlugins.find(p => p.id === DEFAULT_THEME_PLUGIN_ID) ||
    allPlugins[0]
  )
}
