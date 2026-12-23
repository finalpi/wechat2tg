export interface LocalizedText {
  zh: string
  en: string
}

/**
 * Semantic CSS custom properties supported by WebUI theme plugins.
 * Keys must start with `--` (e.g. `--cf-bg-canvas`, `--cf-accent`, `--radius`).
 */
export type ThemeTokenMap = Record<string, string>

export interface ThemeSurfaceVariant {
  id: string
  label: LocalizedText
  hint?: LocalizedText
  /** CSS color expression used for the swatch dot in the picker. */
  swatch: string
  tokens: ThemeTokenMap
}

export interface ThemeAccentVariant {
  id: string
  label: LocalizedText
  /** CSS color expression used for the accent swatch dot. */
  swatch: string
  light: ThemeTokenMap
  dark: ThemeTokenMap
}

export interface ThemeBubbleVariant {
  id: string
  label: LocalizedText
  hint?: LocalizedText
  /**
   * Set to `'solid'` when outgoing bubbles use a solid accent fill so nested
   * quotes and inline code automatically switch to high-contrast foregrounds.
   */
  contrastMode?: 'tint' | 'solid' | 'minimal'
  light: ThemeTokenMap
  dark: ThemeTokenMap
}

export interface ThemePreviewPalette {
  canvasLight: string
  canvasDark: string
  accent: string
  bubbleInLight?: string
  bubbleOutLight?: string
  bubbleInDark?: string
  bubbleOutDark?: string
}

export interface ThemePluginDefaults {
  surface?: string
  lightSurface?: string
  bubbleStyle?: string
  accent?: string
}

/**
 * Self-contained WebUI theme plugin contract.
 *
 * Developers can add a new built-in theme by dropping a single file under
 * `webui/src/themes/builtin/<id>.ts` exporting `defineThemePlugin({...})`,
 * or distribute a `.json` file matching this shape for runtime import in WebUI.
 */
export interface ThemePlugin {
  /** Schema version (currently 1). */
  schemaVersion?: 1
  /** Stable lowercase slug, e.g. `campfire`, `telegram`, `wechat`, `catppuccin`. */
  id: string
  /** Sort order in the theme picker (lower appears first). */
  order?: number
  version?: string
  author?: string
  name: LocalizedText
  description: LocalizedText
  preview: ThemePreviewPalette
  /** Base semantic CSS variables for light & dark modes. */
  tokens: {
    light: ThemeTokenMap
    dark: ThemeTokenMap
  }
  /** Optional browser `<meta name="theme-color">` values. */
  metaThemeColor?: {
    light: string
    dark: string
  }
  /** Optional selectable surface material variants. */
  surfaces?: {
    light?: ThemeSurfaceVariant[]
    dark?: ThemeSurfaceVariant[]
  }
  /** Optional selectable accent color palettes (defaults to shared accents if omitted). */
  accents?: ThemeAccentVariant[]
  /** Optional selectable chat bubble styles (defaults to shared styles if omitted). */
  bubbleStyles?: ThemeBubbleVariant[]
  /** Default variant IDs when switching to this theme. */
  defaults?: ThemePluginDefaults
  /**
   * Optional scoped CSS rules applied only while this plugin is active.
   * Use `[data-theme-plugin="<id>"]` selectors or `:root` overrides.
   */
  customCss?: string
  /** Runtime metadata populated by the registry (`builtin` vs user-imported `custom`). */
  source?: 'builtin' | 'custom'
}

export interface ThemeSelection {
  surface: string
  lightSurface: string
  bubbleStyle: string
  accent: string
}

/** Identity helper providing full TypeScript autocomplete for theme plugin authors. */
export function defineThemePlugin(plugin: ThemePlugin): ThemePlugin {
  return {
    schemaVersion: 1,
    ...plugin,
  }
}
