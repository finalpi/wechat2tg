import {flushSync} from 'react-dom'

export type ResolvedTheme = 'light' | 'dark'
export type ThemePreference = 'system' | 'light' | 'dark'

export interface ThemeTransitionPoint {
  x: number
  y: number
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

export const THEME_RIPPLE_DURATION_MS = 450
export const THEME_RIPPLE_EASING = 'cubic-bezier(0.4, 0, 0.2, 1)'
const REDUCED_MOTION_DURATION_MS = 150

let activeTransition: ViewTransitionLike | null = null
let reducedMotionTimer: number | null = null

export function computeMaxRippleRadius(x: number, y: number, viewportWidth: number, viewportHeight: number): number {
  return Math.hypot(Math.max(x, viewportWidth - x), Math.max(y, viewportHeight - y))
}

function elementCenter(el: EventTarget | null | undefined): ThemeTransitionPoint | null {
  if (!el || typeof HTMLElement === 'undefined' || !(el instanceof HTMLElement)) return null
  const rect = el.getBoundingClientRect()
  if (rect.width === 0 && rect.height === 0) return null
  return {
    x: rect.left + rect.width / 2,
    y: rect.top + rect.height / 2,
  }
}

export function resolveTransitionOrigin(
  trigger?: ThemeTransitionTrigger,
  fallbackElement?: HTMLElement | null,
): ThemeTransitionPoint {
  const viewportFallback: ThemeTransitionPoint = {
    x: window.innerWidth / 2,
    y: window.innerHeight / 2,
  }

  if (!trigger) {
    return elementCenter(fallbackElement) ?? viewportFallback
  }

  if (typeof HTMLElement !== 'undefined' && trigger instanceof HTMLElement) {
    return elementCenter(trigger) ?? elementCenter(fallbackElement) ?? viewportFallback
  }

  if ('x' in trigger && 'y' in trigger && typeof trigger.x === 'number' && typeof trigger.y === 'number') {
    return {x: trigger.x, y: trigger.y}
  }

  const touch =
    ('changedTouches' in trigger && trigger.changedTouches && trigger.changedTouches.length > 0
      ? trigger.changedTouches[0]
      : undefined) ??
    ('touches' in trigger && trigger.touches && trigger.touches.length > 0 ? trigger.touches[0] : undefined)

  if (touch && Number.isFinite(touch.clientX) && Number.isFinite(touch.clientY)) {
    return {x: touch.clientX, y: touch.clientY}
  }

  if ('clientX' in trigger && 'clientY' in trigger && typeof trigger.clientX === 'number' && typeof trigger.clientY === 'number') {
    const isKeyboardActivation =
      ('detail' in trigger && trigger.detail === 0 && trigger.clientX === 0 && trigger.clientY === 0) ||
      (trigger.clientX === 0 && trigger.clientY === 0)
    if (!isKeyboardActivation && Number.isFinite(trigger.clientX) && Number.isFinite(trigger.clientY)) {
      return {x: trigger.clientX, y: trigger.clientY}
    }
  }

  if ('currentTarget' in trigger) {
    const center = elementCenter(trigger.currentTarget)
    if (center) return center
  }
  if ('target' in trigger) {
    const center = elementCenter(trigger.target)
    if (center) return center
  }

  return elementCenter(fallbackElement) ?? viewportFallback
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

export interface CircularThemeTransitionOptions {
  currentTheme: ResolvedTheme
  nextTheme: ResolvedTheme
  trigger?: ThemeTransitionTrigger
  fallbackElement?: HTMLElement | null
  /** Set `false` for programmatic syncs (e.g. Telegram host themeChanged) to apply immediately. */
  animate?: boolean
  durationMs?: number
  easing?: string
  applyDom: (theme: ResolvedTheme) => void
  commitState: () => void
}

/**
 * Executes a Telegram / VitePress style circular-ripple theme transition using
 * the View Transitions API, with automatic reduced-motion and non-VT fallbacks.
 *
 * - Light -> Dark: new dark snapshot expands from `0 -> R` on top.
 * - Dark -> Light: old dark snapshot shrinks from `R -> 0` on top, revealing light underneath.
 */
export function runCircularThemeTransition({
  currentTheme,
  nextTheme,
  trigger,
  fallbackElement,
  animate = true,
  durationMs = THEME_RIPPLE_DURATION_MS,
  easing = THEME_RIPPLE_EASING,
  applyDom,
  commitState,
}: CircularThemeTransitionOptions): boolean {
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

  // Prevent rapid double-clicks from stacking or inverting z-index layers.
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
    if (prefersReducedMotion) {
      if (reducedMotionTimer !== null) window.clearTimeout(reducedMotionTimer)
      root.setAttribute('data-theme-transition', 'reduced')
      applyDom(nextTheme)
      commitState()
      reducedMotionTimer = window.setTimeout(() => {
        root.removeAttribute('data-theme-transition')
        reducedMotionTimer = null
      }, REDUCED_MOTION_DURATION_MS + 20)
    } else {
      applyDom(nextTheme)
      commitState()
    }
    return true
  }

  const {x, y} = resolveTransitionOrigin(trigger, fallbackElement)
  const maxRadius = computeMaxRippleRadius(x, y, window.innerWidth, window.innerHeight)
  const isToDark = nextTheme === 'dark'

  root.setAttribute('data-theme-transition', isToDark ? 'to-dark' : 'to-light')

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

  const clipPath = [`circle(0px at ${x}px ${y}px)`, `circle(${maxRadius}px at ${x}px ${y}px)`]
  const pseudoElement = isToDark ? '::view-transition-new(root)' : '::view-transition-old(root)'

  transition.ready
    .then(() => {
      root.animate(
        {
          clipPath: isToDark ? clipPath : [...clipPath].reverse(),
        },
        {
          duration: durationMs,
          easing,
          fill: 'both',
          pseudoElement,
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
