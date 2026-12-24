import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from 'react'
import {createPortal} from 'react-dom'
import {AlertTriangle, Check, HelpCircle, Info} from 'lucide-react'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import {Button} from '@/components/ui/button'
import {useI18n} from '@/lib/i18n'
import {usePresence} from '@/lib/motion'
import {cn} from '@/lib/utils'

export interface ConfirmOptions {
  title?: string
  description: string
  confirmText?: string
  cancelText?: string
  variant?: 'default' | 'destructive'
}

export interface AlertOptions {
  title?: string
  description: string
  confirmText?: string
}

export type ToastTone = 'default' | 'success' | 'error'

interface ActiveDialogRequest {
  mode: 'confirm' | 'alert'
  title?: string
  description: string
  confirmText?: string
  cancelText?: string
  variant: 'default' | 'destructive'
  resolve: (value: boolean) => void
}

interface ToastMessage {
  id: number
  text: string
  tone: ToastTone
}

type DialogListener = (req: ActiveDialogRequest) => void
type ToastListener = (toast: ToastMessage) => void

let dialogListener: DialogListener | null = null
let toastListener: ToastListener | null = null
let toastSeq = 0

/** Custom theme-consistent replacement for window.confirm(). */
export function appConfirm(options: ConfirmOptions | string): Promise<boolean> {
  const normalized: ConfirmOptions = typeof options === 'string' ? {description: options} : options
  if (!dialogListener) {
    return Promise.resolve(false)
  }
  return new Promise<boolean>(resolve => {
    dialogListener?.({
      mode: 'confirm',
      title: normalized.title,
      description: normalized.description,
      confirmText: normalized.confirmText,
      cancelText: normalized.cancelText,
      variant: normalized.variant || 'default',
      resolve,
    })
  })
}

/** Custom theme-consistent replacement for window.alert(). */
export function appAlert(options: AlertOptions | string): Promise<void> {
  const normalized: AlertOptions = typeof options === 'string' ? {description: options} : options
  if (!dialogListener) {
    return Promise.resolve()
  }
  return new Promise<void>(resolve => {
    dialogListener?.({
      mode: 'alert',
      title: normalized.title,
      description: normalized.description,
      confirmText: normalized.confirmText,
      variant: 'default',
      resolve: () => resolve(),
    })
  })
}

/** Subtle floating top-center toast feedback pill. */
export function appToast(text: string, tone: ToastTone = 'default') {
  if (!text || !toastListener) return
  toastListener({id: ++toastSeq, text, tone})
}

interface TooltipState {
  target: HTMLElement
  text: string
  visible: boolean
}

const SHOW_DELAY_MS = 280
const WARM_SHOW_DELAY_MS = 70
const WARM_WINDOW_MS = 380

function findTitleHost(node: EventTarget | null): HTMLElement | null {
  let el = node instanceof HTMLElement ? node : (node instanceof Node ? node.parentElement : null)
  while (el && el !== document.body && el !== document.documentElement) {
    if (el.tagName === 'IFRAME') return null
    if (el.hasAttribute('title') || el.hasAttribute('data-wx-title-suppressed')) {
      return el
    }
    el = el.parentElement
  }
  return null
}

/**
 * Global custom tooltip manager that suppresses ALL browser native HTML `title` tooltips
 * and renders crisp, theme-matching floating tooltips instead.
 */
function GlobalTooltipLayer() {
  const [tip, setTip] = useState<TooltipState | null>(null)
  const lastTipRef = useRef<TooltipState | null>(null)
  if (tip) lastTipRef.current = tip
  const {mounted: tipMounted, phase: tipPhase} = usePresence(Boolean(tip), 120)
  const displayTip = tip || (tipMounted ? lastTipRef.current : null)
  const [pos, setPos] = useState<{left: number; top: number; offsetX: number; offsetY: number} | null>(null)
  const tipRef = useRef<HTMLDivElement>(null)
  const suppressedRef = useRef<{el: HTMLElement; text: string; observer: MutationObserver} | null>(null)
  const timerRef = useRef<number | null>(null)
  const lastHiddenAtRef = useRef(0)
  const lastPointerTypeRef = useRef<string>('mouse')

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current)
      timerRef.current = null
    }
  }, [])

  const restoreSuppressed = useCallback(() => {
    const cur = suppressedRef.current
    if (!cur) return
    suppressedRef.current = null
    cur.observer.disconnect()
    cur.el.removeAttribute('data-wx-title-suppressed')
    // Only restore if still in DOM and React didn't already set a fresh title
    if (cur.el.isConnected && !cur.el.hasAttribute('title') && cur.text) {
      cur.el.setAttribute('title', cur.text)
    }
  }, [])

  const hideTooltip = useCallback((restore = false) => {
    clearTimer()
    setTip(prev => {
      if (prev?.visible) lastHiddenAtRef.current = Date.now()
      return null
    })
    if (restore) restoreSuppressed()
  }, [clearTimer, restoreSuppressed])

  useEffect(() => {
    const suppressTitle = (el: HTMLElement): string => {
      const existing = suppressedRef.current
      if (existing && existing.el === el) {
        const fresh = el.getAttribute('title')
        if (fresh !== null) {
          el.removeAttribute('title')
          existing.text = fresh.trim()
        }
        return existing.text
      }
      restoreSuppressed()
      const raw = (el.getAttribute('title') || '').trim()
      el.removeAttribute('title')
      if (!raw) return ''
      el.setAttribute('data-wx-title-suppressed', '1')
      const observer = new MutationObserver(() => {
        const updated = el.getAttribute('title')
        if (updated === null) return
        el.removeAttribute('title')
        const trimmed = updated.trim()
        if (suppressedRef.current?.el === el) {
          suppressedRef.current.text = trimmed
          setTip(prev => {
            if (!prev || prev.target !== el) return prev
            return trimmed ? {...prev, text: trimmed} : null
          })
        }
      })
      observer.observe(el, {attributes: true, attributeFilter: ['title']})
      suppressedRef.current = {el, text: raw, observer}
      return raw
    }

    const scheduleShow = (el: HTMLElement, text: string, immediate = false) => {
      clearTimer()
      if (!text) {
        setTip(null)
        return
      }
      const isWarm = immediate || (Date.now() - lastHiddenAtRef.current) < WARM_WINDOW_MS
      const delay = immediate ? 40 : isWarm ? WARM_SHOW_DELAY_MS : SHOW_DELAY_MS
      timerRef.current = window.setTimeout(() => {
        timerRef.current = null
        if (!el.isConnected) return
        setTip({target: el, text, visible: true})
      }, delay)
    }

    const onPointerMove = (event: PointerEvent) => {
      lastPointerTypeRef.current = event.pointerType || 'mouse'
    }

    const onMouseOver = (event: MouseEvent) => {
      if (lastPointerTypeRef.current === 'touch') return
      const host = findTitleHost(event.target)
      if (!host) {
        if (suppressedRef.current) hideTooltip(true)
        return
      }
      if (suppressedRef.current?.el === host) {
        // Still inside the same host; refresh text in case React updated title
        const text = suppressTitle(host)
        if (!text) hideTooltip(true)
        return
      }
      const text = suppressTitle(host)
      if (!text) {
        hideTooltip(true)
        return
      }
      scheduleShow(host, text, false)
    }

    const onMouseOut = (event: MouseEvent) => {
      const cur = suppressedRef.current
      if (!cur) return
      const related = event.relatedTarget instanceof Node ? event.relatedTarget : null
      if (related && cur.el.contains(related)) return
      hideTooltip(true)
    }

    const onFocusIn = (event: FocusEvent) => {
      if (lastPointerTypeRef.current === 'touch') return
      const target = event.target instanceof HTMLElement ? event.target : null
      if (!target || !target.matches(':focus-visible')) return
      const host = findTitleHost(target)
      if (!host) return
      const text = suppressTitle(host)
      if (text) scheduleShow(host, text, true)
    }

    const onFocusOut = () => {
      hideTooltip(true)
    }

    const onPointerDown = (event: PointerEvent) => {
      lastPointerTypeRef.current = event.pointerType || 'mouse'
      // Hide tooltip immediately on click/tap, but keep native title suppressed until mouseout
      hideTooltip(false)
    }

    const onScrollOrKey = () => {
      hideTooltip(false)
    }

    const onBlur = () => {
      hideTooltip(true)
    }

    document.addEventListener('pointermove', onPointerMove, true)
    document.addEventListener('mouseover', onMouseOver, true)
    document.addEventListener('mouseout', onMouseOut, true)
    document.addEventListener('focusin', onFocusIn, true)
    document.addEventListener('focusout', onFocusOut, true)
    document.addEventListener('pointerdown', onPointerDown, true)
    document.addEventListener('keydown', onScrollOrKey, true)
    window.addEventListener('scroll', onScrollOrKey, true)
    window.addEventListener('resize', onScrollOrKey)
    window.addEventListener('blur', onBlur)
    return () => {
      clearTimer()
      restoreSuppressed()
      document.removeEventListener('pointermove', onPointerMove, true)
      document.removeEventListener('mouseover', onMouseOver, true)
      document.removeEventListener('mouseout', onMouseOut, true)
      document.removeEventListener('focusin', onFocusIn, true)
      document.removeEventListener('focusout', onFocusOut, true)
      document.removeEventListener('pointerdown', onPointerDown, true)
      document.removeEventListener('keydown', onScrollOrKey, true)
      window.removeEventListener('scroll', onScrollOrKey, true)
      window.removeEventListener('resize', onScrollOrKey)
      window.removeEventListener('blur', onBlur)
    }
  }, [clearTimer, hideTooltip, restoreSuppressed])

  useLayoutEffect(() => {
    if (!tip || !tip.target.isConnected) return
    const el = tipRef.current
    const rect = tip.target.getBoundingClientRect()
    if (rect.width === 0 && rect.height === 0) return
    const margin = 8
    const gap = 8
    const width = el?.offsetWidth || 120
    const height = el?.offsetHeight || 28
    const vw = window.innerWidth
    const vh = window.innerHeight

    // Sidebar icon rail: place cleanly to the right of the icon (emerges from left, retracts back left)
    const isLeftRail = rect.left < 76 && rect.width <= 56 && rect.height <= 56
    if (isLeftRail && rect.right + gap + width + margin <= vw) {
      const left = rect.right + gap
      const top = Math.min(vh - height - margin, Math.max(margin, rect.top + (rect.height - height) / 2))
      setPos({left, top, offsetX: -6, offsetY: 0})
      return
    }

    // Default: centered above target (rises from below, retracts back down); flip below if near top edge
    const preferTop = rect.top - gap - height >= margin
    const top = preferTop
      ? rect.top - gap - height
      : Math.min(vh - height - margin, rect.bottom + gap)
    const centeredLeft = rect.left + (rect.width - width) / 2
    const left = Math.min(Math.max(margin, vw - width - margin), Math.max(margin, centeredLeft))
    setPos({left, top, offsetX: 0, offsetY: preferTop ? 5 : -5})
  }, [tip])

  if (!tipMounted || !displayTip || typeof document === 'undefined') return null

  return createPortal(
    <div
      ref={tipRef}
      role="tooltip"
      data-phase={tipPhase}
      style={{
        left: pos ? `${pos.left}px` : '-9999px',
        top: pos ? `${pos.top}px` : '-9999px',
        visibility: pos ? 'visible' : 'hidden',
        ['--wx-tip-x' as string]: `${pos?.offsetX ?? 0}px`,
        ['--wx-tip-y' as string]: `${pos?.offsetY ?? 5}px`,
      }}
      className="wx-tip-motion wx-popover-surface pointer-events-none fixed z-[85] max-w-[280px] select-none rounded-[8px] border border-border/80 bg-popover px-2.5 py-1 text-[12px] font-medium leading-snug text-popover-foreground shadow-lg break-words"
    >
      {displayTip.text}
    </div>,
    document.body,
  )
}

export function AppFeedbackProvider({children}: {children: ReactNode}) {
  const {t} = useI18n()
  const [queue, setQueue] = useState<ActiveDialogRequest[]>([])
  const [toast, setToast] = useState<ToastMessage | null>(null)
  const lastToastRef = useRef<ToastMessage | null>(null)
  if (toast) lastToastRef.current = toast
  const {mounted: toastMounted, phase: toastPhase} = usePresence(Boolean(toast), 150)
  const displayToast = toast || (toastMounted ? lastToastRef.current : null)
  const toastTimer = useRef<number | null>(null)

  useEffect(() => {
    dialogListener = req => {
      setQueue(prev => [...prev, req])
    }
    toastListener = msg => {
      setToast(msg)
      if (toastTimer.current !== null) window.clearTimeout(toastTimer.current)
      toastTimer.current = window.setTimeout(() => {
        toastTimer.current = null
        setToast(prev => (prev?.id === msg.id ? null : prev))
      }, 2000)
    }
    return () => {
      dialogListener = null
      toastListener = null
      if (toastTimer.current !== null) {
        window.clearTimeout(toastTimer.current)
        toastTimer.current = null
      }
    }
  }, [])

  const active = queue[0] || null

  const settle = useCallback((accepted: boolean) => {
    setQueue(prev => {
      const [head, ...rest] = prev
      if (head) head.resolve(accepted)
      return rest
    })
  }, [])

  return (
    <>
      {children}
      <GlobalTooltipLayer />

      {active && (
        <Dialog
          open={true}
          onOpenChange={open => {
            if (!open) settle(false)
          }}
        >
          <DialogContent
            showCloseButton={false}
            className="w-[min(92vw,24rem)] max-w-none gap-4 rounded-[14px] border border-border/80 bg-popover p-5 text-popover-foreground shadow-xl sm:max-w-[24rem]"
          >
            <DialogHeader className="flex-row items-start gap-3 text-left">
              <div
                className={cn(
                  'mt-0.5 flex size-9 shrink-0 items-center justify-center rounded-full',
                  active.variant === 'destructive'
                    ? 'bg-destructive/15 text-destructive'
                    : active.mode === 'alert'
                      ? 'bg-primary/15 text-primary'
                      : 'bg-primary/15 text-primary',
                )}
              >
                {active.variant === 'destructive' ? (
                  <AlertTriangle className="size-4" />
                ) : active.mode === 'alert' ? (
                  <Info className="size-4" />
                ) : (
                  <HelpCircle className="size-4" />
                )}
              </div>
              <div className="min-w-0 flex-1 space-y-1">
                <DialogTitle className="text-[15px] font-semibold leading-snug">
                  {active.title || (active.mode === 'alert' ? t('提示', 'Notice') : t('请确认', 'Confirm'))}
                </DialogTitle>
                <DialogDescription className="text-[13px] leading-relaxed text-muted-foreground whitespace-pre-wrap break-words">
                  {active.description}
                </DialogDescription>
              </div>
            </DialogHeader>
            <DialogFooter className="flex-row justify-end gap-2">
              {active.mode === 'confirm' && (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  autoFocus={active.variant === 'destructive'}
                  onClick={() => settle(false)}
                >
                  {active.cancelText || t('取消', 'Cancel')}
                </Button>
              )}
              <Button
                type="button"
                variant={active.variant === 'destructive' ? 'destructive' : 'default'}
                size="sm"
                autoFocus={active.variant !== 'destructive'}
                onClick={() => settle(true)}
              >
                {active.confirmText || t('确定', 'Confirm')}
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      )}

      {toastMounted && displayToast && typeof document !== 'undefined' && createPortal(
        <div
          role="status"
          aria-live="polite"
          data-phase={toastPhase}
          className="wx-toast-motion wx-popover-surface pointer-events-none fixed top-5 left-1/2 z-[90] flex items-center gap-1.5 rounded-full border border-border/80 bg-popover px-3.5 py-1.5 text-[12.5px] font-medium text-popover-foreground shadow-lg"
        >
          {displayToast.tone === 'success' && <Check className="size-3.5 shrink-0 text-success" />}
          {displayToast.tone === 'error' && <AlertTriangle className="size-3.5 shrink-0 text-destructive" />}
          <span>{displayToast.text}</span>
        </div>,
        document.body,
      )}
    </>
  )
}
