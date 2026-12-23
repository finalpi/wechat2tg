# WebUI Theme & Layout Plugin System

All WebUI themes and layout presets live as self-contained plugins under `webui/src/themes/builtin/` and are auto-discovered at build time via `import.meta.glob('./builtin/*.ts', { eager: true })`. Users can also import or export runtime `.theme.json` packs directly from the Theme Palette dialog.

All tokens and layout switches apply via **CSP-safe CSSOM** (`document.documentElement.style.setProperty`) + `data-layout-*` HTML attributes (zero inline `<style>` tags required).

## Adding a Built-in Theme Plugin

1. Create a new file `webui/src/themes/builtin/<your-id>.ts`.
2. Export a `defineThemePlugin({ ... })` object as `export default`.
3. Rebuild WebUI — no registration file edits required.

```ts
import {defineThemePlugin} from '../types'

export default defineThemePlugin({
  id: 'nordic-mist',
  order: 20,
  version: '1.0.0',
  author: 'your-name',
  name: {zh: '北欧薄雾', en: 'Nordic Mist'},
  description: {
    zh: '柔和冷灰蓝配色 + 悬浮圆角卡片框架与精简联系人列表。',
    en: 'Cool muted slate palette with floating card frame and compact contacts.',
  },
  preview: {
    canvasLight: '#eceff4',
    canvasDark: '#2e3440',
    accent: '#5e81ac',
  },
  layout: {
    navigation: 'top',
    sidebarPosition: 'left',
    frameStyle: 'floating',
    headerStyle: 'bar',
    contactItemStyle: 'compact',
    contactFilterStyle: 'pills',
    messageLayout: 'split',
    avatarVisibility: 'incoming',
    timestampStyle: 'inline',
    bubbleShape: 'rounded',
    composerStyle: 'floating',
    avatarShape: 'rounded',
    chrome: 'flat',
    density: 'comfortable',
    unreadStyle: 'pill',
  },
  tokens: {
    light: {
      '--cf-bg-canvas': '#eceff4',
      '--cf-bg-rail': '#e5e9f0',
      '--cf-bg-elevated': '#ffffff',
      '--cf-text-primary': '#2e3440',
      '--cf-text-muted': '#4c566a',
      '--cf-border': '#d8dee9',
      '--cf-accent': '#5e81ac',
      '--primary-foreground': '#ffffff',
    },
    dark: {
      '--cf-bg-canvas': '#2e3440',
      '--cf-bg-rail': '#272c36',
      '--cf-bg-elevated': '#3b4252',
      '--cf-text-primary': '#eceff4',
      '--cf-text-muted': '#d8dee9',
      '--cf-border': '#434c5e',
      '--cf-accent': '#88c0d0',
      '--primary-foreground': '#2e3440',
    },
  },
})
```

## Declarative `layout` Properties

Every plugin can reshape all major UI areas:

| Category | Property | Values |
|---|---|---|
| Frame & Nav | `navigation` | `'rail'` (3-col icon rail) \| `'sidebar'` (2-col merged sidebar) \| `'top'` (top nav bar) |
| Frame & Nav | `sidebarPosition` | `'left'` \| `'right'` |
| Frame & Nav | `frameStyle` | `'edge'` (edge-to-edge) \| `'floating'` (independent rounded cards) |
| Frame & Nav | `railStyle` | `'neutral'` \| `'tinted'` |
| Frame & Nav | `chrome` | `'flat'` \| `'frosted'` (backdrop blur + optional `--cf-ambient-bg`) |
| Contacts | `contactHeaderStyle` | `'titled'` (centered title + search) \| `'compact'` (search + create inline) |
| Contacts | `contactItemStyle` | `'card'` (rich multi-line) \| `'compact'` (single-line + accent bar) \| `'minimal'` (ultra-clean) |
| Contacts | `contactFilterStyle` | `'tabs'` \| `'pills'` \| `'hidden'` |
| Contacts | `unreadStyle` | `'pill'` (count badge) \| `'dot'` (minimal dot) |
| Contacts | `avatarShape` | `'circle'` \| `'rounded'` (8px) \| `'square'` (4px) |
| Chat & Messages | `headerStyle` | `'floating'` (pill) \| `'bar'` (classic full bar) \| `'minimal'` (slim bar) |
| Chat & Messages | `composerStyle` | `'floating'` (pill) \| `'bar'` (flush send bar) \| `'panel'` (multi-line panel) \| `'card'` (elevated card) |
| Chat & Messages | `bubbleShape` | `'tail'` (curved bottom tail) \| `'pointer'` (top-side triangle pointer) \| `'rounded'` \| `'sharp'` |
| Chat & Messages | `messageLayout` | `'split'` (left/right) \| `'stream'` (unified left-aligned stream) |
| Chat & Messages | `avatarVisibility` | `'both'` \| `'incoming'` (hide own avatar) \| `'none'` |
| Chat & Messages | `avatarPosition` | `'bottom'` \| `'top'` |
| Chat & Messages | `timestampStyle` | `'inline'` \| `'outside'` \| `'hover'` |
| Chat & Messages | `dayDividerStyle` | `'line'` \| `'pill'` \| `'plain'` |
| Chat & Messages | `chatWallpaper` | `'none'` \| `'dots'` \| `'pattern'` \| `'aurora'` |
| Chat & Messages | `timelineWidth` | `'full'` \| `'centered'` (820px reading column) |
| Global | `density` | `'compact'` \| `'comfortable'` \| `'spacious'` |

## Runtime JSON Theme Packs

Open the Theme Palette dialog and click **Export** to download any active theme (including your current layout mix-and-match) as `<id>.theme.json`, edit `id`, `name`, `layout`, and `tokens`, then click **Import** to activate it immediately.
