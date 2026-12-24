import {useEffect, useRef, useState} from 'react'

const MOTION_STORAGE_KEY = 'webui-motion-enabled'
const MOTION_CHANGE_EVENT = 'wx:motion-change'

export interface InteractionOrigin {
  x: number
  y: number
  rect: DOMRect | null
  time: number
}

let initialized = false
let motionEnabledCache: boolean | null = null
let lastOrigin: InteractionOrigin | null = null

function readInitialMotion(): boolean {
  if (typeof window === 'undefined') return true
  try {
    const saved = window.localStorage.getItem(MOTION_STORAGE_KEY)
    if (saved === 'off' || saved === 'false' || saved === '0') return false
    if (saved === 'on' || saved === 'true' || saved === '1') return true
  } catch {
    // Ignore storage access errors
  }
  return !Boolean(window.matchMedia?.('(prefers-reduced-motion: reduce)').matches)
}

function applyMotionAttribute(enabled: boolean) {
  if (typeof document === 'undefined') return
  document.documentElement.setAttribute('data-motion', enabled ? 'on' : 'off')
}

function recordInteraction(event: Event) {
  const target = event.target instanceof HTMLElement ? event.target : null
  const trigger = target?.closest<HTMLElement>(
    'button, a, [role="button"], [role="menuitem"], [role="tab"], [data-message-card], [data-slot="media-attachment"]',
  ) || target
  const rect = trigger && trigger !== document.body && trigger !== document.documentElement
    ? trigger.getBoundingClientRect()
    : null

  let x = window.innerWidth / 2
  let y = window.innerHeight / 2
  if (event instanceof MouseEvent && (event.clientX !== 0 || event.clientY !== 0)) {
    x = event.clientX
    y = event.clientY
  } else if (rect && (rect.width > 0 || rect.height > 0)) {
    x = rect.left + rect.width / 2
    y = rect.top + rect.height / 2
  }
  lastOrigin = {x, y, rect, time: Date.now()}
}

export function initMotionSystem() {
  if (typeof window === 'undefined' || initialized) return
  initialized = true
  motionEnabledCache = readInitialMotion()
  applyMotionAttribute(motionEnabledCache)

  // Track recent pointer/keyboard trigger so dialogs emerge from & collapse back to their source.
  document.addEventListener('pointerdown', recordInteraction, {capture: true, passive: true})
  document.addEventListener('click', recordInteraction, {capture: true, passive: true})
}

export function isMotionEnabled(): boolean {
  if (typeof window === 'undefined') return false
  if (motionEnabledCache === null) {
    initMotionSystem()
  }
  return motionEnabledCache !== false
}

export function setMotionEnabled(enabled: boolean) {
  motionEnabledCache = enabled
  applyMotionAttribute(enabled)
  if (typeof window !== 'undefined') {
    try {
      window.localStorage.setItem(MOTION_STORAGE_KEY, enabled ? 'on' : 'off')
    } catch {
      // Ignore storage errors
    }
    window.dispatchEvent(new CustomEvent(MOTION_CHANGE_EVENT, {detail: enabled}))
  }
}

export function useMotionEnabled(): [boolean, (next: boolean) => void] {
  const [enabled, setEnabled] = useState<boolean>(() => isMotionEnabled())
  useEffect(() => {
    initMotionSystem()
    setEnabled(isMotionEnabled())
    const onChange = () => setEnabled(isMotionEnabled())
    const onStorage = (e: StorageEvent) => {
      if (e.key === MOTION_STORAGE_KEY) {
        motionEnabledCache = readInitialMotion()
        applyMotionAttribute(motionEnabledCache)
        setEnabled(motionEnabledCache)
      }
    }
    window.addEventListener(MOTION_CHANGE_EVENT, onChange)
    window.addEventListener('storage', onStorage)
    return () => {
      window.removeEventListener(MOTION_CHANGE_EVENT, onChange)
      window.removeEventListener('storage', onStorage)
    }
  }, [])
  return [enabled, setMotionEnabled]
}

/** Returns the most recent pointer/click trigger origin within maxAgeMs, or null if stale. */
export function getRecentOrigin(maxAgeMs = 500): InteractionOrigin | null {
  if (!lastOrigin) return null
  if (Date.now() - lastOrigin.time > maxAgeMs) return null
  return lastOrigin
}

/**
 * Computes a restrained CSS offset from the viewport center toward the triggering element,
 * so centered dialogs visibly emerge from the trigger's direction and return along the same vector.
 */
export function computeDialogOriginOffset(origin: InteractionOrigin | null): {x: number; y: number} {
  if (typeof window === 'undefined' || !origin) return {x: 0, y: 12}
  const cx = window.innerWidth / 2
  const cy = window.innerHeight / 2
  const rawX = (origin.x - cx) * 0.24
  const rawY = (origin.y - cy) * 0.24
  const clamp = (v: number, max: number) => Math.max(-max, Math.min(max, Math.round(v)))
  return {
    x: clamp(rawX, 120),
    y: clamp(rawY, 90),
  }
}

export type PresencePhase = 'enter' | 'exit'

/**
 * Keeps an element mounted briefly during close so it can play its symmetric exit animation.
 * When global motion is disabled, unmounts immediately with zero delay.
 */
export function usePresence(open: boolean, exitMs = 165): {mounted: boolean; phase: PresencePhase} {
  const [mounted, setMounted] = useState(open)
  const [phase, setPhase] = useState<PresencePhase>(open ? 'enter' : 'exit')
  const timerRef = useRef<number | null>(null)

  useEffect(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current)
      timerRef.current = null
    }
    if (open) {
      setMounted(true)
      setPhase('enter')
      return
    }
    if (!mounted) return
    if (!isMotionEnabled() || exitMs <= 0) {
      setPhase('exit')
      setMounted(false)
      return
    }
    setPhase('exit')
    timerRef.current = window.setTimeout(() => {
      timerRef.current = null
      setMounted(false)
    }, exitMs)
    return () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current)
        timerRef.current = null
      }
    }
  }, [open, mounted, exitMs])

  return {mounted: open || mounted, phase: open ? 'enter' : phase}
}
