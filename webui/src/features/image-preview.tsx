import {useCallback, useEffect, useLayoutEffect, useRef, useState} from 'react'
import {RotateCw, ZoomIn, ZoomOut} from 'lucide-react'
import {CfDownload, CfRemove} from '@/components/campfire-icons'
import {Dialog, DialogContent, DialogTitle, DialogTrigger} from '@/components/ui/dialog'
import {clampImagePan, imageLayout} from '@/lib/image-viewer'
import {isMotionEnabled} from '@/lib/motion'
import {fitPreviewDimensions, type MediaDimensions} from '@/lib/scroll-anchor'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

const MIN_ZOOM = 0.5
const MAX_ZOOM = 6

function clampZoom(value: number): number {
  return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, Math.round(value * 100) / 100))
}

export function ImagePreview({url, name, emoji = false, intrinsicSize, animateReveal = false, open: controlledOpen, onOpenChange, onError}: {
  url: string; name: string; emoji?: boolean; intrinsicSize?: MediaDimensions | null; animateReveal?: boolean; open?: boolean; onOpenChange?: (open: boolean) => void; onError?: () => void
}) {
  const {t} = useI18n()
  const [uncontrolledOpen, setUncontrolledOpen] = useState(false)
  const open = controlledOpen !== undefined ? controlledOpen : uncontrolledOpen
  const setOpen = (next: boolean) => {
    if (controlledOpen === undefined) setUncontrolledOpen(next)
    onOpenChange?.(next)
  }
  const [zoom, setZoom] = useState(1)
  const [rotation, setRotation] = useState(0)
  const [pan, setPan] = useState({x: 0, y: 0})
  const [dragging, setDragging] = useState(false)
  const [pinching, setPinching] = useState(false)
  const [size, setSize] = useState(() => intrinsicSize && intrinsicSize.width > 0 && intrinsicSize.height > 0 ? intrinsicSize : {width: 1, height: 1})
  const fitted = intrinsicSize ? fitPreviewDimensions(intrinsicSize.width, intrinsicSize.height, emoji) : null
  const [viewport, setViewport] = useState({width: 1, height: 1})
  const [stage, setStage] = useState<HTMLDivElement | null>(null)
  const [closing, setClosing] = useState(false)
  const thumbImgRef = useRef<HTMLImageElement>(null)
  const heroImgRef = useRef<HTMLImageElement>(null)
  const enteredRef = useRef(false)
  const closingRef = useRef(false)
  const zoomRef = useRef(zoom)
  zoomRef.current = zoom
  const panRef = useRef(pan)
  panRef.current = pan
  const rotationRef = useRef(rotation)
  rotationRef.current = rotation
  const sizeRef = useRef(size)
  sizeRef.current = size
  const viewportRef = useRef(viewport)
  viewportRef.current = viewport
  const pointersRef = useRef(new Map<number, {x: number; y: number}>())
  const pinchRef = useRef<{
    startDist: number
    startZoom: number
    startPan: {x: number; y: number}
    startMidX: number
    startMidY: number
  } | null>(null)
  const drag = useRef<{x: number; y: number; left: number; top: number; moved: boolean; pointerId: number} | null>(null)
  const suppressClick = useRef(false)

  const applyZoomAroundPoint = useCallback((nextZoomRaw: number, clientX?: number, clientY?: number) => {
    const curZoom = zoomRef.current
    const nextZoom = clampZoom(nextZoomRaw)
    if (nextZoom === curZoom) return
    const vp = viewportRef.current
    const curSize = sizeRef.current
    const curRot = rotationRef.current
    const nextLayout = imageLayout(
      curSize.width,
      curSize.height,
      Math.max(1, vp.width - 96),
      Math.max(1, vp.height - 64),
      nextZoom,
      curRot,
    )
    const curPan = panRef.current
    const ratio = nextZoom / Math.max(0.01, curZoom)
    const anchorX = clientX !== undefined ? clientX - vp.width / 2 : 0
    const anchorY = clientY !== undefined ? clientY - vp.height / 2 : 0
    const rawX = anchorX - (anchorX - curPan.x) * ratio
    const rawY = anchorY - (anchorY - curPan.y) * ratio
    const nextPan = clampImagePan(rawX, rawY, nextLayout.boundsWidth, nextLayout.boundsHeight, vp.width, vp.height)
    zoomRef.current = nextZoom
    panRef.current = nextPan
    setZoom(nextZoom)
    setPan(nextPan)
  }, [])

  const stepZoom = useCallback((factor: number) => {
    applyZoomAroundPoint(zoomRef.current * factor)
  }, [applyZoomAroundPoint])

  const resetZoom = useCallback(() => {
    zoomRef.current = 1
    panRef.current = {x: 0, y: 0}
    setZoom(1)
    setPan({x: 0, y: 0})
  }, [])

  useEffect(() => {
    if (!stage) return
    const element = stage
    const measure = () => setViewport({width: element.clientWidth, height: element.clientHeight})
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(element)

    // Non-passive wheel listener supports both mouse wheel zoom and laptop trackpad pinch (ctrlKey)
    const onWheel = (event: WheelEvent) => {
      event.preventDefault()
      const factor = event.ctrlKey
        ? Math.exp(-event.deltaY * 0.01)
        : (event.deltaY < 0 ? 1.18 : 1 / 1.18)
      applyZoomAroundPoint(zoomRef.current * factor, event.clientX, event.clientY)
    }
    const preventSafariGesture = (event: Event) => event.preventDefault()

    element.addEventListener('wheel', onWheel, {passive: false})
    element.addEventListener('gesturestart', preventSafariGesture, {passive: false})
    element.addEventListener('gesturechange', preventSafariGesture, {passive: false})
    return () => {
      observer.disconnect()
      element.removeEventListener('wheel', onWheel)
      element.removeEventListener('gesturestart', preventSafariGesture)
      element.removeEventListener('gesturechange', preventSafariGesture)
    }
  }, [stage, applyZoomAroundPoint])

  // Keyboard shortcuts on PC while viewer is open: + / - / 0 / R
  useEffect(() => {
    if (!open) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.metaKey || event.ctrlKey || event.altKey) return
      if (event.key === '+' || event.key === '=') {
        event.preventDefault()
        stepZoom(1.25)
      } else if (event.key === '-' || event.key === '_') {
        event.preventDefault()
        stepZoom(1 / 1.25)
      } else if (event.key === '0') {
        event.preventDefault()
        resetZoom()
      } else if (event.key === 'r' || event.key === 'R') {
        event.preventDefault()
        setRotation(value => value + 90)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [open, stepZoom, resetZoom])
  const layout = imageLayout(size.width, size.height, Math.max(1, viewport.width - 96), Math.max(1, viewport.height - 64), zoom, rotation)
  useLayoutEffect(() => {
    setPan(value => {
      const next = clampImagePan(value.x, value.y, layout.boundsWidth, layout.boundsHeight, viewport.width, viewport.height)
      return next.x === value.x && next.y === value.y ? value : next
    })
  }, [layout.boundsWidth, layout.boundsHeight, viewport])
  const canPan = layout.boundsWidth > viewport.width || layout.boundsHeight > viewport.height
  const reset = () => {
    zoomRef.current = 1
    panRef.current = {x: 0, y: 0}
    setZoom(1)
    setRotation(0)
    setPan({x: 0, y: 0})
    setDragging(false)
    setPinching(false)
    setClosing(false)
    enteredRef.current = false
    closingRef.current = false
    pointersRef.current.clear()
    pinchRef.current = null
    drag.current = null
    suppressClick.current = false
  }

  useEffect(() => {
    if (!open) {
      enteredRef.current = false
      closingRef.current = false
      setClosing(false)
    }
  }, [open])

  // Enter Shared-Element FLIP: lift the exact chat thumbnail smoothly into the full-screen viewer
  useLayoutEffect(() => {
    if (!open || enteredRef.current) return
    if (viewport.width <= 1 || viewport.height <= 1 || layout.width <= 1 || layout.height <= 1) return
    enteredRef.current = true
    if (!isMotionEnabled()) return
    const hero = heroImgRef.current
    const thumb = thumbImgRef.current
    if (!hero || !hero.animate || !thumb) return
    const rect = thumb.getBoundingClientRect()
    if (rect.width <= 1 || rect.height <= 1) return
    const dx = rect.left + rect.width / 2 - viewport.width / 2
    const dy = rect.top + rect.height / 2 - viewport.height / 2
    const sx = rect.width / Math.max(1, layout.width)
    const sy = rect.height / Math.max(1, layout.height)
    hero.animate(
      [
        {
          transform: `translate(calc(-50% + ${dx}px), calc(-50% + ${dy}px)) scale(${sx}, ${sy})`,
          borderRadius: '12px',
        },
        {
          transform: 'translate(-50%, -50%) scale(1, 1)',
          borderRadius: '0px',
        },
      ],
      {
        duration: 240,
        easing: 'cubic-bezier(0.22, 1, 0.36, 1)',
      },
    )
  }, [open, viewport.width, viewport.height, layout.width, layout.height])

  // Exit Shared-Element FLIP: fly the full-screen image smoothly back into its exact chat thumbnail
  const requestClose = useCallback(() => {
    if (closingRef.current) return
    if (!isMotionEnabled()) {
      setOpen(false)
      return
    }
    const hero = heroImgRef.current
    const thumb = thumbImgRef.current
    if (!hero || !hero.animate) {
      setOpen(false)
      return
    }
    closingRef.current = true
    setClosing(true)

    const currentTransform = `translate(calc(-50% + ${pan.x}px), calc(-50% + ${pan.y}px)) rotate(${rotation}deg)`
    const rect = thumb?.getBoundingClientRect()
    const thumbVisible = Boolean(
      rect &&
      rect.width > 1 &&
      rect.height > 1 &&
      rect.bottom > 0 &&
      rect.top < window.innerHeight &&
      rect.right > 0 &&
      rect.left < window.innerWidth,
    )

    let finished = false
    const finish = () => {
      if (finished) return
      finished = true
      closingRef.current = false
      setClosing(false)
      setOpen(false)
    }

    const anim = thumbVisible && rect
      ? hero.animate(
          [
            {
              transform: currentTransform,
              borderRadius: '0px',
              opacity: 1,
            },
            {
              transform: `translate(calc(-50% + ${rect.left + rect.width / 2 - viewport.width / 2}px), calc(-50% + ${rect.top + rect.height / 2 - viewport.height / 2}px)) scale(${rect.width / Math.max(1, layout.width)}, ${rect.height / Math.max(1, layout.height)})`,
              borderRadius: '12px',
              opacity: 1,
            },
          ],
          {
            duration: 210,
            easing: 'cubic-bezier(0.32, 0.72, 0, 1)',
            fill: 'forwards',
          },
        )
      : hero.animate(
          [
            {transform: currentTransform, opacity: 1},
            {transform: `${currentTransform} scale(0.92)`, opacity: 0},
          ],
          {
            duration: 165,
            easing: 'cubic-bezier(0.32, 0.72, 0, 1)',
            fill: 'forwards',
          },
        )

    anim.onfinish = finish
    window.setTimeout(finish, 250)
  }, [pan.x, pan.y, rotation, viewport.width, viewport.height, layout.width, layout.height])

  const finishPointer = (pointerId: number) => {
    pointersRef.current.delete(pointerId)
    if (pinchRef.current && pointersRef.current.size < 2) {
      pinchRef.current = null
      setPinching(false)
      suppressClick.current = true
      window.setTimeout(() => {suppressClick.current = false}, 60)
      // If one finger remains on a zoomed image, seamlessly allow panning from its current point
      if (pointersRef.current.size === 1 && canPan) {
        const [remId, remPos] = [...pointersRef.current.entries()][0]
        drag.current = {x: remPos.x, y: remPos.y, left: panRef.current.x, top: panRef.current.y, moved: true, pointerId: remId}
        setDragging(true)
      }
      return
    }
    if (drag.current && drag.current.pointerId === pointerId) {
      if (drag.current.moved) {
        suppressClick.current = true
        window.setTimeout(() => {suppressClick.current = false}, 0)
      }
      drag.current = null
      setDragging(false)
    }
  }
  return <Dialog open={open} onOpenChange={value => {
    if (value) {
      reset()
      setOpen(true)
    } else {
      requestClose()
    }
  }}>
    <DialogTrigger asChild>
      <button type="button" className={cn('group/img block w-fit max-w-full cursor-zoom-in overflow-hidden rounded-[12px] transition-transform duration-150 ease-out active:scale-[0.985] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring', !emoji && 'border border-border', animateReveal && 'wx-media-reveal')} aria-label={t('预览 {name}', 'Preview {name}', {name})}>
        <img
          ref={thumbImgRef}
          src={url}
          alt={name}
          width={fitted?.width}
          height={fitted?.height}
          decoding="async"
          style={intrinsicSize && intrinsicSize.width > 0 && intrinsicSize.height > 0 ? {aspectRatio: `${intrinsicSize.width} / ${intrinsicSize.height}`} : undefined}
          onError={onError}
          onLoad={event => setSize({width: event.currentTarget.naturalWidth, height: event.currentTarget.naturalHeight})}
          className={cn(
            'block h-auto max-h-80 max-w-full object-contain transition-[transform,opacity] duration-200 ease-out group-hover/img:scale-[1.015]',
            emoji ? 'max-h-40 max-w-40' : 'max-w-[min(100%,24rem)]',
            open && !closing && 'opacity-0',
          )}
        />
      </button>
    </DialogTrigger>
    <DialogContent
      showCloseButton={false}
      originMotion={false}
      aria-describedby={undefined}
      data-slot="image-viewer"
      onCloseAutoFocus={event => event.preventDefault()}
      onEscapeKeyDown={event => {
        event.preventDefault()
        requestClose()
      }}
      onPointerDownOutside={event => {
        event.preventDefault()
        requestClose()
      }}
      className={cn(
        'fixed inset-0 left-0 top-0 flex h-[100dvh] w-screen max-w-none translate-x-0 translate-y-0 items-center justify-center rounded-none border-0 p-0 shadow-none transition-colors duration-200 sm:max-w-none',
        closing ? 'bg-black/0' : 'bg-black/92',
      )}
    >
      <DialogTitle className="sr-only">{name}</DialogTitle>

      {/* Minimal floating controls: top-right X, bottom-right Rotate & Download */}
      <button
        type="button"
        onClick={requestClose}
        aria-label={t('关闭预览', 'Close preview')}
        className={cn(
          'fixed right-4 top-4 z-20 flex size-10 items-center justify-center rounded-full border border-white/30 bg-black/60 text-white transition-[background-color,opacity,transform] duration-150 hover:bg-white/15 active:scale-95 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60 md:right-6 md:top-6',
          closing && 'opacity-0 pointer-events-none',
        )}
      >
        <CfRemove className="size-4" />
      </button>

      {/* Floating bottom toolbar: Zoom Out / 100% / Zoom In / Rotate / Download */}
      <div
        onClick={event => event.stopPropagation()}
        className={cn(
          'fixed bottom-5 left-1/2 z-20 flex -translate-x-1/2 items-center gap-1 rounded-full border border-white/20 bg-black/65 p-1 text-white shadow-lg backdrop-blur-md transition-opacity duration-150 md:bottom-6',
          closing && 'opacity-0 pointer-events-none',
        )}
      >
        <button
          type="button"
          disabled={zoom <= MIN_ZOOM}
          onClick={() => stepZoom(1 / 1.25)}
          aria-label={t('缩小图片', 'Zoom out')}
          title={t('缩小 (-)', 'Zoom out (-)')}
          className="flex size-9 items-center justify-center rounded-full transition-colors hover:bg-white/15 active:scale-95 disabled:cursor-not-allowed disabled:opacity-40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60"
        >
          <ZoomOut className="size-4" />
        </button>
        <button
          type="button"
          onClick={resetZoom}
          aria-label={t('重置为 100%', 'Reset zoom to 100%')}
          title={t('重置缩放 (0)', 'Reset zoom (0)')}
          className="min-w-[3.25rem] rounded-full px-2 py-1.5 text-center text-xs font-medium tabular-nums transition-colors hover:bg-white/15 active:scale-95 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60"
        >
          {Math.round(zoom * 100)}%
        </button>
        <button
          type="button"
          disabled={zoom >= MAX_ZOOM}
          onClick={() => stepZoom(1.25)}
          aria-label={t('放大图片', 'Zoom in')}
          title={t('放大 (+)', 'Zoom in (+)')}
          className="flex size-9 items-center justify-center rounded-full transition-colors hover:bg-white/15 active:scale-95 disabled:cursor-not-allowed disabled:opacity-40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60"
        >
          <ZoomIn className="size-4" />
        </button>
        <span aria-hidden="true" className="mx-0.5 h-4 w-px bg-white/20" />
        <button
          type="button"
          onClick={() => setRotation(value => value + 90)}
          aria-label={t('旋转图片', 'Rotate image')}
          title={t('向右旋转 90° (R)', 'Rotate 90° clockwise (R)')}
          className="flex size-9 items-center justify-center rounded-full transition-colors hover:bg-white/15 active:scale-95 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60"
        >
          <RotateCw className="size-4" />
        </button>
        <a
          href={url}
          download={name}
          aria-label={t('下载图片', 'Download image')}
          title={t('下载图片', 'Download image')}
          className="flex size-9 items-center justify-center rounded-full transition-colors hover:bg-white/15 active:scale-95 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60"
        >
          <CfDownload className="size-4" />
        </a>
      </div>

      <div
        ref={setStage}
        data-slot="image-viewer-stage"
        className="relative size-full overflow-hidden"
        style={{touchAction: 'none', cursor: dragging ? 'grabbing' : 'default'}}
        onClick={event => {
          if (suppressClick.current) {
            suppressClick.current = false
            return
          }
          if (event.target === event.currentTarget) requestClose()
        }}
        onPointerDown={event => {
          if (event.pointerType === 'mouse' && event.button !== 0) return
          pointersRef.current.set(event.pointerId, {x: event.clientX, y: event.clientY})
          try {event.currentTarget.setPointerCapture(event.pointerId)} catch {}

          // Two-finger pinch start (touch / pen / multi-pointer)
          if (pointersRef.current.size === 2) {
            const [p1, p2] = [...pointersRef.current.values()]
            const startDist = Math.max(1, Math.hypot(p1.x - p2.x, p1.y - p2.y))
            drag.current = null
            setDragging(false)
            setPinching(true)
            pinchRef.current = {
              startDist,
              startZoom: zoomRef.current,
              startPan: {...panRef.current},
              startMidX: (p1.x + p2.x) / 2,
              startMidY: (p1.y + p2.y) / 2,
            }
            return
          }

          if (pointersRef.current.size === 1 && canPan) {
            drag.current = {x: event.clientX, y: event.clientY, left: panRef.current.x, top: panRef.current.y, moved: false, pointerId: event.pointerId}
          }
        }}
        onPointerMove={event => {
          if (pointersRef.current.has(event.pointerId)) {
            pointersRef.current.set(event.pointerId, {x: event.clientX, y: event.clientY})
          }

          // Active two-finger pinch-to-zoom + simultaneous pan
          if (pinchRef.current && pointersRef.current.size >= 2) {
            const [p1, p2] = [...pointersRef.current.values()]
            const curDist = Math.max(1, Math.hypot(p1.x - p2.x, p1.y - p2.y))
            const curMidX = (p1.x + p2.x) / 2
            const curMidY = (p1.y + p2.y) / 2
            const pinch = pinchRef.current
            const nextZoom = clampZoom(pinch.startZoom * (curDist / pinch.startDist))
            const ratio = nextZoom / Math.max(0.01, pinch.startZoom)
            const vp = viewportRef.current
            const curSize = sizeRef.current
            const nextLayout = imageLayout(
              curSize.width,
              curSize.height,
              Math.max(1, vp.width - 96),
              Math.max(1, vp.height - 64),
              nextZoom,
              rotationRef.current,
            )
            const vpCx = vp.width / 2
            const vpCy = vp.height / 2
            const rawX = (curMidX - vpCx) - (pinch.startMidX - vpCx - pinch.startPan.x) * ratio
            const rawY = (curMidY - vpCy) - (pinch.startMidY - vpCy - pinch.startPan.y) * ratio
            const nextPan = clampImagePan(rawX, rawY, nextLayout.boundsWidth, nextLayout.boundsHeight, vp.width, vp.height)
            zoomRef.current = nextZoom
            panRef.current = nextPan
            setZoom(nextZoom)
            setPan(nextPan)
            return
          }

          if (!drag.current || drag.current.pointerId !== event.pointerId) return
          const dx = event.clientX - drag.current.x
          const dy = event.clientY - drag.current.y
          if (!drag.current.moved) {
            if (Math.hypot(dx, dy) <= 4) return
            drag.current.moved = true
            setDragging(true)
          }
          const nextPan = clampImagePan(drag.current.left + dx, drag.current.top + dy,
            layout.boundsWidth, layout.boundsHeight, viewport.width, viewport.height)
          panRef.current = nextPan
          setPan(nextPan)
        }}
        onPointerUp={event => finishPointer(event.pointerId)}
        onPointerCancel={event => finishPointer(event.pointerId)}
      >
        <img
          ref={heroImgRef}
          src={url}
          alt={name}
          draggable={false}
          onClick={event => {
            event.stopPropagation()
            if (suppressClick.current) {
              suppressClick.current = false
              return
            }
            if (Math.abs(zoom - 1) > 0.05) {
              resetZoom()
            } else {
              applyZoomAroundPoint(2, event.clientX, event.clientY)
            }
          }}
          className={cn(
            'absolute left-1/2 top-1/2 max-w-none select-none object-contain',
            dragging ? 'cursor-grabbing' : zoom > 1 ? 'cursor-zoom-out' : 'cursor-zoom-in',
            !dragging && !pinching && 'transition-[transform,width,height] duration-200 ease-[cubic-bezier(0.22,1,0.36,1)]',
          )}
          style={{width: layout.width, height: layout.height, transform: `translate(calc(-50% + ${pan.x}px), calc(-50% + ${pan.y}px)) rotate(${rotation}deg)`}}
        />
      </div>
    </DialogContent>
  </Dialog>
}
