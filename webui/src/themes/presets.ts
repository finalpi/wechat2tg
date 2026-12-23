import type {ThemeAccentVariant, ThemeBubbleVariant, ThemeSurfaceVariant} from './types'

export const DEFAULT_LIGHT_SURFACES: ThemeSurfaceVariant[] = [
  {
    id: 'paper',
    label: {zh: '纯白 Paper', en: 'Paper'},
    hint: {zh: '纯粹亮白画布', en: 'Pure crisp white'},
    swatch: '#ffffff',
    tokens: {
      '--cf-bg-canvas': '#ffffff',
      '--cf-bg-rail': '#ffffff',
      '--cf-bg-elevated': '#ffffff',
      '--cf-message-bg': 'oklch(0.957 0.005 85)',
      '--cf-message-bg-hover': 'oklch(0.935 0.006 85)',
      '--cf-border': 'oklch(0.905 0.005 85)',
      '--cf-border-subtle': 'oklch(0.94 0.004 85)',
      '--cf-bubble-in-bg': 'oklch(0.957 0.005 85)',
      '--cf-bubble-in-bg-hover': 'oklch(0.935 0.006 85)',
      '--cf-bubble-in-border': 'transparent',
    },
  },
  {
    id: 'cream',
    label: {zh: '暖纸 Cream', en: 'Cream'},
    hint: {zh: '护眼温润米白', en: 'Warm editorial paper'},
    swatch: 'oklch(0.976 0.015 82)',
    tokens: {
      '--cf-bg-canvas': 'oklch(0.984 0.011 82)',
      '--cf-bg-rail': 'oklch(0.968 0.014 82)',
      '--cf-bg-elevated': 'oklch(0.996 0.005 82)',
      '--cf-message-bg': 'oklch(0.946 0.014 82)',
      '--cf-message-bg-hover': 'oklch(0.922 0.017 82)',
      '--cf-border': 'oklch(0.895 0.014 82)',
      '--cf-border-subtle': 'oklch(0.935 0.011 82)',
      '--cf-bubble-in-bg': 'oklch(0.997 0.004 82)',
      '--cf-bubble-in-bg-hover': 'oklch(0.975 0.009 82)',
      '--cf-bubble-in-border': 'oklch(0.905 0.014 82)',
    },
  },
  {
    id: 'mist',
    label: {zh: '雾蓝 Mist', en: 'Mist'},
    hint: {zh: '清透微冷蓝白', en: 'Airy cool mist'},
    swatch: 'oklch(0.962 0.014 242)',
    tokens: {
      '--cf-bg-canvas': 'oklch(0.974 0.009 242)',
      '--cf-bg-rail': '#ffffff',
      '--cf-bg-elevated': '#ffffff',
      '--cf-message-bg': 'oklch(0.944 0.011 242)',
      '--cf-message-bg-hover': 'oklch(0.92 0.014 242)',
      '--cf-border': 'oklch(0.898 0.01 242)',
      '--cf-border-subtle': 'oklch(0.936 0.008 242)',
      '--cf-bubble-in-bg': '#ffffff',
      '--cf-bubble-in-bg-hover': 'oklch(0.985 0.004 242)',
      '--cf-bubble-in-border': 'oklch(0.908 0.01 242)',
    },
  },
  {
    id: 'sage',
    label: {zh: '青瓷 Sage', en: 'Sage'},
    hint: {zh: '淡雅柔绿底色', en: 'Serene soft celadon'},
    swatch: 'oklch(0.962 0.019 155)',
    tokens: {
      '--cf-bg-canvas': 'oklch(0.974 0.013 155)',
      '--cf-bg-rail': 'oklch(0.993 0.005 155)',
      '--cf-bg-elevated': '#ffffff',
      '--cf-message-bg': 'oklch(0.944 0.014 155)',
      '--cf-message-bg-hover': 'oklch(0.92 0.018 155)',
      '--cf-border': 'oklch(0.896 0.014 155)',
      '--cf-border-subtle': 'oklch(0.935 0.011 155)',
      '--cf-bubble-in-bg': '#ffffff',
      '--cf-bubble-in-bg-hover': 'oklch(0.985 0.006 155)',
      '--cf-bubble-in-border': 'oklch(0.904 0.014 155)',
    },
  },
  {
    id: 'stone',
    label: {zh: '浅石 Stone', en: 'Stone'},
    hint: {zh: '浅灰高分层', en: 'Calm layered stone'},
    swatch: 'oklch(0.935 0.007 80)',
    tokens: {
      '--cf-bg-canvas': 'oklch(0.954 0.005 80)',
      '--cf-bg-rail': '#ffffff',
      '--cf-bg-elevated': '#ffffff',
      '--cf-message-bg': 'oklch(0.922 0.006 80)',
      '--cf-message-bg-hover': 'oklch(0.896 0.007 80)',
      '--cf-border': 'oklch(0.885 0.006 80)',
      '--cf-border-subtle': 'oklch(0.925 0.005 80)',
      '--cf-bubble-in-bg': '#ffffff',
      '--cf-bubble-in-bg-hover': 'oklch(0.982 0.003 80)',
      '--cf-bubble-in-border': 'oklch(0.895 0.006 80)',
    },
  },
]

export const DEFAULT_DARK_SURFACES: ThemeSurfaceVariant[] = [
  {
    id: 'carbon',
    label: {zh: '炭黑 Carbon', en: 'Carbon'},
    hint: {zh: '默认微蓝灰', en: 'Default cool tint'},
    swatch: 'oklch(0.184 0.009 248)',
    tokens: {
      '--tint-h': '248',
      '--tint-c': '0.009',
      '--cf-bg-canvas': 'oklch(0.152 var(--tint-c) var(--tint-h))',
      '--cf-bg-rail': 'oklch(0.184 var(--tint-c) var(--tint-h))',
      '--cf-bg-elevated': 'oklch(0.202 var(--tint-c) var(--tint-h))',
    },
  },
  {
    id: 'onyx',
    label: {zh: '曜石 Onyx', en: 'Onyx'},
    hint: {zh: '高对比深黑', en: 'High-contrast deep dark'},
    swatch: 'oklch(0.154 0.004 260)',
    tokens: {
      '--tint-h': '260',
      '--tint-c': '0.004',
      '--cf-bg-canvas': 'oklch(0.12 var(--tint-c) var(--tint-h))',
      '--cf-bg-rail': 'oklch(0.154 var(--tint-c) var(--tint-h))',
      '--cf-bg-elevated': 'oklch(0.172 var(--tint-c) var(--tint-h))',
    },
  },
  {
    id: 'slate',
    label: {zh: '岩板 Slate', en: 'Slate'},
    hint: {zh: '冷静蓝灰', en: 'Cool slate gray'},
    swatch: 'oklch(0.2 0.016 232)',
    tokens: {
      '--tint-h': '232',
      '--tint-c': '0.016',
      '--cf-bg-canvas': 'oklch(0.168 var(--tint-c) var(--tint-h))',
      '--cf-bg-rail': 'oklch(0.2 var(--tint-c) var(--tint-h))',
      '--cf-bg-elevated': 'oklch(0.218 var(--tint-c) var(--tint-h))',
    },
  },
  {
    id: 'midnight',
    label: {zh: '午夜 Midnight', en: 'Midnight'},
    hint: {zh: '深邃夜蓝', en: 'Deep midnight blue'},
    swatch: 'oklch(0.178 0.022 256)',
    tokens: {
      '--tint-h': '256',
      '--tint-c': '0.022',
      '--cf-bg-canvas': 'oklch(0.146 var(--tint-c) var(--tint-h))',
      '--cf-bg-rail': 'oklch(0.178 var(--tint-c) var(--tint-h))',
      '--cf-bg-elevated': 'oklch(0.196 var(--tint-c) var(--tint-h))',
    },
  },
  {
    id: 'graphite',
    label: {zh: '暖石墨 Graphite', en: 'Graphite'},
    hint: {zh: '柔和暖调', en: 'Soft warm graphite'},
    swatch: 'oklch(0.19 0.008 65)',
    tokens: {
      '--tint-h': '65',
      '--tint-c': '0.008',
      '--cf-bg-canvas': 'oklch(0.158 var(--tint-c) var(--tint-h))',
      '--cf-bg-rail': 'oklch(0.19 var(--tint-c) var(--tint-h))',
      '--cf-bg-elevated': 'oklch(0.208 var(--tint-c) var(--tint-h))',
    },
  },
]

export const DEFAULT_ACCENTS: ThemeAccentVariant[] = [
  {
    id: 'emerald',
    label: {zh: '翡翠绿', en: 'Emerald'},
    swatch: 'oklch(0.6 0.145 152)',
    light: {
      '--cf-accent': 'oklch(0.54 0.145 152)',
      '--primary-foreground': 'oklch(0.985 0.004 152)',
    },
    dark: {
      '--cf-accent': 'oklch(0.67 0.145 154)',
      '--primary-foreground': 'oklch(0.14 0.01 154)',
    },
  },
  {
    id: 'sky',
    label: {zh: '星际蓝', en: 'Sky'},
    swatch: 'oklch(0.6 0.155 245)',
    light: {
      '--cf-accent': 'oklch(0.54 0.155 245)',
      '--primary-foreground': 'oklch(0.985 0.004 245)',
    },
    dark: {
      '--cf-accent': 'oklch(0.68 0.15 248)',
      '--primary-foreground': 'oklch(0.14 0.01 248)',
    },
  },
  {
    id: 'indigo',
    label: {zh: '靛紫', en: 'Indigo'},
    swatch: 'oklch(0.6 0.17 274)',
    light: {
      '--cf-accent': 'oklch(0.53 0.17 274)',
      '--primary-foreground': 'oklch(0.985 0.004 274)',
    },
    dark: {
      '--cf-accent': 'oklch(0.69 0.155 274)',
      '--primary-foreground': 'oklch(0.14 0.01 274)',
    },
  },
  {
    id: 'amber',
    label: {zh: '琥珀', en: 'Amber'},
    swatch: 'oklch(0.68 0.15 68)',
    light: {
      '--cf-accent': 'oklch(0.6 0.15 68)',
      '--primary-foreground': 'oklch(0.16 0.01 68)',
    },
    dark: {
      '--cf-accent': 'oklch(0.75 0.145 72)',
      '--primary-foreground': 'oklch(0.15 0.01 72)',
    },
  },
  {
    id: 'rose',
    label: {zh: '珊瑚红', en: 'Rose'},
    swatch: 'oklch(0.62 0.175 14)',
    light: {
      '--cf-accent': 'oklch(0.56 0.18 14)',
      '--primary-foreground': 'oklch(0.985 0.004 14)',
    },
    dark: {
      '--cf-accent': 'oklch(0.69 0.165 14)',
      '--primary-foreground': 'oklch(0.15 0.01 14)',
    },
  },
  {
    id: 'cyan',
    label: {zh: '青碧', en: 'Cyan'},
    swatch: 'oklch(0.62 0.125 204)',
    light: {
      '--cf-accent': 'oklch(0.55 0.125 204)',
      '--primary-foreground': 'oklch(0.985 0.004 204)',
    },
    dark: {
      '--cf-accent': 'oklch(0.7 0.125 204)',
      '--primary-foreground': 'oklch(0.14 0.01 204)',
    },
  },
]

export const DEFAULT_BUBBLE_STYLES: ThemeBubbleVariant[] = [
  {
    id: 'tint',
    label: {zh: '柔彩', en: 'Soft Tint'},
    hint: {zh: '低饱和浅染，清透耐看', en: 'Subtle accent wash'},
    contrastMode: 'tint',
    light: {},
    dark: {},
  },
  {
    id: 'solid',
    label: {zh: '鲜明', en: 'Solid'},
    hint: {zh: '实色强调，一眼区分', en: 'Vivid solid accent'},
    contrastMode: 'solid',
    light: {
      '--cf-bubble-out-bg': 'var(--cf-accent)',
      '--cf-bubble-out-bg-hover': 'color-mix(in oklch, var(--cf-accent) 92%, black)',
      '--cf-bubble-out-border': 'transparent',
      '--cf-bubble-out-fg': 'var(--primary-foreground)',
      '--cf-bubble-out-meta': 'color-mix(in oklch, var(--primary-foreground) 76%, transparent)',
    },
    dark: {
      '--cf-bubble-out-bg': 'color-mix(in oklch, var(--cf-accent) 76%, black)',
      '--cf-bubble-out-bg-hover': 'color-mix(in oklch, var(--cf-accent) 82%, black)',
      '--cf-bubble-out-border': 'transparent',
      '--cf-bubble-out-fg': '#ffffff',
      '--cf-bubble-out-meta': 'rgb(255 255 255 / 72%)',
    },
  },
  {
    id: 'minimal',
    label: {zh: '素雅', en: 'Minimal'},
    hint: {zh: '极简中性，安静克制', en: 'Quiet monochrome'},
    contrastMode: 'minimal',
    light: {
      '--cf-bubble-out-bg': 'color-mix(in oklch, var(--cf-bubble-in-bg) 92%, var(--cf-text-primary))',
      '--cf-bubble-out-bg-hover': 'color-mix(in oklch, var(--cf-bubble-in-bg) 87%, var(--cf-text-primary))',
      '--cf-bubble-out-border': 'color-mix(in oklch, var(--cf-border) 80%, transparent)',
      '--cf-bubble-out-fg': 'var(--cf-text-primary)',
      '--cf-bubble-out-meta': 'color-mix(in oklch, var(--cf-text-muted) 88%, transparent)',
    },
    dark: {
      '--cf-bubble-out-bg': 'oklch(0.245 var(--tint-c) var(--tint-h))',
      '--cf-bubble-out-bg-hover': 'oklch(0.275 var(--tint-c) var(--tint-h))',
      '--cf-bubble-out-border': 'oklch(1 0 0 / 10%)',
      '--cf-bubble-out-fg': 'var(--cf-text-primary)',
      '--cf-bubble-out-meta': 'color-mix(in oklch, var(--cf-text-muted) 88%, transparent)',
    },
  },
]
