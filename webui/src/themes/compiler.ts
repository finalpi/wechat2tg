import {DEFAULT_ACCENTS, DEFAULT_BUBBLE_STYLES} from './presets'
import {
  DEFAULT_THEME_LAYOUT,
  type LocalizedText,
  type ResolvedThemeLayout,
  type ThemeAccentVariant,
  type ThemeBubbleVariant,
  type ThemeLayoutConfig,
  type ThemePlugin,
  type ThemeSelection,
  type ThemeSurfaceVariant,
  type ThemeTokenMap,
} from './types'

export const THEME_STYLE_ELEMENT_ID = 'wx-theme-plugin-style'

const PLUGIN_ID_RE = /^[a-z0-9][a-z0-9_-]{0,47}$/
const CSS_VAR_KEY_RE = /^--[a-zA-Z0-9_-]{1,64}$/
const UNSAFE_CSS_VALUE_RE = /(?:<\/style|@import|expression\s*\(|javascript:|behavior\s*:|-moz-binding)/i

const LAYOUT_ENUMS = {
  navigation: ['rail', 'sidebar', 'top'] as const,
  sidebarPosition: ['left', 'right'] as const,
  frameStyle: ['edge', 'floating'] as const,
  railStyle: ['neutral', 'tinted'] as const,
  headerStyle: ['floating', 'bar', 'minimal'] as const,
  timelineWidth: ['full', 'centered'] as const,
  density: ['compact', 'comfortable', 'spacious'] as const,
  bubbleShape: ['tail', 'pointer', 'rounded', 'sharp'] as const,
  radiusStyle: ['default', 'sharp', 'soft', 'round', 'pill'] as const,
  composerStyle: ['floating', 'bar', 'panel', 'card'] as const,
  avatarShape: ['circle', 'rounded', 'square'] as const,
  avatarPosition: ['bottom', 'top'] as const,
  chrome: ['flat', 'frosted'] as const,
  unreadStyle: ['pill', 'dot'] as const,
  contactHeaderStyle: ['titled', 'compact'] as const,
  contactItemStyle: ['card', 'compact', 'minimal'] as const,
  contactFilterStyle: ['tabs', 'pills', 'hidden'] as const,
  messageLayout: ['split', 'stream'] as const,
  avatarVisibility: ['both', 'incoming', 'none'] as const,
  navVisibility: ['show', 'hide'] as const,
  sidebarVisibility: ['show', 'hide'] as const,
  headerVisibility: ['show', 'hide'] as const,
  timestampStyle: ['inline', 'outside', 'hover'] as const,
  dayDividerStyle: ['line', 'pill', 'plain'] as const,
  chatWallpaper: ['none', 'dots', 'grid', 'pattern', 'aurora'] as const,
}

export function sanitizeCssValue(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > 360) return null
  if (trimmed.includes(';') || trimmed.includes('{') || trimmed.includes('}')) return null
  if (UNSAFE_CSS_VALUE_RE.test(trimmed)) return null
  return trimmed
}

export function sanitizeTokenMap(raw: unknown): ThemeTokenMap {
  const out: ThemeTokenMap = {}
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return out
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
    if (!CSS_VAR_KEY_RE.test(k)) continue
    const clean = sanitizeCssValue(v)
    if (clean !== null) out[k] = clean
  }
  return out
}

export function sanitizeCustomCss(raw: unknown): string | undefined {
  if (typeof raw !== 'string') return undefined
  const trimmed = raw.trim()
  if (!trimmed) return undefined
  if (trimmed.length > 16_000) return undefined
  if (UNSAFE_CSS_VALUE_RE.test(trimmed)) return undefined
  return trimmed
}

export function sanitizeLayoutConfig(raw: unknown): ThemeLayoutConfig {
  const out: ThemeLayoutConfig = {}
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return out
  const rec = raw as Record<string, unknown>
  const pick = <K extends keyof typeof LAYOUT_ENUMS>(key: K) => {
    let val = rec[key]
    // Smoothly migrate legacy 'docked' composerStyle -> 'bar'
    if (key === 'composerStyle' && val === 'docked') val = 'bar'
    if (typeof val === 'string' && (LAYOUT_ENUMS[key] as readonly string[]).includes(val)) {
      ;(out as Record<string, string>)[key] = val
    }
  }
  ;(Object.keys(LAYOUT_ENUMS) as Array<keyof typeof LAYOUT_ENUMS>).forEach(pick)
  return out
}

export function resolveThemeLayout(
  plugin: ThemePlugin,
  overrides?: ThemeLayoutConfig,
): ResolvedThemeLayout {
  return {
    ...DEFAULT_THEME_LAYOUT,
    ...(plugin.layout ? sanitizeLayoutConfig(plugin.layout) : {}),
    ...(overrides ? sanitizeLayoutConfig(overrides) : {}),
  }
}

export function applyThemeLayoutToRoot(layout: ResolvedThemeLayout): void {
  if (typeof document === 'undefined') return
  const root = document.documentElement
  root.setAttribute('data-layout-nav', layout.navigation)
  root.setAttribute('data-layout-sidebar-pos', layout.sidebarPosition)
  root.setAttribute('data-layout-frame', layout.frameStyle)
  root.setAttribute('data-layout-rail', layout.railStyle)
  root.setAttribute('data-layout-header', layout.headerStyle)
  root.setAttribute('data-layout-timeline', layout.timelineWidth)
  root.setAttribute('data-layout-density', layout.density)
  root.setAttribute('data-layout-bubble', layout.bubbleShape)
  root.setAttribute('data-layout-radius', layout.radiusStyle)
  root.setAttribute('data-layout-composer', layout.composerStyle)
  root.setAttribute('data-layout-avatar', layout.avatarShape)
  root.setAttribute('data-layout-avatar-pos', layout.avatarPosition)
  root.setAttribute('data-layout-chrome', layout.chrome)
  root.setAttribute('data-layout-unread', layout.unreadStyle)
  root.setAttribute('data-layout-contact-header', layout.contactHeaderStyle)
  root.setAttribute('data-layout-contact-item', layout.contactItemStyle)
  root.setAttribute('data-layout-contact-filter', layout.contactFilterStyle)
  root.setAttribute('data-layout-message', layout.messageLayout)
  root.setAttribute('data-layout-avatar-vis', layout.avatarVisibility)
  root.setAttribute('data-layout-nav-vis', layout.navVisibility)
  root.setAttribute('data-layout-sidebar-vis', layout.sidebarVisibility)
  root.setAttribute('data-layout-header-vis', layout.headerVisibility)
  root.setAttribute('data-layout-timestamp', layout.timestampStyle)
  root.setAttribute('data-layout-divider', layout.dayDividerStyle)
  root.setAttribute('data-layout-wallpaper', layout.chatWallpaper)
}

function formatBlock(selector: string, tokens: ThemeTokenMap): string {
  const lines = Object.entries(tokens)
    .filter(([k, v]) => CSS_VAR_KEY_RE.test(k) && sanitizeCssValue(v) !== null)
    .map(([k, v]) => `  ${k}: ${v.trim()};`)
  if (!lines.length) return ''
  return `${selector} {\n${lines.join('\n')}\n}`
}

export function resolvePluginVariants(plugin: ThemePlugin): {
  lightSurfaces: ThemeSurfaceVariant[]
  darkSurfaces: ThemeSurfaceVariant[]
  accents: ThemeAccentVariant[]
  bubbleStyles: ThemeBubbleVariant[]
} {
  return {
    lightSurfaces: plugin.surfaces?.light ?? [],
    darkSurfaces: plugin.surfaces?.dark ?? [],
    accents: plugin.accents ?? DEFAULT_ACCENTS,
    bubbleStyles: plugin.bubbleStyles ?? DEFAULT_BUBBLE_STYLES,
  }
}

export function resolveSelectionForPlugin(
  plugin: ThemePlugin,
  desired: Partial<ThemeSelection>,
): ThemeSelection {
  const {lightSurfaces, darkSurfaces, accents, bubbleStyles} = resolvePluginVariants(plugin)

  const pick = <T extends {id: string}>(list: T[], preferred?: string, fallback?: string): string => {
    if (!list.length) return ''
    if (preferred && list.some(item => item.id === preferred)) return preferred
    if (fallback && list.some(item => item.id === fallback)) return fallback
    return list[0].id
  }

  return {
    lightSurface: pick(lightSurfaces, desired.lightSurface, plugin.defaults?.lightSurface),
    surface: pick(darkSurfaces, desired.surface, plugin.defaults?.surface),
    accent: pick(accents, desired.accent, plugin.defaults?.accent),
    bubbleStyle: pick(bubbleStyles, desired.bubbleStyle, plugin.defaults?.bubbleStyle),
  }
}

export interface CompiledThemeResult {
  lightTokens: ThemeTokenMap
  darkTokens: ThemeTokenMap
  contrastMode: 'tint' | 'solid' | 'minimal'
  customCss: string
  css: string
}

/**
 * Resolves the active theme plugin + variant selections into clean light/dark
 * CSS custom property maps, contrast mode, and optional scoped customCss.
 */
export function compileThemeCss(plugin: ThemePlugin, selection: ThemeSelection): CompiledThemeResult {
  const {lightSurfaces, darkSurfaces, accents, bubbleStyles} = resolvePluginVariants(plugin)

  const lightSurface = lightSurfaces.find(s => s.id === selection.lightSurface)
  const darkSurface = darkSurfaces.find(s => s.id === selection.surface)
  const accent = accents.find(a => a.id === selection.accent)
  const bubble = bubbleStyles.find(b => b.id === selection.bubbleStyle)

  const lightTokens = sanitizeTokenMap({
    ...plugin.tokens.light,
    ...(lightSurface?.tokens || {}),
    ...(accent?.light || {}),
    ...(bubble?.light || {}),
  })

  const darkTokens = sanitizeTokenMap({
    ...plugin.tokens.dark,
    ...(darkSurface?.tokens || {}),
    ...(accent?.dark || {}),
    ...(bubble?.dark || {}),
  })

  const customCss = sanitizeCustomCss(plugin.customCss) || ''

  const blocks = [
    formatBlock(`:root:not(.dark)[data-theme-plugin="${plugin.id}"]`, lightTokens),
    formatBlock(`:root.dark[data-theme-plugin="${plugin.id}"]`, darkTokens),
  ].filter(Boolean)
  if (customCss) blocks.push(customCss)

  return {
    lightTokens,
    darkTokens,
    contrastMode:
      bubble?.contrastMode ??
      (selection.bubbleStyle === 'solid' ? 'solid' : selection.bubbleStyle === 'minimal' ? 'minimal' : 'tint'),
    customCss,
    css: blocks.join('\n\n'),
  }
}

/**
 * Applies semantic CSS custom properties directly onto `document.documentElement.style`
 * via CSSOM (`setProperty` / `removeProperty`). Works under strict `style-src 'self'` CSP
 * without needing `'unsafe-inline'` or `<style>` tags.
 */
const PRESERVED_ROOT_PREFIXES = ['--workspace-', '--mini-app-', '--tg-']

export function applyThemeTokensToRoot(tokens: ThemeTokenMap): void {
  if (typeof document === 'undefined') return
  const style = document.documentElement.style
  const nextKeys = new Set(Object.keys(tokens))

  const toRemove: string[] = []
  for (let i = 0; i < style.length; i++) {
    const prop = style.item(i)
    if (
      prop.startsWith('--') &&
      !nextKeys.has(prop) &&
      !PRESERVED_ROOT_PREFIXES.some(prefix => prop.startsWith(prefix))
    ) {
      toRemove.push(prop)
    }
  }
  for (const prop of toRemove) {
    style.removeProperty(prop)
  }

  for (const [key, val] of Object.entries(tokens)) {
    if (!CSS_VAR_KEY_RE.test(key)) continue
    const clean = sanitizeCssValue(val)
    if (clean !== null) style.setProperty(key, clean)
  }
}

let adoptedPluginSheet: CSSStyleSheet | null = null

/**
 * Applies optional scoped `customCss` via Constructable Stylesheets (`adoptedStyleSheets`),
 * which is CSP-safe under `style-src 'self'` in modern browsers.
 */
export function applyAdoptedCustomCss(css: string): void {
  if (typeof document === 'undefined') return
  document.getElementById(THEME_STYLE_ELEMENT_ID)?.remove()

  if (typeof CSSStyleSheet === 'undefined' || !('adoptedStyleSheets' in document)) return
  try {
    if (!css.trim()) {
      if (adoptedPluginSheet) {
        document.adoptedStyleSheets = document.adoptedStyleSheets.filter(s => s !== adoptedPluginSheet)
        adoptedPluginSheet.replaceSync('')
      }
      return
    }
    if (!adoptedPluginSheet) {
      adoptedPluginSheet = new CSSStyleSheet()
    }
    adoptedPluginSheet.replaceSync(css)
    if (!document.adoptedStyleSheets.includes(adoptedPluginSheet)) {
      document.adoptedStyleSheets = [...document.adoptedStyleSheets, adoptedPluginSheet]
    }
  } catch {
    // Ignore in environments without full Constructable Stylesheets support.
  }
}

/** @deprecated Prefer `applyThemeTokensToRoot` + `applyAdoptedCustomCss` (CSP-safe under `style-src 'self'`). */
export function applyThemeStyleTag(css: string): void {
  applyAdoptedCustomCss(css)
}

function parseLocalized(raw: unknown, fallback: string): LocalizedText {
  if (typeof raw === 'string' && raw.trim()) {
    const s = raw.trim().slice(0, 80)
    return {zh: s, en: s}
  }
  if (raw && typeof raw === 'object' && !Array.isArray(raw)) {
    const rec = raw as Record<string, unknown>
    const zh = typeof rec.zh === 'string' && rec.zh.trim() ? rec.zh.trim().slice(0, 80) : ''
    const en = typeof rec.en === 'string' && rec.en.trim() ? rec.en.trim().slice(0, 80) : ''
    if (zh || en) return {zh: zh || en, en: en || zh}
  }
  return {zh: fallback, en: fallback}
}

function parseSurfaceList(raw: unknown): ThemeSurfaceVariant[] | undefined {
  if (!Array.isArray(raw)) return undefined
  const out: ThemeSurfaceVariant[] = []
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue
    const rec = item as Record<string, unknown>
    const id = typeof rec.id === 'string' ? rec.id.trim().toLowerCase() : ''
    if (!PLUGIN_ID_RE.test(id)) continue
    const tokens = sanitizeTokenMap(rec.tokens)
    const swatch = sanitizeCssValue(rec.swatch) || tokens['--cf-bg-canvas'] || '#888888'
    out.push({
      id,
      label: parseLocalized(rec.label, id),
      ...(rec.hint ? {hint: parseLocalized(rec.hint, '')} : {}),
      swatch,
      tokens,
    })
  }
  return out
}

function parseAccentList(raw: unknown): ThemeAccentVariant[] | undefined {
  if (!Array.isArray(raw)) return undefined
  const out: ThemeAccentVariant[] = []
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue
    const rec = item as Record<string, unknown>
    const id = typeof rec.id === 'string' ? rec.id.trim().toLowerCase() : ''
    if (!PLUGIN_ID_RE.test(id)) continue
    const light = sanitizeTokenMap(rec.light)
    const dark = sanitizeTokenMap(rec.dark)
    const swatch = sanitizeCssValue(rec.swatch) || light['--cf-accent'] || dark['--cf-accent'] || '#22c55e'
    out.push({id, label: parseLocalized(rec.label, id), swatch, light, dark})
  }
  return out.length ? out : undefined
}

function parseBubbleList(raw: unknown): ThemeBubbleVariant[] | undefined {
  if (!Array.isArray(raw)) return undefined
  const out: ThemeBubbleVariant[] = []
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue
    const rec = item as Record<string, unknown>
    const id = typeof rec.id === 'string' ? rec.id.trim().toLowerCase() : ''
    if (!PLUGIN_ID_RE.test(id)) continue
    const cm = rec.contrastMode
    const contrastMode = cm === 'solid' || cm === 'minimal' || cm === 'tint' ? cm : undefined
    out.push({
      id,
      label: parseLocalized(rec.label, id),
      ...(rec.hint ? {hint: parseLocalized(rec.hint, '')} : {}),
      ...(contrastMode ? {contrastMode} : {}),
      light: sanitizeTokenMap(rec.light),
      dark: sanitizeTokenMap(rec.dark),
    })
  }
  return out.length ? out : undefined
}

export type ThemeValidationResult =
  | {ok: true; plugin: ThemePlugin}
  | {ok: false; reason: 'invalidJson' | 'invalidId' | 'missingTokens' | 'unsafeCss'}

/**
 * Validates and sanitizes an untrusted JSON theme plugin before installing it.
 */
export function validateThemePlugin(raw: unknown): ThemeValidationResult {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    return {ok: false, reason: 'invalidJson'}
  }
  const obj = raw as Record<string, unknown>
  const id = typeof obj.id === 'string' ? obj.id.trim().toLowerCase() : ''
  if (!PLUGIN_ID_RE.test(id)) {
    return {ok: false, reason: 'invalidId'}
  }
  const tokensObj = obj.tokens && typeof obj.tokens === 'object' ? (obj.tokens as Record<string, unknown>) : null
  const light = sanitizeTokenMap(tokensObj?.light)
  const dark = sanitizeTokenMap(tokensObj?.dark)
  if (!Object.keys(light).length && !Object.keys(dark).length) {
    return {ok: false, reason: 'missingTokens'}
  }

  if (typeof obj.customCss === 'string' && obj.customCss.trim() && !sanitizeCustomCss(obj.customCss)) {
    return {ok: false, reason: 'unsafeCss'}
  }

  const previewObj = obj.preview && typeof obj.preview === 'object' ? (obj.preview as Record<string, unknown>) : {}
  const surfacesObj = obj.surfaces && typeof obj.surfaces === 'object' ? (obj.surfaces as Record<string, unknown>) : undefined
  const metaObj = obj.metaThemeColor && typeof obj.metaThemeColor === 'object' ? (obj.metaThemeColor as Record<string, unknown>) : undefined
  const defaultsObj = obj.defaults && typeof obj.defaults === 'object' ? (obj.defaults as Record<string, unknown>) : undefined
  const layout = sanitizeLayoutConfig(obj.layout)

  const plugin: ThemePlugin = {
    schemaVersion: 1,
    id,
    version: typeof obj.version === 'string' ? obj.version.trim().slice(0, 24) : '1.0.0',
    ...(typeof obj.author === 'string' && obj.author.trim() ? {author: obj.author.trim().slice(0, 48)} : {}),
    name: parseLocalized(obj.name, id),
    description: parseLocalized(obj.description, ''),
    preview: {
      canvasLight: sanitizeCssValue(previewObj.canvasLight) || light['--cf-bg-canvas'] || '#ffffff',
      canvasDark: sanitizeCssValue(previewObj.canvasDark) || dark['--cf-bg-canvas'] || '#12141a',
      accent: sanitizeCssValue(previewObj.accent) || light['--cf-accent'] || dark['--cf-accent'] || '#22c55e',
      ...(sanitizeCssValue(previewObj.bubbleInLight) ? {bubbleInLight: sanitizeCssValue(previewObj.bubbleInLight)!} : {}),
      ...(sanitizeCssValue(previewObj.bubbleOutLight) ? {bubbleOutLight: sanitizeCssValue(previewObj.bubbleOutLight)!} : {}),
      ...(sanitizeCssValue(previewObj.bubbleInDark) ? {bubbleInDark: sanitizeCssValue(previewObj.bubbleInDark)!} : {}),
      ...(sanitizeCssValue(previewObj.bubbleOutDark) ? {bubbleOutDark: sanitizeCssValue(previewObj.bubbleOutDark)!} : {}),
    },
    ...(Object.keys(layout).length ? {layout} : {}),
    tokens: {light, dark},
    ...(metaObj
      ? {
          metaThemeColor: {
            light: sanitizeCssValue(metaObj.light) || '#ffffff',
            dark: sanitizeCssValue(metaObj.dark) || '#0f1117',
          },
        }
      : {}),
    ...(surfacesObj
      ? {
          surfaces: {
            ...(parseSurfaceList(surfacesObj.light) ? {light: parseSurfaceList(surfacesObj.light)} : {}),
            ...(parseSurfaceList(surfacesObj.dark) ? {dark: parseSurfaceList(surfacesObj.dark)} : {}),
          },
        }
      : {}),
    ...(parseAccentList(obj.accents) ? {accents: parseAccentList(obj.accents)} : {}),
    ...(parseBubbleList(obj.bubbleStyles) ? {bubbleStyles: parseBubbleList(obj.bubbleStyles)} : {}),
    ...(defaultsObj
      ? {
          defaults: {
            ...(typeof defaultsObj.surface === 'string' ? {surface: defaultsObj.surface.trim()} : {}),
            ...(typeof defaultsObj.lightSurface === 'string' ? {lightSurface: defaultsObj.lightSurface.trim()} : {}),
            ...(typeof defaultsObj.bubbleStyle === 'string' ? {bubbleStyle: defaultsObj.bubbleStyle.trim()} : {}),
            ...(typeof defaultsObj.accent === 'string' ? {accent: defaultsObj.accent.trim()} : {}),
          },
        }
      : {}),
    ...(sanitizeCustomCss(obj.customCss) ? {customCss: sanitizeCustomCss(obj.customCss)} : {}),
    source: 'custom',
  }

  return {ok: true, plugin}
}

export function serializeThemePlugin(plugin: ThemePlugin, effectiveLayout?: ResolvedThemeLayout): string {
  const {source, order, ...exportable} = plugin
  void source
  void order
  return JSON.stringify(
    {
      schemaVersion: 1,
      ...exportable,
      ...(effectiveLayout ? {layout: effectiveLayout} : {}),
    },
    null,
    2,
  )
}
