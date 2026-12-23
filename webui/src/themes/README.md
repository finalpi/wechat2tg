# WebUI Theme Plugins

WebUI themes are modular, self-contained plugins. You can add a new theme in **two ways**:

## 1. Built-in Theme Plugin (1 File, Auto-Discovered)

Create a new file under `webui/src/themes/builtin/<your-id>.ts`:

```ts
import {DEFAULT_BUBBLE_STYLES} from '../presets'
import {defineThemePlugin} from '../types'

export default defineThemePlugin({
  id: 'nord',
  order: 10,
  version: '1.0.0',
  author: 'your-name',
  name: {zh: 'Nord 极光', en: 'Nord Frost'},
  description: {
    zh: '冷静的北欧蓝灰配色',
    en: 'Arctic, north-bluish color palette.',
  },
  preview: {
    canvasLight: '#eceff4',
    canvasDark: '#2e3440',
    accent: '#5e81ac',
  },
  tokens: {
    light: {
      '--cf-bg-canvas': '#eceff4',
      '--cf-bg-rail': '#e5e9f0',
      '--cf-bg-elevated': '#ffffff',
      '--cf-message-bg': '#e5e9f0',
      '--cf-message-bg-hover': '#d8dee9',
      '--cf-text-primary': '#2e3440',
      '--cf-text-muted': '#4c566a',
      '--cf-border': '#d8dee9',
      '--cf-accent': '#5e81ac',
      '--primary-foreground': '#eceff4',
    },
    dark: {
      '--cf-bg-canvas': '#2e3440',
      '--cf-bg-rail': '#272c36',
      '--cf-bg-elevated': '#3b4252',
      '--cf-message-bg': '#3b4252',
      '--cf-message-bg-hover': '#434c5e',
      '--cf-text-primary': '#eceff4',
      '--cf-text-muted': '#aeb7c6',
      '--cf-border': '#434c5e',
      '--cf-accent': '#88c0d0',
      '--primary-foreground': '#2e3440',
    },
  },
  bubbleStyles: DEFAULT_BUBBLE_STYLES,
})
```

No registration boilerplate is required — `webui/src/themes/registry.ts` automatically discovers every `builtin/*.ts` module via Vite `import.meta.glob`.

## 2. Runtime JSON Theme Pack (No Rebuild Needed)

Click **Export JSON** in WebUI's **Appearance & Palette** dialog to download any built-in theme as a `.json` template, adjust colors or tokens, and click **Import JSON** to install and activate it live in your browser.

## Core Semantic Tokens

| Token | Role |
| --- | --- |
| `--cf-bg-canvas` | Main chat timeline canvas background |
| `--cf-bg-rail` | Sidebar / conversation list background |
| `--cf-bg-elevated` | Cards, dialogs, popovers |
| `--cf-message-bg` / `--cf-message-bg-hover` | Neutral surface & hover fill |
| `--cf-text-primary` / `--cf-text-muted` | Primary & secondary text colors |
| `--cf-border` / `--cf-border-subtle` | Structural borders & dividers |
| `--cf-accent` / `--primary-foreground` | Accent color & contrasting foreground |
| `--cf-bubble-in-bg` / `--cf-bubble-in-fg` / `--cf-bubble-in-border` / `--cf-bubble-in-meta` | Incoming chat bubble |
| `--cf-bubble-out-bg` / `--cf-bubble-out-fg` / `--cf-bubble-out-border` / `--cf-bubble-out-meta` | Outgoing chat bubble |
| `--cf-selection-bg` / `--cf-selection-top` / `--cf-selection-bottom` / `--cf-selection-fg` | Selected chat row highlight |
| `--radius` | Base border radius |

Optional scoped rules can be added via `customCss` using `[data-theme-plugin="<id>"]` selectors.
