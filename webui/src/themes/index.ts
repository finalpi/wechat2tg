export {defineThemePlugin} from './types'
export type {
  LocalizedText,
  ThemeAccentVariant,
  ThemeBubbleVariant,
  ThemePlugin,
  ThemePluginDefaults,
  ThemePreviewPalette,
  ThemeSelection,
  ThemeSurfaceVariant,
  ThemeTokenMap,
} from './types'
export {
  DEFAULT_ACCENTS,
  DEFAULT_BUBBLE_STYLES,
  DEFAULT_DARK_SURFACES,
  DEFAULT_LIGHT_SURFACES,
} from './presets'
export {
  THEME_STYLE_ELEMENT_ID,
  applyAdoptedCustomCss,
  applyThemeStyleTag,
  applyThemeTokensToRoot,
  compileThemeCss,
  resolvePluginVariants,
  resolveSelectionForPlugin,
  serializeThemePlugin,
  validateThemePlugin,
  type CompiledThemeResult,
  type ThemeValidationResult,
} from './compiler'
export {
  CUSTOM_THEMES_STORAGE_KEY,
  DEFAULT_THEME_PLUGIN_ID,
  getBuiltinThemes,
  loadCustomThemes,
  resolveThemePlugin,
  saveCustomThemes,
} from './registry'
