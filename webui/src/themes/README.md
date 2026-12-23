# WebUI Theme & Layout Plugins

WebUI themes are self-contained plugins covering **both visual tokens AND structural layouts** (navigation rail vs 2-column sidebar, floating pill vs full-width header bar, centered vs full timeline, bubble tails/shapes, floating vs docked composer, frosted glass chrome, avatar shapes, and density).

## 1. Built-in Plugin (1 File, Auto-Discovered)

Drop a single `.ts` file in `webui/src/themes/builtin/<id>.ts`:

```ts
import {defineThemePlugin} from '../types'

export default defineThemePlugin({
  id: 'my-theme',
  order: 20,
  version: '1.0.0',
  author: 'your-name',
  name: {zh: '我的主题', en: 'My Theme'},
  description: {zh: '自定义布局与配色', en: 'Custom layout & palette'},
  preview: {canvasLight: '#ffffff', canvasDark: '#14161a', accent: '#007aff'},
  layout: {
    navigation: 'sidebar',    // 'rail' (3-col) | 'sidebar' (2-col macOS)
    railStyle: 'neutral',     // 'neutral' | 'tinted'
    headerStyle: 'bar',       // 'floating' | 'bar'
    timelineWidth: 'centered',// 'full' | 'centered'
    density: 'comfortable',   // 'compact' | 'comfortable' | 'spacious'
    bubbleShape: 'tail',      // 'tail' | 'rounded' | 'sharp'
    composerStyle: 'floating',// 'floating' | 'docked'
    avatarShape: 'circle',    // 'circle' | 'rounded'
    chrome: 'frosted',        // 'flat' | 'frosted'
    unreadStyle: 'dot',       // 'pill' | 'dot'
  },
  tokens: {
    light: { '--cf-bg-canvas': '#ffffff', '--cf-accent': '#007aff' },
    dark: { '--cf-bg-canvas': '#1c1c1e', '--cf-accent': '#0a84ff' },
  },
})
```

`webui/src/themes/registry.ts` automatically discovers all `builtin/*.ts` modules via Vite `import.meta.glob` — no wiring edits required.

## 2. Runtime JSON Theme Pack (No Rebuild Needed)

Click **Export** inside WebUI's **Theme Plugins & Palette** dialog to export the active theme (including your current layout mix-and-match!) as a `.theme.json` file, edit tokens or `layout` fields, and click **Import** to activate immediately.

All CSS tokens are applied via CSP-safe CSSOM (`document.documentElement.style.setProperty`) and layout attributes (`data-layout-*`) under strict `style-src 'self'`.
