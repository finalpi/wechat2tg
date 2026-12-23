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
export type ThemeBubbleShape = 'tail' | 'pointer' | 'rounded' | 'sharp'
export type ThemeRadiusStyle = 'default' | 'sharp' | 'soft' | 'round' | 'pill'
export type ThemeComposerStyle = 'floating' | 'bar' | 'panel' | 'card'
export type ThemeAvatarShape = 'circle' | 'rounded' | 'square'
export type ThemeAvatarPosition = 'bottom' | 'top'
export type ThemeChromeStyle = 'flat' | 'frosted'
export type ThemeUnreadStyle = 'pill' | 'dot'
export type ThemeContactHeaderStyle = 'titled' | 'compact'
export type ThemeContactItemStyle = 'card' | 'compact' | 'minimal'
export type ThemeContactFilterStyle = 'tabs' | 'pills' | 'hidden'
export type ThemeMessageLayout = 'split' | 'stream'
export type ThemeAvatarVisibility = 'both' | 'incoming' | 'none'
export type ThemePanelVisibility = 'show' | 'hide'
export type ThemeTimestampStyle = 'inline' | 'outside' | 'hover'
export type ThemeDayDividerStyle = 'line' | 'pill' | 'plain'
export type ThemeChatWallpaper = 'none' | 'dots' | 'grid' | 'pattern' | 'aurora'

/**
 * Complete declarative layout blueprint for a theme plugin.
 * Every UI region (frame, navigation, contacts header/list/filters, chat wallpaper,
 * header, day dividers, message layout, avatars, bubble tails/pointers, timestamps,
 * and message composer) is controllable by plugins and mix-and-matchable live.
 */
export interface ThemeLayoutConfig {
  navigation?: ThemeNavLayout
  sidebarPosition?: ThemeSidebarPosition
  frameStyle?: ThemeFrameStyle
  railStyle?: ThemeRailStyle
  headerStyle?: ThemeHeaderStyle
  timelineWidth?: ThemeTimelineWidth
  density?: ThemeDensity
  bubbleShape?: ThemeBubbleShape
  radiusStyle?: ThemeRadiusStyle
  composerStyle?: ThemeComposerStyle
  avatarShape?: ThemeAvatarShape
  avatarPosition?: ThemeAvatarPosition
  chrome?: ThemeChromeStyle
  unreadStyle?: ThemeUnreadStyle
  contactHeaderStyle?: ThemeContactHeaderStyle
  contactItemStyle?: ThemeContactItemStyle
  contactFilterStyle?: ThemeContactFilterStyle
  messageLayout?: ThemeMessageLayout
  avatarVisibility?: ThemeAvatarVisibility
  navVisibility?: ThemePanelVisibility
  sidebarVisibility?: ThemePanelVisibility
  headerVisibility?: ThemePanelVisibility
  timestampStyle?: ThemeTimestampStyle
  dayDividerStyle?: ThemeDayDividerStyle
  chatWallpaper?: ThemeChatWallpaper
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
  radiusStyle: 'default',
  composerStyle: 'floating',
  avatarShape: 'circle',
  avatarPosition: 'bottom',
  chrome: 'flat',
  unreadStyle: 'pill',
  contactHeaderStyle: 'titled',
  contactItemStyle: 'card',
  contactFilterStyle: 'tabs',
  messageLayout: 'split',
  avatarVisibility: 'both',
  navVisibility: 'show',
  sidebarVisibility: 'show',
  headerVisibility: 'show',
  timestampStyle: 'inline',
  dayDividerStyle: 'line',
  chatWallpaper: 'none',
}

export interface ThemePlugin {
  /** Optional schema version for exported/imported JSON theme packs. */
  schemaVersion?: number
  /** Unique lowercase slug (`^[a-z0-9][a-z0-9_-]{0,47}$`), e.g. `classic`, `wechat`, `telegram`. */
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
