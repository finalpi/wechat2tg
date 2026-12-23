export interface LocalizedText {
  zh: string
  en: string
}

export type ThemeTokenMap = Record<string, string>

export interface ThemeSurfaceVariant {
  id: string
  label: LocalizedText
  hint?: LocalizedText
  swatch: string
  tokens: ThemeTokenMap
}

export interface ThemeAccentVariant {
  id: string
  label: LocalizedText
  swatch: string
  light: ThemeTokenMap
  dark: ThemeTokenMap
}

export interface ThemeBubbleVariant {
  id: string
  label: LocalizedText
  hint?: LocalizedText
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

export type ThemeNavLayout = 'rail' | 'sidebar' | 'top'
export type ThemeSidebarPosition = 'left' | 'right'
export type ThemeFrameStyle = 'edge' | 'floating'
export type ThemeRailStyle = 'neutral' | 'tinted'
export type ThemeHeaderStyle = 'floating' | 'bar' | 'minimal'
export type ThemeTimelineWidth = 'full' | 'centered'
export type ThemeDensity = 'compact' | 'comfortable' | 'spacious'
export type ThemeBubbleShape = 'tail' | 'rounded' | 'sharp'
export type ThemeComposerStyle = 'floating' | 'docked' | 'card'
export type ThemeAvatarShape = 'circle' | 'rounded'
export type ThemeChromeStyle = 'flat' | 'frosted'
export type ThemeUnreadStyle = 'pill' | 'dot'
export type ThemeContactItemStyle = 'card' | 'compact' | 'minimal'
export type ThemeContactFilterStyle = 'tabs' | 'pills' | 'hidden'
export type ThemeMessageLayout = 'split' | 'stream'
export type ThemeAvatarVisibility = 'both' | 'incoming' | 'none'
export type ThemeTimestampStyle = 'inline' | 'outside' | 'hover'

/**
 * Full declarative layout blueprint for a theme plugin.
 * Every major UI region (frame, navigation, contacts list, chat stage, messages,
 * avatars, timestamps, header, composer, chrome) is controllable by plugins and
 * mix-and-matchable at runtime.
 */
export interface ThemeLayoutConfig {
  /** Desktop navigation architecture: 3-col icon rail, 2-col sidebar footer, or top bar. */
  navigation?: ThemeNavLayout
  /** Side of the workspace where the contacts sidebar sits on desktop. */
  sidebarPosition?: ThemeSidebarPosition
  /** Workspace framing: flush edge-to-edge panes vs independent floating rounded cards. */
  frameStyle?: ThemeFrameStyle
  /** Icon rail treatment (used when navigation === 'rail'). */
  railStyle?: ThemeRailStyle
  /** Chat header style: floating title pill, classic full-width bar, or slim minimal bar. */
  headerStyle?: ThemeHeaderStyle
  /** Message timeline reading column width: fluid full width or centered 820px. */
  timelineWidth?: ThemeTimelineWidth
  /** Information density across contact rows, timeline spacing, and bubble padding. */
  density?: ThemeDensity
  /** Chat bubble geometry: curved corner tail, tailless rounded pill, or crisp square corners. */
  bubbleShape?: ThemeBubbleShape
  /** Bottom composer framing: floating pill, flush docked bar, or elevated card. */
  composerStyle?: ThemeComposerStyle
  /** Avatar geometry across contacts, headers, and message rails. */
  avatarShape?: ThemeAvatarShape
  /** Surface material treatment: solid flat panels vs frosted glass backdrop. */
  chrome?: ThemeChromeStyle
  /** Unread indicator treatment in the contact list: numbered pill vs minimal dot. */
  unreadStyle?: ThemeUnreadStyle
  /** Contact row presentation: rich card, compact single-line with accent bar, or minimal list. */
  contactItemStyle?: ThemeContactItemStyle
  /** Contact category filter bar style: underline tabs, rounded pills, or hidden. */
  contactFilterStyle?: ThemeContactFilterStyle
  /** Chat message alignment: classic left/right split vs unified left-aligned stream. */
  messageLayout?: ThemeMessageLayout
  /** Which message avatars are shown in the chat timeline. */
  avatarVisibility?: ThemeAvatarVisibility
  /** Message timestamp placement: inline inside bubble, outside beside bubble, or on hover. */
  timestampStyle?: ThemeTimestampStyle
}

export type ResolvedThemeLayout = Required<ThemeLayoutConfig>

export const DEFAULT_THEME_LAYOUT: ResolvedThemeLayout = {
  navigation: 'rail',
  sidebarPosition: 'left',
  frameStyle: 'edge',
  railStyle: 'neutral',
  headerStyle: 'floating',
  timelineWidth: 'full',
  density: 'comfortable',
  bubbleShape: 'tail',
  composerStyle: 'floating',
  avatarShape: 'circle',
  chrome: 'flat',
  unreadStyle: 'pill',
  contactItemStyle: 'card',
  contactFilterStyle: 'tabs',
  messageLayout: 'split',
  avatarVisibility: 'both',
  timestampStyle: 'inline',
}

export interface ThemePlugin {
  /** Optional schema version for exported/imported JSON theme packs. */
  schemaVersion?: number
  /** Unique lowercase slug (`^[a-z0-9][a-z0-9_-]{0,47}$`), e.g. `classic`, `minimal`, `frosted`. */
  id: string
  /** Optional sort order for built-in themes (lower shows first). */
  order?: number
  version?: string
  author?: string
  name: LocalizedText
  description: LocalizedText
  preview: ThemePreviewPalette
  /** Optional structural layout preset activated automatically with this theme. */
  layout?: ThemeLayoutConfig
  /** Browser address-bar `<meta name="theme-color">` values. */
  metaThemeColor?: {
    light: string
    dark: string
  }
  /** Base semantic CSS custom properties (`--cf-*`, `--radius`, `--primary-foreground`, etc.). */
  tokens: {
    light: ThemeTokenMap
    dark: ThemeTokenMap
  }
  /** Optional canvas/surface material choices exposed in the theme palette. */
  surfaces?: {
    light?: ThemeSurfaceVariant[]
    dark?: ThemeSurfaceVariant[]
  }
  /** Optional accent color choices (falls back to built-in default accents if omitted). */
  accents?: ThemeAccentVariant[]
  /** Optional outgoing bubble contrast styles (falls back to built-in defaults if omitted). */
  bubbleStyles?: ThemeBubbleVariant[]
  /** Default variant IDs selected when activating this theme for the first time. */
  defaults?: {
    lightSurface?: string
    surface?: string
    accent?: string
    bubbleStyle?: string
  }
  /** Optional sanitized CSS rules scoped to `[data-theme-plugin="<id>"]`. */
  customCss?: string
  /** Internal origin marker populated by the theme registry. */
  source?: 'builtin' | 'custom'
}

export interface ThemeSelection {
  lightSurface: string
  surface: string
  accent: string
  bubbleStyle: string
}

/** Identity helper for authoring type-checked built-in theme plugins. */
export function defineThemePlugin(plugin: ThemePlugin): ThemePlugin {
  return plugin
}
