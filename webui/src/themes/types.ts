export interface LocalizedText {
  zh: string
  en: string
}

/**
 * Semantic CSS custom properties supported by WebUI theme plugins.
 * Keys must start with `--` (e.g. `--cf-bg-canvas`, `--cf-accent`, `--radius`).
 */
export type ThemeTokenMap = Record<string, string>

export type ThemeNavLayout = 'rail' | 'sidebar'
export type ThemeRailStyle = 'neutral' | 'tinted'
export type ThemeHeaderStyle = 'floating' | 'bar'
export type ThemeTimelineWidth = 'full' | 'centered'
export type ThemeDensity = 'compact' | 'comfortable' | 'spacious'
export type ThemeBubbleShape = 'tail' | 'rounded' | 'sharp'
export type ThemeComposerStyle = 'floating' | 'docked'
export type ThemeAvatarShape = 'circle' | 'rounded'
export type ThemeChromeStyle = 'flat' | 'frosted'
export type ThemeUnreadStyle = 'pill' | 'dot'

/**
 * Declarative structural layout configuration for a WebUI theme plugin.
 * Every field is optional and falls back to `DEFAULT_THEME_LAYOUT`.
 */
export interface ThemeLayoutConfig {
  /** 3-column icon rail (`rail`) vs 2-column macOS Messages sidebar (`sidebar`). */
  navigation?: ThemeNavLayout
  /** Neutral sidebar-matched rail (`neutral`) vs tinted/dark high-contrast rail (`tinted`). */
  railStyle?: ThemeRailStyle
  /** Campfire floating solid room pill (`floating`) vs classic full-width top IM bar (`bar`). */
  headerStyle?: ThemeHeaderStyle
  /** Full-width message stream (`full`) vs centered reading column (`centered`). */
  timelineWidth?: ThemeTimelineWidth
  /** Conversation list & message spacing density. */
  density?: ThemeDensity
  /** Sculptural curved tail (`tail`), clean rounded (`rounded`), or crisp 8px desktop (`sharp`). */
  bubbleShape?: ThemeBubbleShape
  /** Floating pill capsule (`floating`) vs flush full-width bottom bar (`docked`). */
  composerStyle?: ThemeComposerStyle
  /** Circular (`circle`) vs squircle-rounded (`rounded`) avatars. */
  avatarShape?: ThemeAvatarShape
  /** Crisp solid surfaces (`flat`) vs translucent frosted glass + ambient backdrop (`frosted`). */
  chrome?: ThemeChromeStyle
  /** Numbered badge pill (`pill`) vs clean Apple-style accent dot (`dot`). */
  unreadStyle?: ThemeUnreadStyle
}

export type ResolvedThemeLayout = Required<ThemeLayoutConfig>

export const DEFAULT_THEME_LAYOUT: ResolvedThemeLayout = {
  navigation: 'rail',
  railStyle: 'neutral',
  headerStyle: 'floating',
  timelineWidth: 'full',
  density: 'comfortable',
  bubbleShape: 'tail',
  composerStyle: 'floating',
  avatarShape: 'circle',
  chrome: 'flat',
  unreadStyle: 'pill',
}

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
  /** Stable lowercase slug, e.g. `campfire`, `apple`, `workbench`, `frosted`, `telegram`, `wechat`. */
  id: string
  /** Sort order in the theme picker (lower appears first). */
  order?: number
  version?: string
  author?: string
  name: LocalizedText
  description: LocalizedText
  preview: ThemePreviewPalette
  /** Declarative structural layout configuration for this theme. */
  layout?: ThemeLayoutConfig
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
   * Applied via Constructable Stylesheets (`adoptedStyleSheets`) under strict CSP.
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
