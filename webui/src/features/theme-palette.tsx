import {useCallback, useEffect, useRef, useState} from 'react'
import {createPortal} from 'react-dom'
import {
  Check,
  ChevronDown,
  ClipboardPaste,
  Copy,
  Download,
  Eye,
  EyeOff,
  Monitor,
  MousePointerClick,
  Palette,
  RotateCcw,
  Save,
  Sparkles,
  Trash2,
  Upload,
  X,
} from 'lucide-react'
import {CfArt, CfCheck, CfMoon, CfSun} from '@/components/campfire-icons'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Button} from '@/components/ui/button'
import {Input} from '@/components/ui/input'
import type {ThemeSystem} from '@/lib/theme-system'
import {buildAiThemePrompt, extractJsonCandidate} from '@/themes/ai-prompt'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

type NavItemKey = 'account' | 'chats' | 'directory' | 'moments' | 'notifications' | 'theme' | 'settings' | 'logout'
type FilterTabKey = 'all' | 'unread' | 'group' | 'contact' | 'official'
type ColorPaletteRole = 'canvas' | 'surface' | 'bubbleOut' | 'bubbleIn' | 'text' | 'accent'

const HIDDEN_NAV_STORAGE_KEY = 'webui-hidden-nav-items'
const HIDDEN_FILTER_STORAGE_KEY = 'webui-hidden-filter-tabs'
const VALID_NAV_KEYS: NavItemKey[] = ['account', 'chats', 'directory', 'moments', 'notifications', 'theme', 'settings', 'logout']
const VALID_FILTER_KEYS: FilterTabKey[] = ['all', 'unread', 'group', 'contact', 'official']

const NAV_ITEM_LABELS: Record<NavItemKey, {zh: string; en: string}> = {
  account: {zh: '账号图标', en: 'Account'},
  chats: {zh: '聊天图标', en: 'Chats'},
  directory: {zh: '通讯录图标', en: 'Contacts'},
  moments: {zh: '朋友圈图标', en: 'Moments'},
  notifications: {zh: '通知图标', en: 'Notifications'},
  theme: {zh: '深浅切换图标', en: 'Theme Toggle'},
  settings: {zh: '设置图标', en: 'Settings'},
  logout: {zh: '退出登录图标', en: 'Sign Out'},
}

const FILTER_TAB_LABELS: Record<FilterTabKey, {zh: string; en: string}> = {
  all: {zh: '全部标签', en: 'All tab'},
  unread: {zh: '未读标签', en: 'Unread tab'},
  group: {zh: '群聊标签', en: 'Groups tab'},
  contact: {zh: '私聊标签', en: 'Direct tab'},
  official: {zh: '公众号标签', en: 'Official tab'},
}

const CURATED_SWATCHES: Record<ColorPaletteRole, {light: string[]; dark: string[]}> = {
  canvas: {
    light: ['#ffffff', '#f6f7f9', '#fbf9f4', '#f2f5f3', '#eef2f6', '#f4f1ec'],
    dark: ['#121417', '#16181c', '#1a1b1e', '#141918', '#191716', '#0e1116'],
  },
  surface: {
    light: ['#ffffff', '#f7f7f7', '#f4f5f7', '#f5f3ee', '#edf1f5', '#2e2e2e'],
    dark: ['#16181c', '#1b1e23', '#1f2228', '#181c1a', '#211f1d', '#0f1115'],
  },
  bubbleOut: {
    light: ['#d8f1e3', '#95ec69', '#dbeafe', '#e7e2f8', '#fce7d6', '#3390ec', '#2f9e66'],
    dark: ['#244536', '#28b561', '#233c5c', '#3a2f54', '#4d3528', '#2b6cb0', '#236b4d'],
  },
  bubbleIn: {
    light: ['#ffffff', '#f3f2ee', '#f1f5f9', '#f4f4f5', '#eef2ed', '#fdf8f3'],
    dark: ['#26292f', '#2c2c2c', '#232a33', '#2a2830', '#252b27', '#1f2124'],
  },
  text: {
    light: ['#111111', '#1f2937', '#374151', '#1e3a2f', '#1e3a5f', '#ffffff'],
    dark: ['#f3f4f6', '#e5e7eb', '#d1d5db', '#d1fae5', '#dbeafe', '#0f172a'],
  },
  accent: {
    light: ['#2f9e66', '#3390ec', '#07c160', '#6366f1', '#d97706', '#e11d48'],
    dark: ['#34d399', '#60a5fa', '#22c55e', '#818cf8', '#f59e0b', '#fb7185'],
  },
}

function loadHiddenNavItems(): Set<NavItemKey> {
  if (typeof window === 'undefined') return new Set()
  try {
    const raw = localStorage.getItem(HIDDEN_NAV_STORAGE_KEY)
    if (!raw) return new Set()
    const parsed = JSON.parse(raw)
    if (!Array.isArray(parsed)) return new Set()
    return new Set(parsed.filter((k): k is NavItemKey => VALID_NAV_KEYS.includes(k as NavItemKey)))
  } catch {
    return new Set()
  }
}

function applyHiddenNavToDom(hidden: Set<NavItemKey>): void {
  if (typeof document === 'undefined') return
  const root = document.documentElement
  for (const key of VALID_NAV_KEYS) {
    const attr = `data-hide-nav-${key}`
    if (hidden.has(key)) root.setAttribute(attr, 'true')
    else root.removeAttribute(attr)
  }
  try {
    localStorage.setItem(HIDDEN_NAV_STORAGE_KEY, JSON.stringify([...hidden]))
  } catch {
    // ignore storage errors
  }
}

function loadHiddenFilterTabs(): Set<FilterTabKey> {
  if (typeof window === 'undefined') return new Set()
  try {
    const raw = localStorage.getItem(HIDDEN_FILTER_STORAGE_KEY)
    if (!raw) return new Set()
    const parsed = JSON.parse(raw)
    if (!Array.isArray(parsed)) return new Set()
    return new Set(parsed.filter((k): k is FilterTabKey => VALID_FILTER_KEYS.includes(k as FilterTabKey)))
  } catch {
    return new Set()
  }
}

function applyHiddenFiltersToDom(hidden: Set<FilterTabKey>): void {
  if (typeof document === 'undefined') return
  const root = document.documentElement
  for (const key of VALID_FILTER_KEYS) {
    const attr = `data-hide-filter-${key}`
    if (hidden.has(key)) root.setAttribute(attr, 'true')
    else root.removeAttribute(attr)
  }
  try {
    localStorage.setItem(HIDDEN_FILTER_STORAGE_KEY, JSON.stringify([...hidden]))
  } catch {
    // ignore storage errors
  }
}

type InspectZoneId =
  | 'nav-item'
  | 'filter-tab'
  | 'avatar'
  | 'bubble-out'
  | 'bubble-in'
  | 'composer'
  | 'header'
  | 'nav'
  | 'sidebar'
  | 'canvas'

interface ZoneHit {
  id: InspectZoneId
  navItemKey?: NavItemKey
  filterTabKey?: FilterTabKey
  labelZh: string
  labelEn: string
  rect: {top: number; left: number; width: number; height: number}
}

interface ColorSpec {
  token: string
  role: ColorPaletteRole
  labelZh: string
  labelEn: string
  extraTokens?: string[]
}

const ZONE_META: Record<Exclude<InspectZoneId, 'nav-item' | 'filter-tab'>, {zh: string; en: string}> = {
  avatar: {zh: '头像', en: 'Avatar'},
  'bubble-out': {zh: '我方气泡', en: 'My Bubble'},
  'bubble-in': {zh: '对方气泡', en: 'Peer Bubble'},
  composer: {zh: '输入框', en: 'Composer'},
  header: {zh: '聊天顶栏', en: 'Chat Header'},
  nav: {zh: '导航栏', en: 'Navigation'},
  sidebar: {zh: '侧边栏与列表', en: 'Sidebar & List'},
  canvas: {zh: '聊天画布', en: 'Chat Canvas'},
}

function detectInspectZone(target: EventTarget | null): ZoneHit | null {
  if (!(target instanceof Element)) return null
  if (target.closest('[data-wx-visual-editor]')) return null

  const navItemEl = target.closest('[data-nav-item]')
  if (navItemEl) {
    const rawKey = navItemEl.getAttribute('data-nav-item') as NavItemKey | null
    if (rawKey && VALID_NAV_KEYS.includes(rawKey)) {
      const r = navItemEl.getBoundingClientRect()
      if (r.width >= 4 && r.height >= 4) {
        return {
          id: 'nav-item',
          navItemKey: rawKey,
          labelZh: NAV_ITEM_LABELS[rawKey].zh,
          labelEn: NAV_ITEM_LABELS[rawKey].en,
          rect: {top: r.top, left: r.left, width: r.width, height: r.height},
        }
      }
    }
  }

  const filterTabEl = target.closest('[data-filter-tab]')
  if (filterTabEl) {
    const rawKey = filterTabEl.getAttribute('data-filter-tab') as FilterTabKey | null
    if (rawKey && VALID_FILTER_KEYS.includes(rawKey)) {
      const r = filterTabEl.getBoundingClientRect()
      if (r.width >= 4 && r.height >= 4) {
        return {
          id: 'filter-tab',
          filterTabKey: rawKey,
          labelZh: FILTER_TAB_LABELS[rawKey].zh,
          labelEn: FILTER_TAB_LABELS[rawKey].en,
          rect: {top: r.top, left: r.left, width: r.width, height: r.height},
        }
      }
    }
  }

  const checks: Array<[Exclude<InspectZoneId, 'nav-item' | 'filter-tab'>, () => Element | null]> = [
    ['avatar', () => target.closest('[data-slot="message-avatar"]')],
    [
      'bubble-out',
      () => {
        const msg = target.closest('[data-slot="message"][data-outgoing="true"]')
        if (!msg) return null
        return target.closest('.chat-bubble, [data-message-card]') || msg
      },
    ],
    [
      'bubble-in',
      () => {
        const msg = target.closest('[data-slot="message"]:not([data-outgoing="true"])')
        if (!msg) return null
        return target.closest('.chat-bubble, [data-message-card]') || msg
      },
    ],
    ['composer', () => target.closest('.wx-composer-shell')],
    ['header', () => target.closest('.wx-chat-header-bar, .wx-chat-stage > header')],
    ['nav', () => target.closest('.wx-nav-rail, .wx-top-nav, .wx-sidebar-nav')],
    ['sidebar', () => target.closest('.wx-sidebar')],
    ['canvas', () => target.closest('.wx-chat-stage')],
  ]

  for (const [id, finder] of checks) {
    const el = finder()
    if (!el) continue
    const r = el.getBoundingClientRect()
    if (r.width < 4 || r.height < 4) continue
    return {
      id,
      labelZh: ZONE_META[id].zh,
      labelEn: ZONE_META[id].en,
      rect: {top: r.top, left: r.left, width: r.width, height: r.height},
    }
  }
  return null
}

let colorProbeCtx: CanvasRenderingContext2D | null | undefined

function cssColorToHex(value: string, fallback = '#888888'): string {
  if (typeof document === 'undefined' || !value.trim()) return fallback
  const trimmed = value.trim()
  if (/^#[0-9a-f]{6}$/i.test(trimmed)) return trimmed.toLowerCase()
  try {
    if (colorProbeCtx === undefined) {
      const canvas = document.createElement('canvas')
      canvas.width = 1
      canvas.height = 1
      colorProbeCtx = canvas.getContext('2d', {willReadFrequently: true})
    }
    const ctx = colorProbeCtx
    if (!ctx) return fallback
    ctx.clearRect(0, 0, 1, 1)
    ctx.fillStyle = '#000000'
    ctx.fillStyle = trimmed
    ctx.fillRect(0, 0, 1, 1)
    const [r, g, b] = ctx.getImageData(0, 0, 1, 1).data
    return `#${[r, g, b].map(v => v.toString(16).padStart(2, '0')).join('')}`
  } catch {
    return fallback
  }
}

function readLiveTokenHex(token: string): string {
  if (typeof window === 'undefined') return '#888888'
  const raw = window.getComputedStyle(document.documentElement).getPropertyValue(token).trim()
  return cssColorToHex(raw, '#888888')
}

async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text)
    return true
  } catch {
    try {
      const el = document.createElement('textarea')
      el.value = text
      el.style.position = 'fixed'
      el.style.opacity = '0'
      document.body.appendChild(el)
      el.select()
      const ok = document.execCommand('copy')
      el.remove()
      return ok
    } catch {
      return false
    }
  }
}

function MiniOptionRow<V extends string>({
  label,
  value,
  options,
  onChange,
}: {
  label: string
  value: V
  options: Array<{value: V; label: string}>
  onChange: (next: V) => void
}) {
  return (
    <div className="flex items-center justify-between gap-2">
      <span className="shrink-0 text-[11px] text-muted-foreground">{label}</span>
      <div className="flex flex-wrap items-center justify-end gap-1">
        {options.map(opt => {
          const active = opt.value === value
          return (
            <button
              key={String(opt.value)}
              type="button"
              onClick={() => onChange(opt.value)}
              className={cn(
                'rounded-[6px] border px-2 py-0.5 text-[11px] font-medium transition-colors',
                active
                  ? 'border-primary/50 bg-primary/14 text-primary'
                  : 'border-border bg-background text-muted-foreground hover:bg-accent hover:text-foreground',
              )}
            >
              {opt.label}
            </button>
          )
        })}
      </div>
    </div>
  )
}

function LiveColorChip({
  spec,
  value,
  isDark,
  isEn,
  onChange,
}: {
  spec: ColorSpec
  value: string
  isDark: boolean
  isEn: boolean
  onChange: (spec: ColorSpec, hex: string) => void
}) {
  const presets = CURATED_SWATCHES[spec.role][isDark ? 'dark' : 'light']
  const normalizedValue = value.toLowerCase()
  return (
    <div className="flex flex-col gap-1.5 rounded-[8px] border border-border/80 bg-background/70 px-2.5 py-1.5">
      <div className="flex items-center justify-between gap-2">
        <span className="truncate text-[11px] font-medium text-foreground">
          {isEn ? spec.labelEn : spec.labelZh}
        </span>
        <span className="font-mono text-[10px] uppercase text-muted-foreground">{value}</span>
      </div>
      <div className="flex flex-wrap items-center gap-1.5">
        {presets.map(swatch => {
          const active = swatch.toLowerCase() === normalizedValue
          return (
            <button
              key={swatch}
              type="button"
              title={swatch}
              onClick={() => onChange(spec, swatch)}
              className={cn(
                'size-5 cursor-pointer rounded-full border border-border/90 transition-transform hover:scale-110',
                active && 'ring-2 ring-primary ring-offset-1 ring-offset-background',
              )}
              style={{background: swatch}}
            />
          )
        })}
        <label
          title={isEn ? 'Custom color' : '自定义颜色'}
          className="relative flex size-5 cursor-pointer items-center justify-center overflow-hidden rounded-full border border-border/90 transition-transform hover:scale-110"
          style={{
            background: 'conic-gradient(from 0deg, #ef4444, #f59e0b, #22c55e, #3b82f6, #a855f7, #ef4444)',
          }}
        >
          <input
            type="color"
            value={value}
            onChange={e => onChange(spec, e.target.value)}
            className="absolute inset-0 size-full cursor-pointer opacity-0"
          />
        </label>
      </div>
    </div>
  )
}

/**
 * Click-to-edit Visual Appearance Studio:
 * - No modal dialog, no sidebar wall of 21 knobs!
 * - Hover any element on the real page -> dashed highlight + label.
 * - Click it -> compact popover floats right next to that element with ONLY its 2-4 controls.
 * - Top slim pill bar offers 1-click theme preset switch, dark/light toggle, AI prompt copy/paste, and Save.
 */
function VisualThemeStudio({
  themeSystem,
  onClose,
}: {
  themeSystem: ThemeSystem
  onClose: () => void
}) {
  const {t, isEn} = useI18n()
  const {
    theme,
    pluginId,
    activePlugin,
    plugins,
    lightSurfaces,
    darkSurfaces,
    bubbleStyles,
    accents,
    surface,
    lightSurface,
    bubbleStyle,
    accent,
    layout,
    hasLayoutOverride,
    toggleTheme,
    setPlugin,
    setSurface,
    setLightSurface,
    setBubbleStyle,
    setAccent,
    setLayoutOption,
    resetLayout,
    importPluginJson,
    removeCustomPlugin,
    exportActivePluginJson,
  } = themeSystem
  const isDark = theme === 'dark'
  const activeSurfaces = isDark ? darkSurfaces : lightSurfaces
  const activeSurfaceId = isDark ? surface : lightSurface
  const reservedBuiltinIds = plugins.filter(p => p.source !== 'custom').map(p => p.id)

  const [hovered, setHovered] = useState<ZoneHit | null>(null)
  const [selected, setSelected] = useState<{zone: ZoneHit; anchorX: number; anchorY: number} | null>(null)
  const [topMenu, setTopMenu] = useState<'none' | 'themes' | 'ai' | 'save'>('none')
  const [hiddenNavItems, setHiddenNavItems] = useState<Set<NavItemKey>>(loadHiddenNavItems)
  const [hiddenFilterTabs, setHiddenFilterTabs] = useState<Set<FilterTabKey>>(loadHiddenFilterTabs)
  const [draftColors, setDraftColors] = useState<Record<string, string>>({})
  const [colorTick, setColorTick] = useState(0)
  const snapshotBeforeDraftRef = useRef<Record<string, string>>({})
  const [aiIdea, setAiIdea] = useState('')
  const [pasteJson, setPasteJson] = useState('')
  const [copiedPrompt, setCopiedPrompt] = useState(false)
  const [saveName, setSaveName] = useState('')
  const [toast, setToast] = useState<{tone: 'ok' | 'err'; text: string} | null>(null)
  const fileInputRef = useRef<HTMLInputElement | null>(null)

  const hasDraftColors = Object.keys(draftColors).length > 0

  const showToast = useCallback((tone: 'ok' | 'err', text: string) => {
    setToast({tone, text})
  }, [])

  const toggleNavItemVisibility = useCallback((key: NavItemKey) => {
    setHiddenNavItems(prev => {
      const next = new Set(prev)
      const nowHidden = !next.has(key)
      if (nowHidden) next.add(key)
      else next.delete(key)
      applyHiddenNavToDom(next)
      showToast(
        'ok',
        nowHidden
          ? t('已隐藏「{name}」（退出编辑后生效）', 'Hidden "{name}" (takes effect on Done)', {name: isEn ? NAV_ITEM_LABELS[key].en : NAV_ITEM_LABELS[key].zh})
          : t('已恢复显示「{name}」', 'Restored "{name}"', {name: isEn ? NAV_ITEM_LABELS[key].en : NAV_ITEM_LABELS[key].zh}),
      )
      return next
    })
  }, [isEn, showToast, t])

  const toggleFilterTabVisibility = useCallback((key: FilterTabKey) => {
    setHiddenFilterTabs(prev => {
      const next = new Set(prev)
      const nowHidden = !next.has(key)
      if (nowHidden) next.add(key)
      else next.delete(key)
      applyHiddenFiltersToDom(next)
      showToast(
        'ok',
        nowHidden
          ? t('已隐藏「{name}」（退出编辑后生效）', 'Hidden "{name}" (takes effect on Done)', {name: isEn ? FILTER_TAB_LABELS[key].en : FILTER_TAB_LABELS[key].zh})
          : t('已恢复显示「{name}」', 'Restored "{name}"', {name: isEn ? FILTER_TAB_LABELS[key].en : FILTER_TAB_LABELS[key].zh}),
      )
      return next
    })
  }, [isEn, showToast, t])

  useEffect(() => {
    if (!toast) return
    const timer = window.setTimeout(() => setToast(null), 3200)
    return () => window.clearTimeout(timer)
  }, [toast])

  // Clear unsaved preview overrides & stale highlight rect if theme or navigation mode switches
  useEffect(() => {
    setDraftColors({})
    snapshotBeforeDraftRef.current = {}
    setHovered(null)
    const id = requestAnimationFrame(() => setColorTick(n => n + 1))
    return () => cancelAnimationFrame(id)
  }, [theme, pluginId, surface, lightSurface, accent, bubbleStyle])

  useEffect(() => {
    setHovered(null)
    setSelected(null)
  }, [layout.navigation, layout.sidebarPosition, layout.frameStyle, pluginId])

  // Revert unsaved color overrides when exiting edit mode
  const revertDraftColors = useCallback(() => {
    if (typeof document === 'undefined') return
    const root = document.documentElement
    for (const [token, prev] of Object.entries(snapshotBeforeDraftRef.current)) {
      if (prev) root.style.setProperty(token, prev)
      else root.style.removeProperty(token)
    }
    snapshotBeforeDraftRef.current = {}
    setDraftColors({})
    requestAnimationFrame(() => setColorTick(n => n + 1))
  }, [])

  useEffect(() => {
    return () => {
      if (typeof document === 'undefined') return
      const root = document.documentElement
      for (const [token, prev] of Object.entries(snapshotBeforeDraftRef.current)) {
        if (prev) root.style.setProperty(token, prev)
        else root.style.removeProperty(token)
      }
      snapshotBeforeDraftRef.current = {}
    }
  }, [])

  // Freeze underlying page interactions & disable select-all / stray clicks while in Visual Edit Mode
  useEffect(() => {
    const root = document.documentElement
    root.setAttribute('data-wx-visual-editing', 'true')
    if (document.activeElement instanceof HTMLElement && !document.activeElement.closest('[data-wx-visual-editor]')) {
      document.activeElement.blur()
    }
    window.getSelection?.()?.removeAllRanges()

    const isInsideEditor = (target: EventTarget | null) =>
      target instanceof Element && Boolean(target.closest('[data-wx-visual-editor]'))

    const onPointerMove = (e: PointerEvent) => {
      if (isInsideEditor(e.target)) {
        setHovered(null)
        return
      }
      const hit = detectInspectZone(e.target)
      setHovered(hit)
    }

    const onPointerDown = (e: PointerEvent) => {
      if (isInsideEditor(e.target)) return
      e.preventDefault()
      e.stopPropagation()
      e.stopImmediatePropagation()
      if (e.button !== 0) return
      const hit = detectInspectZone(e.target)
      setTopMenu('none')
      if (hit?.id === 'nav-item' && hit.navItemKey) {
        toggleNavItemVisibility(hit.navItemKey)
        setSelected(null)
        return
      }
      if (hit?.id === 'filter-tab' && hit.filterTabKey) {
        toggleFilterTabVisibility(hit.filterTabKey)
        setSelected(null)
        return
      }
      if (hit) {
        setSelected({zone: hit, anchorX: e.clientX, anchorY: e.clientY})
        setColorTick(n => n + 1)
      } else {
        setSelected(null)
      }
    }

    const blockUnderlying = (e: Event) => {
      if (isInsideEditor(e.target)) return
      e.preventDefault()
      e.stopPropagation()
      e.stopImmediatePropagation()
    }

    const onFocusIn = (e: FocusEvent) => {
      if (isInsideEditor(e.target)) return
      if (e.target instanceof HTMLElement) {
        e.target.blur()
      }
    }

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        if (topMenu !== 'none') {
          setTopMenu('none')
        } else if (selected) {
          setSelected(null)
        } else {
          onClose()
        }
        return
      }
      if (isInsideEditor(e.target)) return
      // Block Ctrl/Cmd+A (select all), Ctrl/Cmd+K, typing, space/enter clicks, etc. on the locked page
      e.preventDefault()
      e.stopPropagation()
      e.stopImmediatePropagation()
    }

    document.addEventListener('pointermove', onPointerMove, true)
    document.addEventListener('pointerdown', onPointerDown, true)
    document.addEventListener('mousedown', blockUnderlying, true)
    document.addEventListener('mouseup', blockUnderlying, true)
    document.addEventListener('click', blockUnderlying, true)
    document.addEventListener('dblclick', blockUnderlying, true)
    document.addEventListener('contextmenu', blockUnderlying, true)
    document.addEventListener('selectstart', blockUnderlying, true)
    document.addEventListener('dragstart', blockUnderlying, true)
    document.addEventListener('focusin', onFocusIn, true)
    window.addEventListener('keydown', onKeyDown, true)
    return () => {
      root.removeAttribute('data-wx-visual-editing')
      document.removeEventListener('pointermove', onPointerMove, true)
      document.removeEventListener('pointerdown', onPointerDown, true)
      document.removeEventListener('mousedown', blockUnderlying, true)
      document.removeEventListener('mouseup', blockUnderlying, true)
      document.removeEventListener('click', blockUnderlying, true)
      document.removeEventListener('dblclick', blockUnderlying, true)
      document.removeEventListener('contextmenu', blockUnderlying, true)
      document.removeEventListener('selectstart', blockUnderlying, true)
      document.removeEventListener('dragstart', blockUnderlying, true)
      document.removeEventListener('focusin', onFocusIn, true)
      window.removeEventListener('keydown', onKeyDown, true)
    }
  }, [onClose, selected, topMenu, toggleNavItemVisibility, toggleFilterTabVisibility])

  const handleLiveColorChange = (spec: ColorSpec, hex: string) => {
    if (typeof document === 'undefined') return
    const root = document.documentElement
    const targets = [spec.token, ...(spec.extraTokens || [])]
    for (const key of targets) {
      if (!(key in snapshotBeforeDraftRef.current)) {
        snapshotBeforeDraftRef.current[key] = root.style.getPropertyValue(key)
      }
      root.style.setProperty(key, hex)
    }
    setDraftColors(prev => {
      const next = {...prev}
      for (const key of targets) next[key] = hex
      return next
    })
  }

  const getTokenHex = (token: string): string => {
    void colorTick
    return draftColors[token] || readLiveTokenHex(token)
  }

  const buildCurrentThemeWithDraftJson = useCallback((): string => {
    const base = JSON.parse(exportActivePluginJson()) as Record<string, unknown>
    if (!hasDraftColors) return JSON.stringify(base, null, 2)
    const tokens = (base.tokens as {light?: Record<string, string>; dark?: Record<string, string>}) || {}
    const modeKey = isDark ? 'dark' : 'light'
    tokens[modeKey] = {...(tokens[modeKey] || {}), ...draftColors}
    base.tokens = tokens
    const preview = (base.preview as Record<string, string>) || {}
    if (draftColors['--cf-bg-canvas']) {
      preview[isDark ? 'canvasDark' : 'canvasLight'] = draftColors['--cf-bg-canvas']
    }
    if (draftColors['--cf-accent']) preview.accent = draftColors['--cf-accent']
    if (draftColors['--cf-bubble-in-bg']) {
      preview[isDark ? 'bubbleInDark' : 'bubbleInLight'] = draftColors['--cf-bubble-in-bg']
    }
    if (draftColors['--cf-bubble-out-bg']) {
      preview[isDark ? 'bubbleOutDark' : 'bubbleOutLight'] = draftColors['--cf-bubble-out-bg']
    }
    base.preview = preview
    return JSON.stringify(base, null, 2)
  }, [exportActivePluginJson, hasDraftColors, isDark, draftColors])

  const handleSaveTheme = () => {
    try {
      const parsed = JSON.parse(buildCurrentThemeWithDraftJson()) as Record<string, unknown>
      const isAlreadyCustom = activePlugin.source === 'custom'
      const label = saveName.trim()
      parsed.id = isAlreadyCustom && !label ? activePlugin.id : `custom-${Date.now().toString(36)}`
      parsed.name = {
        zh: label || (isAlreadyCustom ? activePlugin.name.zh : `${activePlugin.name.zh} · 自调`),
        en: label || (isAlreadyCustom ? activePlugin.name.en : `${activePlugin.name.en} Custom`),
      }
      parsed.description = {
        zh: '在界面直改模式中保存的主题',
        en: 'Saved from live visual editor',
      }
      snapshotBeforeDraftRef.current = {}
      setDraftColors({})
      const res = importPluginJson(JSON.stringify(parsed))
      if (res.ok) {
        setSaveName('')
        setTopMenu('none')
        showToast('ok', t('已保存主题「{name}」', 'Saved "{name}"', {name: isEn ? res.plugin.name.en : res.plugin.name.zh}))
      } else {
        showToast('err', t('保存失败（{reason}）', 'Save failed ({reason})', {reason: res.reason}))
      }
    } catch {
      showToast('err', t('保存失败', 'Save failed'))
    }
  }

  const applyRawThemeText = (raw: string): boolean => {
    const extracted = extractJsonCandidate(raw)
    if (hasDraftColors) {
      snapshotBeforeDraftRef.current = {}
      setDraftColors({})
    }
    const res = importPluginJson(extracted)
    if (res.ok) {
      showToast(
        'ok',
        t('已应用 AI 主题「{name}」', 'Applied "{name}"', {
          name: isEn ? res.plugin.name.en : res.plugin.name.zh,
        }),
      )
      return true
    }
    const msgMap: Record<typeof res.reason, string> = {
      invalidJson: t('未识别到合法 JSON，请完整复制 AI 返回的 JSON。', 'Invalid JSON.'),
      invalidId: t('主题 id 格式无效。', 'Invalid theme id.'),
      missingTokens: t('缺少有效的配色变量。', 'Missing tokens.'),
      unsafeCss: t('customCss 包含不安全指令，已拦截。', 'Unsafe customCss rejected.'),
      builtinConflict: t('主题 id 与内置主题冲突，请换个 id。', 'Theme id conflicts with built-in theme.'),
    }
    showToast('err', msgMap[res.reason])
    return false
  }

  const handleCopyPrompt = async () => {
    const prompt = buildAiThemePrompt({
      idea: aiIdea,
      baseThemeJson: buildCurrentThemeWithDraftJson(),
      reservedIds: reservedBuiltinIds,
      isEn,
    })
    if (await copyText(prompt)) {
      setCopiedPrompt(true)
      window.setTimeout(() => setCopiedPrompt(false), 1800)
      showToast('ok', t('已复制提示词，发给任意 AI 后把 JSON 粘贴回来即可', 'Prompt copied — send to any AI and paste JSON back'))
    }
  }

  const handlePasteClipboard = async () => {
    try {
      const clip = await navigator.clipboard.readText()
      if (clip && clip.includes('{') && applyRawThemeText(clip)) {
        setPasteJson('')
        setTopMenu('none')
        return
      }
      if (clip.trim()) setPasteJson(clip)
    } catch {
      // let user paste manually in textarea
    }
  }

  const handleExport = () => {
    const json = buildCurrentThemeWithDraftJson()
    const blob = new Blob([json], {type: 'application/json;charset=utf-8'})
    const url = URL.createObjectURL(blob)
    const link = document.createElement('a')
    link.href = url
    link.download = `${activePlugin.id}.theme.json`
    document.body.appendChild(link)
    link.click()
    link.remove()
    window.setTimeout(() => URL.revokeObjectURL(url), 1000)
    showToast('ok', t('已导出 JSON 模板', 'Exported theme JSON'))
  }

  // Compute smart clamped floating popover position next to clicked element
  const popoverStyle = (() => {
    if (!selected || typeof window === 'undefined') return undefined
    const popW = 292
    const popH = 340
    const vw = window.innerWidth
    const vh = window.innerHeight
    let left = selected.anchorX + 14
    if (left + popW > vw - 12) left = selected.anchorX - popW - 14
    left = Math.max(12, Math.min(left, vw - popW - 12))
    let top = selected.anchorY + 14
    if (top + popH > vh - 12) top = selected.anchorY - popH - 14
    top = Math.max(64, Math.min(top, vh - popH - 12))
    return {left, top, width: popW}
  })()

  const activeHighlight = hovered || selected?.zone || null

  // Compute live bounding rects for in-place hide/show handles right on actual elements
  const [stageRect, setStageRect] = useState<{top: number; left: number; width: number; height: number} | null>(null)
  const [railWidth, setRailWidth] = useState(0)
  useEffect(() => {
    const measure = () => {
      const stage = document.querySelector('.wx-chat-stage')
      if (stage) {
        const r = stage.getBoundingClientRect()
        setStageRect({top: r.top, left: r.left, width: r.width, height: r.height})
      } else {
        setStageRect(null)
      }
      const rail = document.querySelector('.wx-nav-rail')
      setRailWidth(rail ? Math.round(rail.getBoundingClientRect().width) : 0)
    }
    const raf = requestAnimationFrame(measure)
    window.addEventListener('resize', measure)
    return () => {
      cancelAnimationFrame(raf)
      window.removeEventListener('resize', measure)
    }
  }, [layout.navigation, layout.navVisibility, layout.sidebarVisibility, layout.sidebarPosition, layout.headerVisibility, layout.frameStyle, selected])

  const badgeInside = Boolean(activeHighlight && activeHighlight.rect.top < 32)

  return createPortal(
    <>
      {/* 1. Hover / Selected Dashed Outline Directly Over the Real UI Element */}
      {activeHighlight && (
        <div
          aria-hidden="true"
          className="pointer-events-none fixed z-[55] rounded-[8px] border-2 border-dashed border-primary transition-all duration-75"
          style={{
            top: activeHighlight.rect.top,
            left: activeHighlight.rect.left,
            width: activeHighlight.rect.width,
            height: activeHighlight.rect.height,
          }}
        >
          <span
            className={cn(
              'absolute left-1.5 inline-flex items-center gap-1 rounded-full bg-primary px-2 py-0.5 text-[10.5px] font-medium whitespace-nowrap text-primary-foreground shadow-sm',
              badgeInside ? 'top-1.5' : '-top-6',
            )}
          >
            {isEn ? activeHighlight.labelEn : activeHighlight.labelZh}
            {hovered && (
              <span className="opacity-85">
                ·{' '}
                {activeHighlight.id === 'nav-item' && activeHighlight.navItemKey
                  ? hiddenNavItems.has(activeHighlight.navItemKey)
                    ? t('点击恢复显示', 'Click to show')
                    : t('点击隐藏', 'Click to hide')
                  : activeHighlight.id === 'filter-tab' && activeHighlight.filterTabKey
                    ? hiddenFilterTabs.has(activeHighlight.filterTabKey)
                      ? t('点击恢复显示', 'Click to show')
                      : t('点击隐藏', 'Click to hide')
                    : t('点击修改', 'Click to edit')}
              </span>
            )}
          </span>
        </div>
      )}

      {/* 1B. In-place Ghost Handles right where hidden elements belong (no top dropdown needed!) */}
      {layout.navVisibility === 'hide' && layout.navigation !== 'sidebar' && (
        <button
          type="button"
          data-wx-visual-editor="true"
          onClick={() => setLayoutOption('navVisibility', 'show')}
          title={t('点击恢复显示导航栏', 'Click to show navigation')}
          className={cn(
            'wx-pop-in fixed z-[58] inline-flex cursor-pointer items-center gap-1 rounded-full border-2 border-dashed border-primary/70 bg-popover/95 px-2.5 py-1 text-[11px] font-medium text-primary shadow-md backdrop-blur-sm transition-colors hover:bg-primary hover:text-primary-foreground',
            layout.navigation === 'top'
              ? 'top-2 left-3'
              : 'top-1/2 left-2 -translate-y-1/2 [writing-mode:vertical-rl]',
          )}
        >
          <Eye className="size-3.5 shrink-0" />
          <span>{t('显示导航栏', 'Show Nav')}</span>
        </button>
      )}

      {layout.sidebarVisibility === 'hide' && (
        <button
          type="button"
          data-wx-visual-editor="true"
          onClick={() => setLayoutOption('sidebarVisibility', 'show')}
          title={t('点击恢复显示侧边栏', 'Click to show sidebar')}
          style={
            layout.sidebarPosition === 'right'
              ? {right: 8}
              : {left: layout.navVisibility === 'hide' ? 42 : Math.max(8, railWidth + 8)}
          }
          className="wx-pop-in fixed top-1/2 z-[58] inline-flex -translate-y-1/2 cursor-pointer items-center gap-1 rounded-full border-2 border-dashed border-primary/70 bg-popover/95 px-1.5 py-2.5 text-[11px] font-medium text-primary shadow-md backdrop-blur-sm transition-colors [writing-mode:vertical-rl] hover:bg-primary hover:text-primary-foreground"
        >
          <Eye className="size-3.5 shrink-0" />
          <span>{t('显示侧边栏', 'Show Sidebar')}</span>
        </button>
      )}

      {layout.headerVisibility === 'hide' && stageRect && (
        <button
          type="button"
          data-wx-visual-editor="true"
          onClick={() => setLayoutOption('headerVisibility', 'show')}
          title={t('点击恢复显示聊天顶栏', 'Click to show chat header')}
          style={{
            top: Math.max(54, stageRect.top + 8),
            left: stageRect.left + stageRect.width / 2,
          }}
          className="wx-pop-in fixed z-[58] inline-flex -translate-x-1/2 cursor-pointer items-center gap-1 rounded-full border-2 border-dashed border-primary/70 bg-popover/95 px-2.5 py-1 text-[11px] font-medium text-primary shadow-md backdrop-blur-sm transition-colors hover:bg-primary hover:text-primary-foreground"
        >
          <Eye className="size-3.5 shrink-0" />
          <span>{t('显示聊天顶栏', 'Show Header')}</span>
        </button>
      )}

      {layout.avatarVisibility === 'none' && stageRect && (
        <button
          type="button"
          data-wx-visual-editor="true"
          onClick={() => setLayoutOption('avatarVisibility', 'both')}
          title={t('点击恢复显示聊天头像', 'Click to show avatars')}
          style={{
            top: stageRect.top + stageRect.height * 0.35,
            left: stageRect.left + 10,
          }}
          className="wx-pop-in fixed z-[58] inline-flex cursor-pointer items-center gap-1 rounded-full border-2 border-dashed border-primary/70 bg-popover/95 px-2 py-1 text-[11px] font-medium text-primary shadow-md backdrop-blur-sm transition-colors hover:bg-primary hover:text-primary-foreground"
        >
          <Eye className="size-3.5 shrink-0" />
          <span>{t('显示头像', 'Show Avatars')}</span>
        </button>
      )}

      {/* 2. Slim Top Floating Pill Bar (Zero Screen Obstruction!) */}
      <div
        data-wx-visual-editor="true"
        className="wx-pop-in fixed top-3 left-1/2 z-[60] flex max-w-[calc(100vw-1rem)] -translate-x-1/2 items-center gap-1 rounded-full border border-border bg-popover/96 px-2 py-1.5 text-popover-foreground shadow-lg backdrop-blur-md"
      >
        <span className="hidden items-center gap-1.5 pl-1.5 pr-1 text-xs font-medium text-foreground sm:inline-flex">
          <MousePointerClick className="size-3.5 text-primary" />
          <span>{selected ? (isEn ? selected.zone.labelEn : selected.zone.labelZh) : t('点选页面任意部位修改', 'Click any area to edit')}</span>
        </span>

        {/* Theme quick dropdown */}
        <Button
          type="button"
          variant={topMenu === 'themes' ? 'secondary' : 'ghost'}
          size="sm"
          className="h-7 rounded-full px-2.5 text-xs"
          onClick={() => setTopMenu(m => (m === 'themes' ? 'none' : 'themes'))}
        >
          <Palette className="mr-1 size-3.5 text-primary" />
          <span className="max-w-[76px] truncate">{isEn ? activePlugin.name.en : activePlugin.name.zh}</span>
          <ChevronDown className="ml-0.5 size-3 opacity-60" />
        </Button>

        {/* Quick Light / Dark flip */}
        <Button
          type="button"
          variant="ghost"
          size="icon"
          className="size-7 rounded-full"
          title={isDark ? t('切到浅色', 'Switch to light') : t('切到深色', 'Switch to dark')}
          onClick={e => toggleTheme(e)}
        >
          {isDark ? <CfSun className="size-3.5" /> : <CfMoon className="size-3.5" />}
        </Button>

        {/* AI prompt & paste JSON */}
        <Button
          type="button"
          variant={topMenu === 'ai' ? 'secondary' : 'ghost'}
          size="sm"
          className="h-7 rounded-full px-2.5 text-xs"
          onClick={() => setTopMenu(m => (m === 'ai' ? 'none' : 'ai'))}
        >
          <Sparkles className="mr-1 size-3.5 text-primary" />
          <span>AI</span>
        </Button>

        {/* Revert / Save when user tweaked colors or layout */}
        {(hasDraftColors || hasLayoutOverride) && (
          <>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="size-7 rounded-full text-muted-foreground hover:text-foreground"
              title={t('撤销修改', 'Revert changes')}
              onClick={() => {
                if (hasDraftColors) revertDraftColors()
                if (hasLayoutOverride) resetLayout()
                showToast('ok', t('已还原', 'Reverted'))
              }}
            >
              <RotateCcw className="size-3.5" />
            </Button>
            {hasDraftColors && (
              <Button
                type="button"
                size="sm"
                className="h-7 rounded-full px-2.5 text-xs"
                onClick={() => setTopMenu(m => (m === 'save' ? 'none' : 'save'))}
              >
                <Save className="mr-1 size-3" />
                {t('保存', 'Save')}
              </Button>
            )}
          </>
        )}

        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="h-7 rounded-full px-2.5 text-xs text-muted-foreground hover:text-foreground"
          onClick={onClose}
        >
          <X className="mr-0.5 size-3.5" />
          {t('完成', 'Done')}
        </Button>
      </div>

      {/* Toast feedback just below top pill */}
      {toast && (
        <div
          data-wx-visual-editor="true"
          className={cn(
            'wx-pop-in fixed top-15 left-1/2 z-[62] -translate-x-1/2 rounded-full border px-3 py-1 text-xs font-medium shadow-md',
            toast.tone === 'err'
              ? 'border-destructive/40 bg-destructive text-destructive-foreground'
              : 'border-border bg-popover text-popover-foreground',
          )}
        >
          {toast.text}
        </div>
      )}

      {/* 3A. Top Dropdown: Quick Theme Presets */}
      {topMenu === 'themes' && (
        <div
          data-wx-visual-editor="true"
          className="wx-pop-in fixed top-15 left-1/2 z-[61] flex w-[312px] max-w-[calc(100vw-1rem)] -translate-x-1/2 flex-col gap-2 rounded-[12px] border border-border bg-popover p-2.5 text-popover-foreground shadow-xl"
        >
          <div className="grid grid-cols-2 gap-1.5">
            {plugins.map(plugin => {
              const active = plugin.id === pluginId
              const canvasColor = isDark ? plugin.preview.canvasDark : plugin.preview.canvasLight
              const bubbleColor = isDark
                ? (plugin.preview.bubbleOutDark || plugin.preview.accent)
                : (plugin.preview.bubbleOutLight || plugin.preview.accent)
              return (
                <div
                  key={plugin.id}
                  role="button"
                  tabIndex={0}
                  onClick={() => setPlugin(plugin.id)}
                  onKeyDown={e => {
                    if (e.key === 'Enter' || e.key === ' ') {
                      e.preventDefault()
                      setPlugin(plugin.id)
                    }
                  }}
                  className={cn(
                    'flex cursor-pointer items-center gap-2 rounded-[8px] border px-2 py-1.5 text-left transition-colors',
                    active ? 'border-primary/50 bg-primary/10' : 'border-border bg-background hover:bg-accent',
                  )}
                >
                  <span
                    className="relative flex size-5 shrink-0 items-center justify-center rounded border border-border/80"
                    style={{background: canvasColor}}
                  >
                    <span className="size-2.5 rounded-full" style={{background: bubbleColor}} />
                  </span>
                  <span className="min-w-0 flex-1 truncate text-xs font-medium">
                    {isEn ? plugin.name.en : plugin.name.zh}
                  </span>
                  {plugin.source === 'custom' ? (
                    <button
                      type="button"
                      title={t('删除', 'Delete')}
                      onClick={e => {
                        e.stopPropagation()
                        removeCustomPlugin(plugin.id)
                      }}
                      className="rounded p-0.5 text-muted-foreground hover:text-destructive"
                    >
                      <Trash2 className="size-3" />
                    </button>
                  ) : active ? (
                    <CfCheck className="size-3 shrink-0 text-primary" />
                  ) : null}
                </div>
              )
            })}
          </div>
          {accents.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5 border-t border-border/60 pt-2">
              <span className="text-[11px] text-muted-foreground">{t('强调色', 'Accent')}</span>
              {accents.map(opt => (
                <button
                  key={opt.id}
                  type="button"
                  title={isEn ? opt.label.en : opt.label.zh}
                  onClick={() => setAccent(opt.id)}
                  className={cn(
                    'size-5 rounded-full transition-transform hover:scale-110',
                    accent === opt.id && 'ring-2 ring-foreground ring-offset-2 ring-offset-popover',
                  )}
                  style={{background: opt.swatch}}
                />
              ))}
            </div>
          )}
          <div className="border-t border-border/60 pt-2">
            <MiniOptionRow
              label={t('全局圆角', 'Radius')}
              value={layout.radiusStyle}
              options={[
                {value: 'default', label: t('默认', 'Auto')},
                {value: 'sharp', label: t('微方', 'Sharp')},
                {value: 'soft', label: t('柔和', 'Soft')},
                {value: 'round', label: t('圆润', 'Round')},
                {value: 'pill', label: t('大圆', 'Pill')},
              ]}
              onChange={v => setLayoutOption('radiusStyle', v)}
            />
          </div>
        </div>
      )}

      {/* 3B. Top Dropdown: Save Live Tweaks as Custom Theme */}
      {topMenu === 'save' && (
        <div
          data-wx-visual-editor="true"
          className="wx-pop-in fixed top-15 left-1/2 z-[61] flex w-[280px] -translate-x-1/2 items-center gap-1.5 rounded-[12px] border border-border bg-popover p-2.5 shadow-xl"
        >
          <Input
            autoFocus
            value={saveName}
            maxLength={32}
            onChange={e => setSaveName(e.target.value)}
            onKeyDown={e => {
              if (e.key === 'Enter') handleSaveTheme()
            }}
            placeholder={t('起个主题名（留空自动命名）', 'Theme name (optional)')}
            className="h-8 flex-1 rounded-[7px] text-xs"
          />
          <Button type="button" size="sm" className="h-8 rounded-[7px] px-3 text-xs" onClick={handleSaveTheme}>
            {t('保存', 'Save')}
          </Button>
        </div>
      )}

      {/* 3C. Top Dropdown: Let AI Write a Theme */}
      {topMenu === 'ai' && (
        <div
          data-wx-visual-editor="true"
          className="wx-pop-in fixed top-15 left-1/2 z-[61] flex w-[320px] max-w-[calc(100vw-1rem)] -translate-x-1/2 flex-col gap-2 rounded-[12px] border border-border bg-popover p-3 text-popover-foreground shadow-xl"
        >
          <Input
            value={aiIdea}
            maxLength={140}
            onChange={e => setAiIdea(e.target.value)}
            placeholder={t('想要的风格（如：温暖米白纸张、低饱和灰蓝…）', 'Desired style (e.g. warm cream paper, muted blue…)')}
            className="h-8 rounded-[7px] bg-background text-xs"
          />
          <div className="grid grid-cols-2 gap-1.5">
            <Button type="button" variant="secondary" size="sm" className="h-8 rounded-[7px] text-xs" onClick={() => void handleCopyPrompt()}>
              {copiedPrompt ? <Check className="mr-1 size-3.5 text-primary" /> : <Copy className="mr-1 size-3.5" />}
              {copiedPrompt ? t('已复制', 'Copied') : t('复制提示词', 'Copy Prompt')}
            </Button>
            <Button type="button" variant="outline" size="sm" className="h-8 rounded-[7px] text-xs" onClick={() => void handlePasteClipboard()}>
              <ClipboardPaste className="mr-1 size-3.5" />
              {t('剪贴板导入', 'Paste JSON')}
            </Button>
          </div>
          <textarea
            value={pasteJson}
            onChange={e => setPasteJson(e.target.value)}
            rows={4}
            placeholder={t('或者把 AI 返回的 JSON 粘贴到这里，点下方生效…', 'Or paste AI JSON reply here…')}
            className="wx-scroll w-full resize-y rounded-[8px] border border-border bg-background p-2 font-mono text-[11px] leading-relaxed placeholder:text-muted-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          />
          <div className="flex items-center justify-between gap-1.5">
            <div className="flex items-center gap-1">
              <input
                ref={fileInputRef}
                type="file"
                accept=".json,application/json"
                className="hidden"
                onChange={e => {
                  const file = e.target.files?.[0]
                  if (file) {
                    const reader = new FileReader()
                    reader.onload = () => {
                      if (applyRawThemeText(typeof reader.result === 'string' ? reader.result : '')) {
                        setTopMenu('none')
                      }
                    }
                    reader.readAsText(file)
                  }
                  e.target.value = ''
                }}
              />
              <Button type="button" variant="ghost" size="sm" className="h-7 rounded-md px-2 text-[11px]" onClick={() => fileInputRef.current?.click()}>
                <Upload className="mr-1 size-3" />
                {t('文件', 'File')}
              </Button>
              <Button type="button" variant="ghost" size="sm" className="h-7 rounded-md px-2 text-[11px]" onClick={handleExport}>
                <Download className="mr-1 size-3" />
                {t('导出', 'Export')}
              </Button>
            </div>
            <Button
              type="button"
              size="sm"
              className="h-7 rounded-[7px] px-3 text-xs"
              disabled={!pasteJson.trim()}
              onClick={() => {
                if (applyRawThemeText(pasteJson)) {
                  setPasteJson('')
                  setTopMenu('none')
                }
              }}
            >
              {t('立即生效', 'Apply')}
            </Button>
          </div>
        </div>
      )}

      {/* 4. Contextual Mini Floating Inspector Popover Right Next to Clicked Element */}
      {selected && popoverStyle && (
        <div
          data-wx-visual-editor="true"
          style={popoverStyle}
          className="wx-pop-in wx-scroll fixed z-[60] flex max-h-[calc(100vh-5rem)] flex-col gap-2.5 overflow-y-auto rounded-[12px] border border-border bg-popover/98 p-3 text-popover-foreground shadow-xl backdrop-blur-md"
        >
          <div className="flex items-center justify-between gap-2 border-b border-border/60 pb-1.5">
            <span className="text-xs font-semibold text-foreground">
              {isEn ? selected.zone.labelEn : selected.zone.labelZh}
            </span>
            <div className="flex items-center gap-1">
              {(selected.zone.id === 'sidebar' ||
                selected.zone.id === 'header' ||
                selected.zone.id === 'avatar') && (
                <button
                  type="button"
                  onClick={() => {
                    if (selected.zone.id === 'sidebar') setLayoutOption('sidebarVisibility', 'hide')
                    else if (selected.zone.id === 'header') setLayoutOption('headerVisibility', 'hide')
                    else if (selected.zone.id === 'avatar') setLayoutOption('avatarVisibility', 'none')
                    setSelected(null)
                    showToast('ok', t('已隐藏，点原位置的虚线按钮即可恢复', 'Hidden — click the ghost handle in place to restore'))
                  }}
                  className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground"
                  title={t('隐藏此区域', 'Hide this region')}
                >
                  <EyeOff className="size-3" />
                  {t('隐藏', 'Hide')}
                </button>
              )}
              <button
                type="button"
                onClick={() => setSelected(null)}
                className="rounded p-0.5 text-muted-foreground hover:bg-muted hover:text-foreground"
                aria-label={t('关闭', 'Close')}
              >
                <X className="size-3.5" />
              </button>
            </div>
          </div>

          {selected.zone.id === 'bubble-out' && (
            <div className="flex flex-col gap-2">
              <LiveColorChip
                spec={{token: '--cf-bubble-out-bg', role: 'bubbleOut', labelZh: '气泡底色', labelEn: 'Fill'}}
                value={getTokenHex('--cf-bubble-out-bg')}
                isDark={isDark}
                isEn={isEn}
                onChange={handleLiveColorChange}
              />
              <LiveColorChip
                spec={{token: '--cf-bubble-out-fg', role: 'text', labelZh: '文字颜色', labelEn: 'Text'}}
                value={getTokenHex('--cf-bubble-out-fg')}
                isDark={isDark}
                isEn={isEn}
                onChange={handleLiveColorChange}
              />
              <MiniOptionRow
                label={t('气泡形态', 'Shape')}
                value={layout.bubbleShape}
                options={[
                  {value: 'tail', label: t('弧尾', 'Tail')},
                  {value: 'pointer', label: t('尖角', 'Pointer')},
                  {value: 'rounded', label: t('圆润', 'Round')},
                  {value: 'sharp', label: t('方角', 'Sharp')},
                ]}
                onChange={v => setLayoutOption('bubbleShape', v)}
              />
              {bubbleStyles.length > 0 && (
                <MiniOptionRow
                  label={t('风格', 'Style')}
                  value={bubbleStyle}
                  options={bubbleStyles.map(b => ({value: b.id, label: isEn ? b.label.en : b.label.zh}))}
                  onChange={setBubbleStyle}
                />
              )}
              <MiniOptionRow
                label={t('时间', 'Time')}
                value={layout.timestampStyle}
                options={[
                  {value: 'inline', label: t('内嵌', 'In')},
                  {value: 'outside', label: t('外侧', 'Out')},
                  {value: 'hover', label: t('悬停', 'Hover')},
                ]}
                onChange={v => setLayoutOption('timestampStyle', v)}
              />
            </div>
          )}

          {selected.zone.id === 'bubble-in' && (
            <div className="flex flex-col gap-2">
              <LiveColorChip
                spec={{token: '--cf-bubble-in-bg', role: 'bubbleIn', labelZh: '气泡底色', labelEn: 'Fill'}}
                value={getTokenHex('--cf-bubble-in-bg')}
                isDark={isDark}
                isEn={isEn}
                onChange={handleLiveColorChange}
              />
              <LiveColorChip
                spec={{token: '--cf-bubble-in-fg', role: 'text', labelZh: '文字颜色', labelEn: 'Text', extraTokens: ['--cf-text-primary']}}
                value={getTokenHex('--cf-bubble-in-fg')}
                isDark={isDark}
                isEn={isEn}
                onChange={handleLiveColorChange}
              />
              <MiniOptionRow
                label={t('气泡形态', 'Shape')}
                value={layout.bubbleShape}
                options={[
                  {value: 'tail', label: t('弧尾', 'Tail')},
                  {value: 'pointer', label: t('尖角', 'Pointer')},
                  {value: 'rounded', label: t('圆润', 'Round')},
                  {value: 'sharp', label: t('方角', 'Sharp')},
                ]}
                onChange={v => setLayoutOption('bubbleShape', v)}
              />
              <MiniOptionRow
                label={t('排布', 'Flow')}
                value={layout.messageLayout}
                options={[
                  {value: 'split', label: t('左右', 'Split')},
                  {value: 'stream', label: t('全左流式', 'Stream')},
                ]}
                onChange={v => setLayoutOption('messageLayout', v)}
              />
            </div>
          )}

          {selected.zone.id === 'canvas' && (
            <div className="flex flex-col gap-2">
              <LiveColorChip
                spec={{token: '--cf-bg-canvas', role: 'canvas', labelZh: '画布背景', labelEn: 'Background'}}
                value={getTokenHex('--cf-bg-canvas')}
                isDark={isDark}
                isEn={isEn}
                onChange={handleLiveColorChange}
              />
              {activeSurfaces.length > 0 && (
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="text-[11px] text-muted-foreground">{t('材质', 'Surface')}</span>
                  {activeSurfaces.map(opt => (
                    <button
                      key={opt.id}
                      type="button"
                      title={isEn ? opt.label.en : opt.label.zh}
                      onClick={() => (isDark ? setSurface(opt.id) : setLightSurface(opt.id))}
                      className={cn(
                        'size-5 rounded-full border border-border',
                        activeSurfaceId === opt.id && 'ring-2 ring-primary ring-offset-1 ring-offset-popover',
                      )}
                      style={{background: opt.swatch}}
                    />
                  ))}
                </div>
              )}
              <MiniOptionRow
                label={t('纹理', 'Wallpaper')}
                value={layout.chatWallpaper}
                options={[
                  {value: 'none', label: t('纯色', 'None')},
                  {value: 'dots', label: t('点阵', 'Dots')},
                  {value: 'grid', label: t('方格', 'Grid')},
                  {value: 'pattern', label: t('对话纹', 'Motif')},
                  {value: 'aurora', label: t('柔光', 'Aurora')},
                ]}
                onChange={v => setLayoutOption('chatWallpaper', v)}
              />
              <MiniOptionRow
                label={t('宽度', 'Width')}
                value={layout.timelineWidth}
                options={[
                  {value: 'full', label: t('铺满', 'Full')},
                  {value: 'centered', label: t('居中', 'Centered')},
                ]}
                onChange={v => setLayoutOption('timelineWidth', v)}
              />
              <MiniOptionRow
                label={t('密度', 'Density')}
                value={layout.density}
                options={[
                  {value: 'compact', label: t('紧凑', 'Compact')},
                  {value: 'comfortable', label: t('适中', 'Balanced')},
                  {value: 'spacious', label: t('舒展', 'Spacious')},
                ]}
                onChange={v => setLayoutOption('density', v)}
              />
            </div>
          )}

          {selected.zone.id === 'sidebar' && (
            <div className="flex flex-col gap-2">
              <LiveColorChip
                spec={{token: '--cf-bg-rail', role: 'surface', labelZh: '侧栏底色', labelEn: 'Sidebar Bg'}}
                value={getTokenHex('--cf-bg-rail')}
                isDark={isDark}
                isEn={isEn}
                onChange={handleLiveColorChange}
              />
              <LiveColorChip
                spec={{token: '--cf-selection-bg', role: 'accent', labelZh: '选中高亮', labelEn: 'Selected', extraTokens: ['--cf-accent']}}
                value={getTokenHex('--cf-selection-bg')}
                isDark={isDark}
                isEn={isEn}
                onChange={handleLiveColorChange}
              />
              <MiniOptionRow
                label={t('列表样式', 'Rows')}
                value={layout.contactItemStyle}
                options={[
                  {value: 'card', label: t('卡片', 'Card')},
                  {value: 'compact', label: t('紧凑', 'Compact')},
                  {value: 'minimal', label: t('极简', 'Minimal')},
                ]}
                onChange={v => setLayoutOption('contactItemStyle', v)}
              />
              <MiniOptionRow
                label={t('筛选栏', 'Filters')}
                value={layout.contactFilterStyle}
                options={[
                  {value: 'tabs', label: t('标签', 'Tabs')},
                  {value: 'pills', label: t('胶囊', 'Pills')},
                  {value: 'hidden', label: t('隐藏', 'Hide')},
                ]}
                onChange={v => setLayoutOption('contactFilterStyle', v)}
              />
              <MiniOptionRow
                label={t('位置', 'Side')}
                value={layout.sidebarPosition}
                options={[
                  {value: 'left', label: t('左侧', 'Left')},
                  {value: 'right', label: t('右侧', 'Right')},
                ]}
                onChange={v => setLayoutOption('sidebarPosition', v)}
              />
              <p className="border-t border-border/60 pt-1.5 text-[10.5px] text-muted-foreground">
                {t('提示：直接点击上方筛选标签（全部/未读/群聊/私聊/公众号）可单独隐藏。', 'Tip: click any filter tab directly to hide or restore it.')}
              </p>
            </div>
          )}

          {selected.zone.id === 'composer' && (
            <div className="flex flex-col gap-2">
              <LiveColorChip
                spec={{token: '--cf-composer-bg', role: 'surface', labelZh: '输入区底色', labelEn: 'Composer Bg', extraTokens: ['--cf-bg-elevated']}}
                value={getTokenHex('--cf-composer-bg')}
                isDark={isDark}
                isEn={isEn}
                onChange={handleLiveColorChange}
              />
              <MiniOptionRow
                label={t('形态', 'Style')}
                value={layout.composerStyle}
                options={[
                  {value: 'floating', label: t('胶囊', 'Pill')},
                  {value: 'bar', label: t('贴底', 'Bar')},
                  {value: 'panel', label: t('面板', 'Panel')},
                  {value: 'card', label: t('卡片', 'Card')},
                ]}
                onChange={v => setLayoutOption('composerStyle', v)}
              />
            </div>
          )}

          {selected.zone.id === 'header' && (
            <div className="flex flex-col gap-2">
              <LiveColorChip
                spec={{token: '--cf-header-bg', role: 'surface', labelZh: '顶栏底色', labelEn: 'Header Bg'}}
                value={getTokenHex('--cf-header-bg')}
                isDark={isDark}
                isEn={isEn}
                onChange={handleLiveColorChange}
              />
              <MiniOptionRow
                label={t('样式', 'Style')}
                value={layout.headerStyle}
                options={[
                  {value: 'floating', label: t('悬浮', 'Floating')},
                  {value: 'bar', label: t('通栏', 'Bar')},
                  {value: 'minimal', label: t('精简', 'Minimal')},
                ]}
                onChange={v => setLayoutOption('headerStyle', v)}
              />
            </div>
          )}

          {selected.zone.id === 'nav' && (
            <div className="flex flex-col gap-2">
              <LiveColorChip
                spec={{token: '--cf-rail-bg', role: 'surface', labelZh: '导航底色', labelEn: 'Nav Bg'}}
                value={getTokenHex('--cf-rail-bg')}
                isDark={isDark}
                isEn={isEn}
                onChange={handleLiveColorChange}
              />
              <MiniOptionRow
                label={t('导航位置', 'Position')}
                value={layout.navigation}
                options={[
                  {value: 'rail', label: t('左侧栏', 'Left')},
                  {value: 'sidebar', label: t('列表底', 'Bottom')},
                  {value: 'top', label: t('顶部栏', 'Top')},
                ]}
                onChange={v => setLayoutOption('navigation', v)}
              />
              <MiniOptionRow
                label={t('框架', 'Frame')}
                value={layout.frameStyle}
                options={[
                  {value: 'edge', label: t('贴边', 'Edge')},
                  {value: 'floating', label: t('悬浮卡片', 'Floating')},
                ]}
                onChange={v => setLayoutOption('frameStyle', v)}
              />
              <MiniOptionRow
                label={t('质感', 'Chrome')}
                value={layout.chrome}
                options={[
                  {value: 'flat', label: t('平面', 'Flat')},
                  {value: 'frosted', label: t('毛玻璃', 'Frosted')},
                ]}
                onChange={v => setLayoutOption('chrome', v)}
              />
              <p className="border-t border-border/60 pt-1.5 text-[10.5px] text-muted-foreground">
                {t('提示：直接点击导航栏里的单个图标可单独隐藏或恢复。', 'Tip: click any icon directly on the nav bar to hide or restore it.')}
              </p>
            </div>
          )}

          {selected.zone.id === 'avatar' && (
            <div className="flex flex-col gap-2">
              <MiniOptionRow
                label={t('形状', 'Shape')}
                value={layout.avatarShape}
                options={[
                  {value: 'circle', label: t('圆形', 'Circle')},
                  {value: 'rounded', label: t('圆角', 'Rounded')},
                  {value: 'square', label: t('方正', 'Square')},
                ]}
                onChange={v => setLayoutOption('avatarShape', v)}
              />
              <MiniOptionRow
                label={t('显示', 'Visibility')}
                value={layout.avatarVisibility}
                options={[
                  {value: 'both', label: t('双方', 'Both')},
                  {value: 'incoming', label: t('仅对方', 'Peer')},
                  {value: 'none', label: t('隐藏', 'Hide')},
                ]}
                onChange={v => setLayoutOption('avatarVisibility', v)}
              />
              <MiniOptionRow
                label={t('对齐', 'Align')}
                value={layout.avatarPosition}
                options={[
                  {value: 'bottom', label: t('贴底', 'Bottom')},
                  {value: 'top', label: t('顶对齐', 'Top')},
                ]}
                onChange={v => setLayoutOption('avatarPosition', v)}
              />
            </div>
          )}
        </div>
      )}
    </>,
    document.body,
  )
}

/** Compact inline palette used inside Settings -> Appearance (`chat-appearance.tsx`). */
export function ThemePaletteContent({themeSystem}: {themeSystem: ThemeSystem}) {
  const {t, isEn} = useI18n()
  const {
    theme,
    preference,
    pluginId,
    plugins,
    accents,
    accent,
    setPreference,
    setPlugin,
    setAccent,
    importPluginJson,
    removeCustomPlugin,
    exportActivePluginJson,
  } = themeSystem
  const isDark = theme === 'dark'
  const [feedback, setFeedback] = useState<{tone: 'ok' | 'err'; text: string} | null>(null)
  const [copiedPrompt, setCopiedPrompt] = useState(false)
  const reservedBuiltinIds = plugins.filter(p => p.source !== 'custom').map(p => p.id)

  return (
    <div className="flex flex-col gap-3.5">
      <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-3">
        {plugins.map(plugin => {
          const active = plugin.id === pluginId
          const canvasColor = isDark ? plugin.preview.canvasDark : plugin.preview.canvasLight
          const bubbleColor = isDark
            ? (plugin.preview.bubbleOutDark || plugin.preview.accent)
            : (plugin.preview.bubbleOutLight || plugin.preview.accent)
          return (
            <div
              key={plugin.id}
              role="button"
              tabIndex={0}
              onClick={() => setPlugin(plugin.id)}
              onKeyDown={e => {
                if (e.key === 'Enter' || e.key === ' ') {
                  e.preventDefault()
                  setPlugin(plugin.id)
                }
              }}
              className={cn(
                'flex cursor-pointer items-center gap-2 rounded-[9px] border px-2.5 py-2 text-left transition-colors',
                active ? 'border-primary/50 bg-primary/10' : 'border-border bg-background hover:bg-accent',
              )}
            >
              <span
                className="relative flex size-6 shrink-0 items-center justify-center rounded-md border border-border/80"
                style={{background: canvasColor}}
              >
                <span className="size-3 rounded-full" style={{background: bubbleColor}} />
              </span>
              <span className="min-w-0 flex-1 truncate text-xs font-medium">
                {isEn ? plugin.name.en : plugin.name.zh}
              </span>
              {plugin.source === 'custom' ? (
                <button
                  type="button"
                  onClick={e => {
                    e.stopPropagation()
                    removeCustomPlugin(plugin.id)
                  }}
                  className="rounded p-0.5 text-muted-foreground hover:text-destructive"
                >
                  <Trash2 className="size-3.5" />
                </button>
              ) : active ? (
                <CfCheck className="size-3.5 shrink-0 text-primary" />
              ) : null}
            </div>
          )
        })}
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <div className="grid grid-cols-3 gap-1">
          {([
            ['light', t('浅色', 'Light'), CfSun],
            ['dark', t('深色', 'Dark'), CfMoon],
            ['system', t('跟随', 'Auto'), Monitor],
          ] as const).map(([key, label, Icon]) => (
            <button
              key={key}
              type="button"
              onClick={e => setPreference(key, e)}
              className={cn(
                'inline-flex items-center gap-1 rounded-[7px] border px-2.5 py-1 text-xs font-medium transition-colors',
                preference === key
                  ? 'border-primary/45 bg-primary/12 text-primary'
                  : 'border-border bg-background text-foreground hover:bg-accent',
              )}
            >
              <Icon className="size-3.5" />
              {label}
            </button>
          ))}
        </div>

        <div className="ml-auto flex items-center gap-1">
          <Button
            type="button"
            variant="secondary"
            size="sm"
            className="h-7 rounded-[7px] px-2.5 text-xs"
            onClick={async () => {
              const prompt = buildAiThemePrompt({
                baseThemeJson: exportActivePluginJson(),
                reservedIds: reservedBuiltinIds,
                isEn,
              })
              if (await copyText(prompt)) {
                setCopiedPrompt(true)
                window.setTimeout(() => setCopiedPrompt(false), 1800)
                setFeedback({tone: 'ok', text: t('已复制 AI 主题提示词。', 'Copied AI theme prompt.')})
              }
            }}
          >
            {copiedPrompt ? <Check className="mr-1 size-3 text-primary" /> : <Copy className="mr-1 size-3" />}
            {t('复制 AI 提示词', 'Copy AI Prompt')}
          </Button>
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="h-7 rounded-[7px] px-2.5 text-xs"
            onClick={async () => {
              try {
                const clip = await navigator.clipboard.readText()
                const res = importPluginJson(extractJsonCandidate(clip))
                if (res.ok) {
                  setFeedback({
                    tone: 'ok',
                    text: t('已导入并启用「{name}」。', 'Imported "{name}".', {
                      name: isEn ? res.plugin.name.en : res.plugin.name.zh,
                    }),
                  })
                } else {
                  setFeedback({tone: 'err', text: t('剪贴板中未检测到合法主题 JSON。', 'No valid theme JSON in clipboard.')})
                }
              } catch {
                setFeedback({tone: 'err', text: t('无法读取剪贴板，请在聊天界面点调色盘进入直改模式粘贴。', 'Clipboard read blocked; paste in Visual Studio.')})
              }
            }}
          >
            <ClipboardPaste className="mr-1 size-3" />
            {t('粘贴导入', 'Paste JSON')}
          </Button>
        </div>
      </div>

      {accents.length > 0 && (
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-xs text-muted-foreground">{t('强调色', 'Accent')}</span>
          {accents.map(opt => (
            <button
              key={opt.id}
              type="button"
              title={isEn ? opt.label.en : opt.label.zh}
              onClick={() => setAccent(opt.id)}
              className={cn(
                'size-5 rounded-full transition-transform hover:scale-110',
                accent === opt.id && 'ring-2 ring-foreground ring-offset-2 ring-offset-background',
              )}
              style={{background: opt.swatch}}
            />
          ))}
        </div>
      )}

      <MiniOptionRow
        label={t('全局圆角', 'Radius')}
        value={themeSystem.layout.radiusStyle}
        options={[
          {value: 'default', label: t('默认', 'Auto')},
          {value: 'sharp', label: t('微方', 'Sharp')},
          {value: 'soft', label: t('柔和', 'Soft')},
          {value: 'round', label: t('圆润', 'Round')},
          {value: 'pill', label: t('大圆', 'Pill')},
        ]}
        onChange={v => themeSystem.setLayoutOption('radiusStyle', v)}
      />

      {feedback && (
        <Alert variant={feedback.tone === 'err' ? 'destructive' : 'default'} className="py-2">
          <AlertDescription className="text-xs">{feedback.text}</AlertDescription>
        </Alert>
      )}
    </div>
  )
}

export function ThemePaletteDialog({
  themeSystem,
  open: controlledOpen,
  onOpenChange,
  trigger = true,
}: {
  themeSystem: ThemeSystem
  open?: boolean
  onOpenChange?: (open: boolean) => void
  trigger?: boolean
}) {
  const {t} = useI18n()
  const [uncontrolledOpen, setUncontrolledOpen] = useState(false)
  const isControlled = controlledOpen !== undefined
  const open = isControlled ? controlledOpen : uncontrolledOpen
  const setOpen = useCallback(
    (next: boolean) => {
      if (!isControlled) setUncontrolledOpen(next)
      onOpenChange?.(next)
    },
    [isControlled, onOpenChange],
  )

  const hasHiddenChrome =
    themeSystem.layout.navVisibility === 'hide' ||
    themeSystem.layout.sidebarVisibility === 'hide' ||
    themeSystem.layout.headerVisibility === 'hide'

  useEffect(() => {
    if (!trigger) {
      applyHiddenNavToDom(loadHiddenNavItems())
      applyHiddenFiltersToDom(loadHiddenFilterTabs())
    }
  }, [trigger])

  const restorePill =
    !trigger && !open && hasHiddenChrome && typeof document !== 'undefined'
      ? createPortal(
          <div className="fixed bottom-3 left-3 z-40 flex items-center gap-1 rounded-full border border-border/80 bg-popover/85 px-2 py-1 text-popover-foreground opacity-55 shadow-sm backdrop-blur-sm transition-opacity hover:opacity-100">
            <button
              type="button"
              onClick={() => {
                if (themeSystem.layout.navVisibility === 'hide') themeSystem.setLayoutOption('navVisibility', 'show')
                if (themeSystem.layout.sidebarVisibility === 'hide') themeSystem.setLayoutOption('sidebarVisibility', 'show')
                if (themeSystem.layout.headerVisibility === 'hide') themeSystem.setLayoutOption('headerVisibility', 'show')
              }}
              className="inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-medium hover:bg-accent"
              title={t('恢复隐藏的导航/侧栏/顶栏', 'Restore hidden panels')}
            >
              <Eye className="size-3" />
              {t('恢复面板', 'Show UI')}
            </button>
            <button
              type="button"
              onClick={() => setOpen(true)}
              className="rounded-full p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
              title={t('打开界面直改', 'Open Visual Editor')}
              aria-label={t('打开界面直改', 'Open Visual Editor')}
            >
              <CfArt className="size-3.5" />
            </button>
          </div>,
          document.body,
        )
      : null

  return (
    <>
      {trigger && (
        <Button
          type="button"
          variant="ghost"
          size="icon"
          aria-label={t('直改界面外观', 'Visual Appearance Editor')}
          aria-pressed={open}
          title={t('点选界面直接改外观', 'Click elements on page to edit theme')}
          onClick={() => setOpen(!open)}
          className={cn(
            'size-10 rounded-[12px] text-muted-foreground hover:bg-muted hover:text-foreground',
            open && 'bg-primary/14 text-primary',
          )}
        >
          <CfArt className="size-[19px]" />
        </Button>
      )}
      {restorePill}
      {open && <VisualThemeStudio themeSystem={themeSystem} onClose={() => setOpen(false)} />}
    </>
  )
}
