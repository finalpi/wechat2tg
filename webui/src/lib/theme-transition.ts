import {flushSync} from 'react-dom'

export type ResolvedTheme = 'light' | 'dark'
export type ThemePreference = 'system' | 'light' | 'dark'

export interface ThemeTransitionPoint {
  x: number
  y: number
}

export interface ThemeTransitionRect {
  left: number
  top: number
  width: number
  height: number
}

export type ThemeTransitionTrigger =
  | MouseEvent
  | PointerEvent
  | TouchEvent
  | {
      clientX?: number
      clientY?: number
      detail?: number
      currentTarget?: EventTarget | null
      target?: EventTarget | null
      changedTouches?: ArrayLike<{clientX: number; clientY: number}>
      touches?: ArrayLike<{clientX: number; clientY: number}>
      nativeEvent?: Event
    }
  | HTMLElement
  | ThemeTransitionRect
  | ThemeTransitionPoint
  | null
  | undefined

interface ViewTransitionLike {
  ready: Promise<void>
  finished: Promise<void>
  updateCallbackDone?: Promise<void>
  skipTransition?: () => void
}

type DocumentWithViewTransition = Document & {
  startViewTransition?: (callback: () => void | Promise<void>) => ViewTransitionLike
}

type TelegramHapticWindow = Window & {
  Telegram?: {
    WebApp?: {
      HapticFeedback?: {
        impactOccurred?: (style: 'light' | 'medium' | 'heavy' | 'rigid' | 'soft') => void
      }
    }
  }
}

export const COS30 = Math.cos(Math.PI / 6)
export const SIN30 = 0.5
export const BAND_WIDTH_PX = 110
export const FRAME_STEPS = 24
export const THEME_BLINDS_DURATION_MS = 820

let activeTransition: ViewTransitionLike | null = null

function clamp(value: number, min: number, max: number): number {
  return value < min ? min : value > max ? max : value
}

function easeOutCubic(u: number): number {
  const inv = 1 - u
  return 1 - inv * inv * inv
}

function rectCenter(rect: ThemeTransitionRect | null | undefined): ThemeTransitionPoint | null {
  if (!rect) return null
  if (rect.width === 0 && rect.height === 0) return null
  return {
    x: rect.left + rect.width / 2,
    y: rect.top + rect.height / 2,
  }
}

function elementCenter(el: EventTarget | null | undefined): ThemeTransitionPoint | null {
  if (!el || typeof HTMLElement === 'undefined' || !(el instanceof HTMLElement)) return null
  return rectCenter(el.getBoundingClientRect())
}

function isRectLike(value: unknown): value is ThemeTransitionRect {
  return (
    Boolean(value) &&
    typeof value === 'object' &&
    'left' in (value as object) &&
    'top' in (value as object) &&
    'width' in (value as object) &&
    'height' in (value as object) &&
    typeof (value as ThemeTransitionRect).left === 'number' &&
    typeof (value as ThemeTransitionRect).top === 'number' &&
    typeof (value as ThemeTransitionRect).width === 'number' &&
    typeof (value as ThemeTransitionRect).height === 'number'
  )
}

/**
 * Always prioritizes the trigger button's `boundingRect` center over raw click
 * coordinates so keyboard Enter/Space activations originate cleanly from the
 * button, falling back to the top-right corner `(W, 0)` when no anchor exists.
 */
export function resolveTransitionOrigin(
  trigger?: ThemeTransitionTrigger,
  fallbackElement?: HTMLElement | null,
): ThemeTransitionPoint {
  const topRightFallback: ThemeTransitionPoint = {
    x: window.innerWidth,
    y: 0,
  }

  if (!trigger) {
    return elementCenter(fallbackElement) ?? topRightFallback
  }

  if (typeof HTMLElement !== 'undefined' && trigger instanceof HTMLElement) {
    return elementCenter(trigger) ?? elementCenter(fallbackElement) ?? topRightFallback
  }

  if (isRectLike(trigger)) {
    return rectCenter(trigger) ?? elementCenter(fallbackElement) ?? topRightFallback
  }

  if ('currentTarget' in trigger) {
    const center = elementCenter(trigger.currentTarget)
    if (center) return center
  }
  if ('target' in trigger) {
    const center = elementCenter(trigger.target)
    if (center) return center
  }

  const fallbackCenter = elementCenter(fallbackElement)
  if (fallbackCenter) return fallbackCenter

  if ('x' in trigger && 'y' in trigger && typeof trigger.x === 'number' && typeof trigger.y === 'number') {
    return {x: trigger.x, y: trigger.y}
  }

  return topRightFallback
}

/**
 * Pre-generates 25 `clip-path: polygon(...)` keyframes (steps `0..24`) for the
 * 30° diagonal louver wave sweeping outward from the origin band.
 */
export function buildDiagonalBlindsFrames(
  viewportWidth: number,
  viewportHeight: number,
  originX: number,
  originY: number,
  steps = FRAME_STEPS,
): string[] {
  const acrossSpan = viewportWidth * SIN30 + viewportHeight * COS30
  const alongStart = -viewportHeight * SIN30 - 2
  const alongEnd = viewportWidth * COS30 + 2

  const bands = Math.max(6, Math.round(acrossSpan / BAND_WIDTH_PX))
  const pitch = acrossSpan / bands

  const originAcross = originX * SIN30 + originY * COS30
  const originBand = clamp(Math.floor(originAcross / pitch), 0, bands - 1)
  const stagger = 0.5 / Math.max(originBand, bands - 1 - originBand, 1)

  const toScreen = (across: number, along: number): string => {
    const x = across * SIN30 + along * COS30
    const y = across * COS30 - along * SIN30
    return `${x.toFixed(1)}px ${y.toFixed(1)}px`
  }

  const frames: string[] = []
  for (let step = 0; step <= steps; step++) {
    const t = step / steps
    const points: string[] = []
    for (let b = 0; b < bands; b++) {
      const local = clamp((t - Math.abs(b - originBand) * stagger) * 2, 0, 1)
      const centre = (b + 0.5) * pitch
      const half = (pitch / 2 + 1) * easeOutCubic(local)
      const a0 = centre - half
      const a1 = centre + half
      points.push(
        toScreen(a0, alongStart),
        toScreen(a0, alongEnd),
        toScreen(a1, alongEnd),
        toScreen(a1, alongStart),
      )
    }
    frames.push(`polygon(${points.join(', ')})`)
  }
  return frames
}

function triggerLightHaptic(trigger?: ThemeTransitionTrigger): void {
  try {
    const tgHaptic = (window as TelegramHapticWindow).Telegram?.WebApp?.HapticFeedback
    if (typeof tgHaptic?.impactOccurred === 'function') {
      tgHaptic.impactOccurred('light')
      return
    }
    const isTouch =
      Boolean(trigger && typeof trigger === 'object' && ('touches' in trigger || 'changedTouches' in trigger)) ||
      (typeof window !== 'undefined' && window.matchMedia?.('(pointer: coarse)').matches)
    if (isTouch && typeof navigator !== 'undefined' && typeof navigator.vibrate === 'function') {
      navigator.vibrate(8)
    }
  } catch {
    // Haptics are optional and must never block theme switching.
  }
}

export function isThemeTransitionRunning(): boolean {
  return activeTransition !== null
}

export interface ThemeTransitionOptions {
  currentTheme: ResolvedTheme
  nextTheme: ResolvedTheme
  trigger?: ThemeTransitionTrigger
  fallbackElement?: HTMLElement | null
  /** Set `false` for programmatic syncs (e.g. Telegram host themeChanged) to apply immediately. */
  animate?: boolean
  durationMs?: number
  applyDom: (theme: ResolvedTheme) => void
  commitState: () => void
}

/**
 * Executes a 30° diagonal blinds wave theme transition via the View Transitions
 * API, with automatic reduced-motion and non-VT instant fallbacks.
 */
export function runThemeTransition({
  currentTheme,
  nextTheme,
  trigger,
  fallbackElement,
  animate = true,
  durationMs = THEME_BLINDS_DURATION_MS,
  applyDom,
  commitState,
}: ThemeTransitionOptions): boolean {
  const root = document.documentElement

  if (nextTheme === currentTheme) {
    commitState()
    return false
  }

  if (!animate) {
    if (activeTransition) {
      try {
        activeTransition.skipTransition?.()
      } catch {
        // Ignore already-finished transition errors.
      }
      activeTransition = null
      root.removeAttribute('data-theme-transition')
    }
    applyDom(nextTheme)
    commitState()
    return true
  }

  // Prevent rapid double-clicks from stacking transitions.
  if (activeTransition) {
    return false
  }

  triggerLightHaptic(trigger)

  const prefersReducedMotion =
    typeof window !== 'undefined' &&
    Boolean(window.matchMedia?.('(prefers-reduced-motion: reduce)').matches)

  const doc = document as DocumentWithViewTransition
  const supportsViewTransition = typeof doc.startViewTransition === 'function'

  if (prefersReducedMotion || !supportsViewTransition) {
    applyDom(nextTheme)
    commitState()
    return true
  }

  const {x: originX, y: originY} = resolveTransitionOrigin(trigger, fallbackElement)
  const frames = buildDiagonalBlindsFrames(window.innerWidth, window.innerHeight, originX, originY)

  root.setAttribute('data-theme-transition', 'blinds')

  let transition: ViewTransitionLike
  try {
    transition = doc.startViewTransition!(() => {
      applyDom(nextTheme)
      flushSync(() => {
        commitState()
      })
    })
  } catch {
    root.removeAttribute('data-theme-transition')
    applyDom(nextTheme)
    commitState()
    return true
  }

  activeTransition = transition

  transition.ready
    .then(() => {
      root.animate(
        {clipPath: frames},
        {
          duration: durationMs,
          easing: 'linear',
          fill: 'both',
          pseudoElement: '::view-transition-new(root)',
        },
      )
    })
    .catch(() => {
      // Transition was skipped or aborted; cleanup runs in `finished`.
    })

  transition.finished
    .catch(() => undefined)
    .finally(() => {
      if (activeTransition === transition) {
        activeTransition = null
      }
      root.removeAttribute('data-theme-transition')
    })

  return true
}
