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

const VIEWPORT_SELECTOR = '[data-slot="message-scroller-viewport"]'
const BOTTOM_PIN_THRESHOLD_PX = 20
const MAX_CACHED_DIMS = 600
const DIMS_STORAGE_KEY = 'wx2tg-media-dims-v1'

const mediaDimCache = new Map<string, MediaDimensions>()
let persistTimer: number | null = null
let nativeAnchoringCache: boolean | null = null

function loadPersistedDims(): void {
  if (typeof window === 'undefined' || !window.localStorage) return
  try {
    const raw = window.localStorage.getItem(DIMS_STORAGE_KEY)
    if (!raw) return
    const parsed = JSON.parse(raw)
    if (!Array.isArray(parsed)) return
    for (const item of parsed) {
      if (
        Array.isArray(item) &&
        typeof item[0] === 'string' &&
        typeof item[1] === 'number' &&
        typeof item[2] === 'number' &&
        item[1] > 0 &&
        item[2] > 0
      ) {
        mediaDimCache.set(item[0], {width: item[1], height: item[2]})
      }
    }
  } catch {
    // Ignore corrupt or unavailable localStorage
  }
}

function schedulePersistDims(): void {
  if (typeof window === 'undefined' || !window.localStorage) return
  if (persistTimer !== null) return
  persistTimer = window.setTimeout(() => {
    persistTimer = null
    try {
      const entries: Array<[string, number, number]> = []
      for (const [k, v] of mediaDimCache.entries()) {
        entries.push([k, v.width, v.height])
      }
      window.localStorage.setItem(DIMS_STORAGE_KEY, JSON.stringify(entries))
    } catch {
      // Ignore quota errors
    }
  }, 600)
}

loadPersistedDims()

/**
 * Chromium and Firefox support native compositor-thread CSS Scroll Anchoring
 * (`overflow-anchor: auto`), which adjusts scroll position atomically during
 * layout without interrupting wheel/trackpad momentum scrolling.
 */
export function supportsNativeScrollAnchoring(): boolean {
  if (nativeAnchoringCache !== null) return nativeAnchoringCache
  nativeAnchoringCache =
    typeof CSS !== 'undefined' &&
    typeof CSS.supports === 'function' &&
    CSS.supports('overflow-anchor', 'auto')
  return nativeAnchoringCache
}

export function findMessageViewport(node: Element | null): HTMLElement | null {
  return node?.closest<HTMLElement>(VIEWPORT_SELECTOR) ?? null
}

/** Kept as a safe no-op export for backwards compatibility. */
export function trackViewportScrollDirection(_viewport: HTMLElement): () => void {
  return () => {}
}

export function captureScrollAnchor(host: HTMLElement | null): ScrollAnchorSnapshot | null {
  // When native CSS scroll anchoring is active, avoid layout reads and JS scrollTop mutations
  // during async media loads so browser wheel/trackpad momentum stays 100% uninterrupted.
  if (supportsNativeScrollAnchoring()) return null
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
  if (supportsNativeScrollAnchoring()) return
  if (!snapshot || Math.abs(delta) < 0.5) return
  const {viewport} = snapshot
  if (!viewport.isConnected) return
  if (snapshot.distFromBottom <= BOTTOM_PIN_THRESHOLD_PX) return
  if (snapshot.scrollTop <= 0) return

  // Safari fallback: ONLY compensate when the resized item is strictly ABOVE the visible
  // viewport. Never mutate scrollTop for items already inside the viewport, otherwise
  // scrolling up feels yanked downward.
  if (snapshot.bottom > snapshot.vpTop + 2) return

  viewport.scrollTop = Math.max(0, viewport.scrollTop + delta)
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
  const existing = mediaDimCache.get(key)
  if (existing && existing.width === dims.width && existing.height === dims.height) return
  if (mediaDimCache.has(key)) mediaDimCache.delete(key)
  else if (mediaDimCache.size >= MAX_CACHED_DIMS) {
    const oldest = mediaDimCache.keys().next().value
    if (oldest !== undefined) mediaDimCache.delete(oldest)
  }
  mediaDimCache.set(key, dims)
  schedulePersistDims()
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
