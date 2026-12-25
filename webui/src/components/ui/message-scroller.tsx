"use client"

import * as React from "react"
import { ArrowDownIcon } from "lucide-react"
import { cn } from "@/lib/utils"
import { useI18n } from "@/lib/i18n"
import { Button } from "@/components/ui/button"

/**
 * Lightweight, O(1) Web IM message scroller inspired by Telegram Web & Discord:
 * - Native CSS Scroll Anchoring (`overflow-anchor: auto`) on the viewport so off-screen
 *   media loading above never interrupts wheel/trackpad momentum.
 * - Zero per-item `getBoundingClientRect()` loops on `scroll` events.
 * - Strict bottom-pin state machine: any upward user intent immediately disengages
 *   auto-follow so late image/content resizes never yank the user back down.
 * - Synchronous pre-paint prepend anchor restoration with zero redundant scrollTop writes
 *   when native anchoring already preserved the exact position.
 */

const BOTTOM_EDGE_THRESHOLD = 24
const TOP_LOAD_THRESHOLD = 320
const UPWARD_KEYS = new Set(["ArrowUp", "PageUp", "Home"])

interface ScrollEdgeState {
  start: boolean
  end: boolean
}

interface PrependAnchor {
  messageId: string
  viewportTop: number
  prevScrollHeight: number
  prevScrollTop: number
}

interface ScrollToMessageOptions {
  align?: "start" | "center" | "end" | "nearest"
  behavior?: ScrollBehavior
  scrollMargin?: number
}

interface ScrollerContextValue {
  viewportRef: React.MutableRefObject<HTMLDivElement | null>
  contentRef: React.MutableRefObject<HTMLDivElement | null>
  setViewportElement: (el: HTMLDivElement | null) => void
  setContentElement: (el: HTMLDivElement | null) => void
  registerMessage: (id: string, el: HTMLElement | null) => void
  scrollToEnd: (opts?: { behavior?: ScrollBehavior }) => boolean
  scrollToStart: (opts?: { behavior?: ScrollBehavior }) => boolean
  scrollToMessage: (id: string, opts?: ScrollToMessageOptions) => boolean
  capturePrependAnchor: () => void
  restorePrependAnchor: () => void
  handleUserUpwardIntent: () => void
  handleScrollEvent: () => void
  setOnReachStart: (cb: (() => void) | undefined) => void
  subscribeEdgeState: (listener: () => void) => () => void
  getEdgeState: () => ScrollEdgeState
  subscribePendingScroll: (listener: () => void) => () => void
  getPendingScroll: () => boolean
}

const ScrollerContext = React.createContext<ScrollerContextValue | null>(null)

function useScrollerContext(): ScrollerContextValue {
  const ctx = React.useContext(ScrollerContext)
  if (!ctx) throw new Error("useMessageScroller must be used within a MessageScrollerProvider.")
  return ctx
}

function MessageScrollerProvider({
  children,
  autoScroll = false,
  defaultScrollPosition = "end",
}: {
  children: React.ReactNode
  autoScroll?: boolean
  defaultScrollPosition?: "start" | "end"
}) {
  const viewportRef = React.useRef<HTMLDivElement | null>(null)
  const contentRef = React.useRef<HTMLDivElement | null>(null)
  const messageElementsRef = React.useRef(new Map<string, HTMLElement>())

  const autoScrollRef = React.useRef(autoScroll)
  autoScrollRef.current = autoScroll

  const followBottomRef = React.useRef(defaultScrollPosition === "end" && autoScroll)
  const initialAppliedRef = React.useRef(defaultScrollPosition !== "end")
  const pendingScrollRef = React.useRef(defaultScrollPosition === "end")
  const lastScrollTopRef = React.useRef(0)
  const lastViewportHeightRef = React.useRef(0)
  const lastTouchYRef = React.useRef<number | null>(null)
  const reachStartTriggeredRef = React.useRef(false)
  const onReachStartRef = React.useRef<(() => void) | undefined>(undefined)
  const prependAnchorRef = React.useRef<PrependAnchor | null>(null)
  const scrollRafRef = React.useRef<number | null>(null)
  const programmaticScrollUntilRef = React.useRef(0)

  const edgeStateRef = React.useRef<ScrollEdgeState>({ start: false, end: false })
  const edgeListenersRef = React.useRef(new Set<() => void>())
  const pendingListenersRef = React.useRef(new Set<() => void>())

  const emitEdgeState = React.useCallback((next: ScrollEdgeState) => {
    const prev = edgeStateRef.current
    if (prev.start === next.start && prev.end === next.end) return
    edgeStateRef.current = next
    edgeListenersRef.current.forEach(fn => fn())
  }, [])

  const clearPendingScroll = React.useCallback(() => {
    if (!pendingScrollRef.current) return
    pendingScrollRef.current = false
    pendingListenersRef.current.forEach(fn => fn())
  }, [])

  /**
   * Keeps the bottom edge of the chat anchored when the viewport height shrinks/expands
   * (e.g. mobile soft keyboard opening/closing, or composer growing/shrinking):
   * - Keyboard opens (height shrinks by delta > 0): shifts scrollTop UP by delta so messages move up above the composer.
   * - Keyboard closes (height grows by delta < 0): shifts scrollTop BACK DOWN by |delta| symmetrically.
   */
  const syncViewportHeight = React.useCallback(() => {
    const vp = viewportRef.current
    if (!vp) return false
    const nextHeight = vp.clientHeight
    const prevHeight = lastViewportHeightRef.current
    if (nextHeight <= 0) return false
    if (prevHeight <= 0) {
      lastViewportHeightRef.current = nextHeight
      return false
    }
    const delta = prevHeight - nextHeight
    if (Math.abs(delta) <= 1) return false
    lastViewportHeightRef.current = nextHeight
    if (!initialAppliedRef.current) return false

    const maxTop = Math.max(0, vp.scrollHeight - nextHeight)
    programmaticScrollUntilRef.current = performance.now() + 180

    if (followBottomRef.current && autoScrollRef.current) {
      if (Math.abs(vp.scrollTop - maxTop) > 0.5) {
        vp.scrollTop = maxTop
      }
      lastScrollTopRef.current = vp.scrollTop
      emitEdgeState({ start: maxTop > BOTTOM_EDGE_THRESHOLD, end: false })
      return true
    }

    // Preserve the bottom-most visible message relative to the composer edge:
    // +delta pushes content up when keyboard opens; -delta brings it back down when keyboard closes.
    const baseTop = lastScrollTopRef.current
    const target = Math.max(0, Math.min(maxTop, baseTop + delta))
    if (Math.abs(vp.scrollTop - target) > 0.5) {
      vp.scrollTop = target
    }
    lastScrollTopRef.current = vp.scrollTop
    const distBottom = vp.scrollHeight - vp.scrollTop - nextHeight
    emitEdgeState({
      start: vp.scrollTop > BOTTOM_EDGE_THRESHOLD,
      end: distBottom > 80 && !followBottomRef.current,
    })
    return true
  }, [emitEdgeState])

  const computeAndCommitEdge = React.useCallback(
    (allowReengageBottom: boolean) => {
      const vp = viewportRef.current
      if (!vp) return
      // Handle viewport resize (e.g. mobile keyboard open/close) BEFORE inspecting scroll delta
      // so a browser-clamped scrollTop on keyboard close never falsely disengages followBottom.
      if (syncViewportHeight()) return
      const top = vp.scrollTop
      const distBottom = vp.scrollHeight - top - vp.clientHeight
      const scrolledUp = top < lastScrollTopRef.current - 1
      const scrolledDown = top > lastScrollTopRef.current + 0.5
      const inProgrammatic = performance.now() < programmaticScrollUntilRef.current
      lastScrollTopRef.current = top

      if (scrolledUp && !inProgrammatic) {
        followBottomRef.current = false
      } else if (allowReengageBottom && autoScrollRef.current && distBottom <= BOTTOM_EDGE_THRESHOLD && scrolledDown) {
        followBottomRef.current = true
      }

      const showEndButton = distBottom > 80 && !followBottomRef.current
      emitEdgeState({
        start: top > BOTTOM_EDGE_THRESHOLD,
        end: showEndButton,
      })

      // Auto-load older messages smoothly when scrolling upward near the top edge.
      if (initialAppliedRef.current && !pendingScrollRef.current && top <= TOP_LOAD_THRESHOLD && scrolledUp) {
        if (!reachStartTriggeredRef.current) {
          reachStartTriggeredRef.current = true
          onReachStartRef.current?.()
        }
      } else if (top > TOP_LOAD_THRESHOLD + 80) {
        reachStartTriggeredRef.current = false
      }
    },
    [emitEdgeState, syncViewportHeight]
  )

  const scrollToEnd = React.useCallback(
    ({ behavior = "auto" }: { behavior?: ScrollBehavior } = {}) => {
      const vp = viewportRef.current
      if (!vp) return false
      followBottomRef.current = autoScrollRef.current
      const target = Math.max(0, vp.scrollHeight - vp.clientHeight)
      programmaticScrollUntilRef.current = performance.now() + (behavior === "smooth" ? 450 : 60)
      if (behavior === "auto") {
        vp.scrollTop = target
      } else {
        vp.scrollTo({ top: target, behavior: "smooth" })
      }
      lastScrollTopRef.current = vp.scrollTop
      emitEdgeState({ start: target > BOTTOM_EDGE_THRESHOLD, end: false })
      return true
    },
    [emitEdgeState]
  )

  const scrollToStart = React.useCallback(
    ({ behavior = "auto" }: { behavior?: ScrollBehavior } = {}) => {
      const vp = viewportRef.current
      if (!vp) return false
      followBottomRef.current = false
      programmaticScrollUntilRef.current = performance.now() + (behavior === "smooth" ? 450 : 60)
      if (behavior === "auto") vp.scrollTop = 0
      else vp.scrollTo({ top: 0, behavior: "smooth" })
      lastScrollTopRef.current = vp.scrollTop
      computeAndCommitEdge(false)
      return true
    },
    [computeAndCommitEdge]
  )

  const scrollToMessage = React.useCallback(
    (id: string, opts: ScrollToMessageOptions = {}) => {
      const vp = viewportRef.current
      const el = messageElementsRef.current.get(id)
      if (!vp || !el || !vp.contains(el)) return false
      followBottomRef.current = false
      const { align = "center", behavior = "auto", scrollMargin = 0 } = opts
      const vpRect = vp.getBoundingClientRect()
      const elRect = el.getBoundingClientRect()
      const elTopInScroll = elRect.top - vpRect.top + vp.scrollTop

      let nextTop = elTopInScroll - scrollMargin
      if (align === "center") {
        nextTop = elTopInScroll - (vp.clientHeight - elRect.height) / 2 - scrollMargin
      } else if (align === "end") {
        nextTop = elTopInScroll - vp.clientHeight + elRect.height + scrollMargin
      } else if (align === "nearest") {
        const elBottom = elTopInScroll + elRect.height
        if (elTopInScroll >= vp.scrollTop && elBottom <= vp.scrollTop + vp.clientHeight) {
          return true
        }
        nextTop = elTopInScroll < vp.scrollTop ? elTopInScroll - scrollMargin : elBottom - vp.clientHeight + scrollMargin
      }

      const clamped = Math.max(0, Math.min(nextTop, Math.max(0, vp.scrollHeight - vp.clientHeight)))
      programmaticScrollUntilRef.current = performance.now() + (behavior === "smooth" ? 500 : 80)
      if (behavior === "auto") vp.scrollTop = clamped
      else vp.scrollTo({ top: clamped, behavior: "smooth" })
      lastScrollTopRef.current = vp.scrollTop
      computeAndCommitEdge(false)
      return true
    },
    [computeAndCommitEdge]
  )

  const capturePrependAnchor = React.useCallback(() => {
    const vp = viewportRef.current
    if (!vp) return
    const vpTop = vp.getBoundingClientRect().top
    let chosen: { id: string; top: number } | null = null
    // Pick the first visible numeric message element inside the viewport.
    const nodes = vp.querySelectorAll<HTMLElement>('[data-message-id]')
    for (let i = 0; i < nodes.length; i++) {
      const el = nodes[i]
      const mid = el.dataset.messageId || ""
      if (!/^\d+$/.test(mid)) continue
      const rect = el.getBoundingClientRect()
      if (rect.bottom > vpTop + 2) {
        chosen = { id: mid, top: rect.top - vpTop }
        break
      }
    }
    if (chosen) {
      prependAnchorRef.current = {
        messageId: chosen.id,
        viewportTop: chosen.top,
        prevScrollHeight: vp.scrollHeight,
        prevScrollTop: vp.scrollTop,
      }
    } else {
      prependAnchorRef.current = {
        messageId: "",
        viewportTop: 0,
        prevScrollHeight: vp.scrollHeight,
        prevScrollTop: vp.scrollTop,
      }
    }
  }, [])

  const restorePrependAnchor = React.useCallback(() => {
    const anchor = prependAnchorRef.current
    if (!anchor) return
    prependAnchorRef.current = null
    const vp = viewportRef.current
    if (!vp) return

    // Reset auto-load latch so the user can keep scrolling up into the next older page.
    reachStartTriggeredRef.current = false

    const el = anchor.messageId ? messageElementsRef.current.get(anchor.messageId) : null
    if (el && vp.contains(el)) {
      const vpTop = vp.getBoundingClientRect().top
      const currentTop = el.getBoundingClientRect().top - vpTop
      const drift = currentTop - anchor.viewportTop
      // If native CSS overflow-anchor already kept the anchor pixel-locked, do NOT write
      // scrollTop so active wheel/trackpad momentum stays 100% uninterrupted.
      if (Math.abs(drift) > 0.5) {
        programmaticScrollUntilRef.current = performance.now() + 60
        vp.scrollTop = Math.max(0, vp.scrollTop + drift)
        lastScrollTopRef.current = vp.scrollTop
      }
      return
    }

    const deltaH = vp.scrollHeight - anchor.prevScrollHeight
    if (deltaH > 0.5) {
      const expectedTop = anchor.prevScrollTop + deltaH
      if (Math.abs(vp.scrollTop - expectedTop) > 0.5) {
        programmaticScrollUntilRef.current = performance.now() + 60
        vp.scrollTop = expectedTop
        lastScrollTopRef.current = vp.scrollTop
      }
    }
  }, [])

  const handleUserUpwardIntent = React.useCallback(() => {
    followBottomRef.current = false
  }, [])

  const handleScrollEvent = React.useCallback(() => {
    if (scrollRafRef.current !== null) return
    scrollRafRef.current = window.requestAnimationFrame(() => {
      scrollRafRef.current = null
      computeAndCommitEdge(true)
    })
  }, [computeAndCommitEdge])

  const applyInitialScrollIfNeeded = React.useCallback(() => {
    const vp = viewportRef.current
    if (!vp) return
    if (vp.clientHeight > 0 && lastViewportHeightRef.current <= 0) {
      lastViewportHeightRef.current = vp.clientHeight
    }
    if (!initialAppliedRef.current) {
      initialAppliedRef.current = true
      if (defaultScrollPosition === "end") {
        followBottomRef.current = autoScrollRef.current
        vp.scrollTop = Math.max(0, vp.scrollHeight - vp.clientHeight)
        lastScrollTopRef.current = vp.scrollTop
      }
      clearPendingScroll()
      computeAndCommitEdge(false)
    }
  }, [defaultScrollPosition, clearPendingScroll, computeAndCommitEdge])

  const setViewportElement = React.useCallback(
    (el: HTMLDivElement | null) => {
      viewportRef.current = el
      if (el) applyInitialScrollIfNeeded()
    },
    [applyInitialScrollIfNeeded]
  )

  const setContentElement = React.useCallback((el: HTMLDivElement | null) => {
    contentRef.current = el
  }, [])

  const registerMessage = React.useCallback((id: string, el: HTMLElement | null) => {
    if (el) messageElementsRef.current.set(id, el)
    else messageElementsRef.current.delete(id)
  }, [])

  const setOnReachStart = React.useCallback((cb: (() => void) | undefined) => {
    onReachStartRef.current = cb
  }, [])

  // Observe BOTH viewport (keyboard open/close, composer resize) and content (new messages/media).
  // Viewport height changes adjust scrollTop synchronously in the same frame so messages glide up
  // when the mobile keyboard opens and glide back down symmetrically when it closes.
  React.useEffect(() => {
    const content = contentRef.current
    const vp = viewportRef.current
    if (!content || !vp || typeof ResizeObserver === "undefined") return

    if (vp.clientHeight > 0) {
      lastViewportHeightRef.current = vp.clientHeight
    }

    let frame = 0
    const observer = new ResizeObserver(entries => {
      const viewportResized = entries.some(entry => entry.target === vp)
      if (viewportResized && syncViewportHeight()) {
        return
      }
      window.cancelAnimationFrame(frame)
      frame = window.requestAnimationFrame(() => {
        if (!initialAppliedRef.current) {
          applyInitialScrollIfNeeded()
          return
        }
        if (syncViewportHeight()) return
        if (followBottomRef.current && autoScrollRef.current) {
          const target = Math.max(0, vp.scrollHeight - vp.clientHeight)
          if (Math.abs(vp.scrollTop - target) > 1) {
            programmaticScrollUntilRef.current = performance.now() + 60
            vp.scrollTop = target
            lastScrollTopRef.current = vp.scrollTop
          }
          emitEdgeState({ start: target > BOTTOM_EDGE_THRESHOLD, end: false })
        } else {
          computeAndCommitEdge(false)
        }
      })
    })
    observer.observe(vp)
    observer.observe(content)
    return () => {
      window.cancelAnimationFrame(frame)
      observer.disconnect()
    }
  }, [applyInitialScrollIfNeeded, computeAndCommitEdge, emitEdgeState, syncViewportHeight])

  React.useLayoutEffect(() => {
    applyInitialScrollIfNeeded()
  }, [applyInitialScrollIfNeeded])

  React.useEffect(() => {
    if (autoScroll && followBottomRef.current) {
      scrollToEnd({ behavior: "auto" })
    }
  }, [autoScroll, scrollToEnd])

  React.useEffect(() => {
    return () => {
      if (scrollRafRef.current !== null) window.cancelAnimationFrame(scrollRafRef.current)
    }
  }, [])

  const subscribeEdgeState = React.useCallback((listener: () => void) => {
    edgeListenersRef.current.add(listener)
    return () => {
      edgeListenersRef.current.delete(listener)
    }
  }, [])

  const getEdgeState = React.useCallback(() => edgeStateRef.current, [])

  const subscribePendingScroll = React.useCallback((listener: () => void) => {
    pendingListenersRef.current.add(listener)
    return () => {
      pendingListenersRef.current.delete(listener)
    }
  }, [])

  const getPendingScroll = React.useCallback(() => pendingScrollRef.current, [])

  // Touch upward-drag helper stored in ref via context value
  void lastTouchYRef

  const value = React.useMemo<ScrollerContextValue>(
    () => ({
      viewportRef,
      contentRef,
      setViewportElement,
      setContentElement,
      registerMessage,
      scrollToEnd,
      scrollToStart,
      scrollToMessage,
      capturePrependAnchor,
      restorePrependAnchor,
      handleUserUpwardIntent,
      handleScrollEvent,
      setOnReachStart,
      subscribeEdgeState,
      getEdgeState,
      subscribePendingScroll,
      getPendingScroll,
    }),
    [
      setViewportElement,
      setContentElement,
      registerMessage,
      scrollToEnd,
      scrollToStart,
      scrollToMessage,
      capturePrependAnchor,
      restorePrependAnchor,
      handleUserUpwardIntent,
      handleScrollEvent,
      setOnReachStart,
      subscribeEdgeState,
      getEdgeState,
      subscribePendingScroll,
      getPendingScroll,
    ]
  )

  return <ScrollerContext.Provider value={value}>{children}</ScrollerContext.Provider>
}

function useMessageScroller() {
  const { scrollToEnd, scrollToStart, scrollToMessage, capturePrependAnchor, restorePrependAnchor } =
    useScrollerContext()
  return React.useMemo(
    () => ({ scrollToEnd, scrollToStart, scrollToMessage, capturePrependAnchor, restorePrependAnchor }),
    [scrollToEnd, scrollToStart, scrollToMessage, capturePrependAnchor, restorePrependAnchor]
  )
}

function useMessageScrollerScrollable() {
  const { subscribeEdgeState, getEdgeState } = useScrollerContext()
  return React.useSyncExternalStore(subscribeEdgeState, getEdgeState, getEdgeState)
}

function MessageScroller({
  className,
  children,
  ...props
}: React.ComponentProps<"div">) {
  const { subscribePendingScroll, getPendingScroll } = useScrollerContext()
  const pending = React.useSyncExternalStore(subscribePendingScroll, getPendingScroll, getPendingScroll)
  return (
    <div
      data-slot="message-scroller"
      data-pending-scroll={pending ? "" : undefined}
      className={cn(
        "group/message-scroller relative flex size-full min-h-0 flex-col overflow-hidden",
        className
      )}
      {...props}
    >
      {children}
    </div>
  )
}

function MessageScrollerViewport({
  className,
  children,
  ref,
  onScroll,
  onWheel,
  onTouchStart,
  onTouchMove,
  onKeyDown,
  onReachStart,
  ...props
}: React.ComponentProps<"div"> & { onReachStart?: () => void }) {
  const {
    setViewportElement,
    handleScrollEvent,
    handleUserUpwardIntent,
    setOnReachStart,
    subscribePendingScroll,
    getPendingScroll,
  } = useScrollerContext()
  const pending = React.useSyncExternalStore(subscribePendingScroll, getPendingScroll, getPendingScroll)
  const touchStartY = React.useRef<number | null>(null)

  setOnReachStart(onReachStart)
  React.useEffect(() => () => setOnReachStart(undefined), [setOnReachStart])

  const mergedRef = React.useCallback(
    (node: HTMLDivElement | null) => {
      setViewportElement(node)
      if (typeof ref === "function") ref(node)
      else if (ref && "current" in ref) (ref as React.MutableRefObject<HTMLDivElement | null>).current = node
    },
    [ref, setViewportElement]
  )

  return (
    <div
      ref={mergedRef}
      role="region"
      tabIndex={0}
      data-slot="message-scroller-viewport"
      data-pending-scroll={pending ? "" : undefined}
      onScroll={e => {
        handleScrollEvent()
        onScroll?.(e)
      }}
      onWheel={e => {
        if (e.deltaY < 0) handleUserUpwardIntent()
        onWheel?.(e)
      }}
      onTouchStart={e => {
        touchStartY.current = e.touches[0]?.clientY ?? null
        onTouchStart?.(e)
      }}
      onTouchMove={e => {
        const y = e.touches[0]?.clientY
        if (y !== undefined && touchStartY.current !== null && y > touchStartY.current + 2) {
          // Swiping finger down = scrolling viewport upward toward older messages.
          handleUserUpwardIntent()
        }
        if (y !== undefined) touchStartY.current = y
        onTouchMove?.(e)
      }}
      onKeyDown={e => {
        if (UPWARD_KEYS.has(e.key)) handleUserUpwardIntent()
        onKeyDown?.(e)
      }}
      className={cn(
        "size-full min-h-0 min-w-0 overflow-y-auto overscroll-contain contain-content [overflow-anchor:auto] data-[pending-scroll]:invisible",
        className
      )}
      {...props}
    >
      {children}
    </div>
  )
}

function MessageScrollerContent({
  className,
  children,
  ref,
  ...props
}: React.ComponentProps<"div">) {
  const { setContentElement } = useScrollerContext()
  const mergedRef = React.useCallback(
    (node: HTMLDivElement | null) => {
      setContentElement(node)
      if (typeof ref === "function") ref(node)
      else if (ref && "current" in ref) (ref as React.MutableRefObject<HTMLDivElement | null>).current = node
    },
    [ref, setContentElement]
  )

  return (
    <div
      ref={mergedRef}
      role="log"
      aria-relevant="additions"
      data-slot="message-scroller-content"
      className={cn("flex h-max min-h-full flex-col gap-8", className)}
      {...props}
    >
      {children}
      {/* Non-anchoring tail sentinel so bottom spacing never hijacks CSS scroll-anchoring */}
      <div aria-hidden="true" className="h-px shrink-0 [overflow-anchor:none]" />
    </div>
  )
}

function MessageScrollerItem({
  messageId,
  className,
  children,
  ref,
  ...props
}: React.ComponentProps<"div"> & { messageId?: string; scrollAnchor?: boolean }) {
  const { registerMessage } = useScrollerContext()
  const prevNodeRef = React.useRef<HTMLDivElement | null>(null)

  const mergedRef = React.useCallback(
    (node: HTMLDivElement | null) => {
      if (messageId) {
        if (node) registerMessage(messageId, node)
        else if (prevNodeRef.current) registerMessage(messageId, null)
      }
      prevNodeRef.current = node
      if (typeof ref === "function") ref(node)
      else if (ref && "current" in ref) (ref as React.MutableRefObject<HTMLDivElement | null>).current = node
    },
    [messageId, ref, registerMessage]
  )

  return (
    <div
      ref={mergedRef}
      data-slot="message-scroller-item"
      data-message-id={messageId}
      className={cn("min-w-0 shrink-0", className)}
      {...props}
    >
      {children}
    </div>
  )
}

function MessageScrollerButton({
  direction = "end",
  className,
  children,
  variant = "secondary",
  size = "sm",
  ...props
}: React.ComponentProps<typeof Button> & {
  direction?: "start" | "end"
  behavior?: ScrollBehavior
}) {
  const { t } = useI18n()
  const { scrollToEnd, scrollToStart } = useMessageScroller()
  const state = useMessageScrollerScrollable()
  const active = direction === "start" ? state.start : state.end

  return (
    <Button
      type="button"
      variant={variant}
      size={size}
      data-slot="message-scroller-button"
      data-direction={direction}
      data-active={active ? "true" : "false"}
      aria-hidden={!active}
      tabIndex={active ? 0 : -1}
      onClick={e => {
        props.onClick?.(e)
        if (e.defaultPrevented) return
        e.currentTarget.blur()
        if (direction === "start") scrollToStart({ behavior: "smooth" })
        else scrollToEnd({ behavior: "smooth" })
      }}
      className={cn(
        "absolute left-1/2 -translate-x-1/2 rounded-full border border-border bg-card px-3 text-xs font-medium text-foreground shadow-sm transition-[transform,opacity] duration-200 hover:bg-muted hover:text-foreground data-[active=false]:pointer-events-none data-[active=false]:scale-95 data-[active=false]:opacity-0 data-[active=true]:translate-y-0 data-[active=true]:scale-100 data-[active=true]:opacity-100 data-[direction=end]:bottom-4 data-[direction=end]:data-[active=false]:translate-y-3 data-[direction=start]:top-4 data-[direction=start]:data-[active=false]:-translate-y-3",
        className
      )}
      {...props}
    >
      {children ?? (
        <span className="inline-flex items-center gap-1.5">
          <ArrowDownIcon className={cn("size-3.5", direction === "start" && "rotate-180")} />
          <span>{direction === "end" ? t("跳到最新", "Jump to latest") : t("最早消息", "Earliest")}</span>
        </span>
      )}
    </Button>
  )
}

export {
  MessageScrollerProvider,
  MessageScroller,
  MessageScrollerViewport,
  MessageScrollerContent,
  MessageScrollerItem,
  MessageScrollerButton,
  useMessageScroller,
  useMessageScrollerScrollable,
}
