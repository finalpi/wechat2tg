export interface MediaDimensions {
  width: number
  height: number
}

export interface ScrollAnchorSnapshot {
  viewport: HTMLElement
  height: number
  top: number
  bottom: number
  vpTop: number
  vpHeight: number
  scrollTop: number
  distFromBottom: number
}

interface ViewportScrollState {
  lastTop: number
  dir: 'up' | 'down' | 'idle'
  lastUpAt: number
}

const VIEWPORT_SELECTOR = '[data-slot="message-scroller-viewport"]'
const UP_SCROLL_GRACE_MS = 1200
const BOTTOM_PIN_THRESHOLD_PX = 16
const MAX_CACHED_DIMS = 1000

const viewportStates = new WeakMap<HTMLElement, ViewportScrollState>()
const mediaDimCache = new Map<string, MediaDimensions>()

export function findMessageViewport(node: Element | null): HTMLElement | null {
  return node?.closest<HTMLElement>(VIEWPORT_SELECTOR) ?? null
}

/** Track user scroll direction on the message viewport without React re-renders. */
export function trackViewportScrollDirection(viewport: HTMLElement): () => void {
  const state: ViewportScrollState = {
    lastTop: viewport.scrollTop,
    dir: 'idle',
    lastUpAt: 0,
  }
  viewportStates.set(viewport, state)

  const onScroll = () => {
    const currentTop = viewport.scrollTop
    const diff = currentTop - state.lastTop
    if (diff < -1) {
      state.dir = 'up'
      state.lastUpAt = performance.now()
    } else if (diff > 1) {
      state.dir = 'down'
    }
    state.lastTop = currentTop
  }

  viewport.addEventListener('scroll', onScroll, {passive: true})
  return () => {
    viewport.removeEventListener('scroll', onScroll)
    viewportStates.delete(viewport)
  }
}

function isScrollingUp(viewport: HTMLElement): boolean {
  const state = viewportStates.get(viewport)
  if (!state) return false
  if (state.dir === 'up') return true
  return state.lastUpAt > 0 && performance.now() - state.lastUpAt < UP_SCROLL_GRACE_MS
}

export function captureScrollAnchor(host: HTMLElement | null): ScrollAnchorSnapshot | null {
  if (!host) return null
  const viewport = findMessageViewport(host)
  if (!viewport) return null
  const hostRect = host.getBoundingClientRect()
  const vpRect = viewport.getBoundingClientRect()
  return {
    viewport,
    height: hostRect.height,
    top: hostRect.top,
    bottom: hostRect.bottom,
    vpTop: vpRect.top,
    vpHeight: vpRect.height,
    scrollTop: viewport.scrollTop,
    distFromBottom: viewport.scrollHeight - viewport.scrollTop - viewport.clientHeight,
  }
}

export function compensateScrollAnchorDelta(snapshot: ScrollAnchorSnapshot | null, delta: number): void {
  if (!snapshot || Math.abs(delta) < 0.5) return
  const {viewport} = snapshot
  if (!viewport.isConnected) return
  // Do not interfere when pinned to the bottom (auto-scroll follows bottom) or at very top.
  if (snapshot.distFromBottom <= BOTTOM_PIN_THRESHOLD_PX) return
  if (snapshot.scrollTop <= 0) return

  const aboveOrAtTopEdge = snapshot.top < snapshot.vpTop + 4
  const upperDuringUpScroll = isScrollingUp(viewport) && snapshot.top < snapshot.vpTop + snapshot.vpHeight * 0.7
  if (!aboveOrAtTopEdge && !upperDuringUpScroll) return

  const nextTop = Math.max(0, viewport.scrollTop + delta)
  viewport.scrollTop = nextTop
  const state = viewportStates.get(viewport)
  if (state) state.lastTop = viewport.scrollTop
}

export function compensateScrollAnchor(host: HTMLElement | null, snapshot: ScrollAnchorSnapshot | null): void {
  if (!host || !snapshot) return
  const newHeight = host.getBoundingClientRect().height
  compensateScrollAnchorDelta(snapshot, newHeight - snapshot.height)
}

export function fitPreviewDimensions(width: number, height: number, emoji: boolean): MediaDimensions | null {
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) return null
  const maxW = emoji ? 160 : 384
  const maxH = emoji ? 160 : 320
  const scale = Math.min(1, maxW / width, maxH / height)
  return {
    width: Math.max(1, Math.round(width * scale)),
    height: Math.max(1, Math.round(height * scale)),
  }
}

export function getCachedMediaSize(key: string): MediaDimensions | null {
  return mediaDimCache.get(key) ?? null
}

export function setCachedMediaSize(key: string, dims: MediaDimensions): void {
  if (dims.width <= 0 || dims.height <= 0) return
  if (mediaDimCache.has(key)) mediaDimCache.delete(key)
  else if (mediaDimCache.size >= MAX_CACHED_DIMS) {
    const oldest = mediaDimCache.keys().next().value
    if (oldest !== undefined) mediaDimCache.delete(oldest)
  }
  mediaDimCache.set(key, dims)
}

/** Decode an image URL offscreen and measure its natural dimensions before mounting it. */
export function decodeImageSize(url: string, signal?: AbortSignal): Promise<MediaDimensions | null> {
  return new Promise(resolve => {
    if (signal?.aborted) {resolve(null); return}
    const img = new Image()
    img.decoding = 'async'
    let settled = false
    const finish = (dims: MediaDimensions | null) => {
      if (settled) return
      settled = true
      signal?.removeEventListener('abort', onAbort)
      img.onload = null
      img.onerror = null
      resolve(dims)
    }
    const onAbort = () => finish(null)
    signal?.addEventListener('abort', onAbort, {once: true})
    img.onload = () => {
      const dims = img.naturalWidth > 0 && img.naturalHeight > 0
        ? {width: img.naturalWidth, height: img.naturalHeight}
        : null
      if (typeof img.decode === 'function') {
        img.decode().then(() => finish(dims), () => finish(dims))
      } else {
        finish(dims)
      }
    }
    img.onerror = () => finish(null)
    img.src = url
  })
}
