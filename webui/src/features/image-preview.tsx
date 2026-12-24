import {useCallback, useEffect, useLayoutEffect, useRef, useState} from 'react'
import {RotateCw} from 'lucide-react'
import {CfDownload, CfRemove} from '@/components/campfire-icons'
import {Dialog, DialogContent, DialogTitle, DialogTrigger} from '@/components/ui/dialog'
import {clampImagePan, imageLayout} from '@/lib/image-viewer'
import {isMotionEnabled} from '@/lib/motion'
import {fitPreviewDimensions, type MediaDimensions} from '@/lib/scroll-anchor'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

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
  const [size, setSize] = useState(() => intrinsicSize && intrinsicSize.width > 0 && intrinsicSize.height > 0 ? intrinsicSize : {width: 1, height: 1})
  const fitted = intrinsicSize ? fitPreviewDimensions(intrinsicSize.width, intrinsicSize.height, emoji) : null
  const [viewport, setViewport] = useState({width: 1, height: 1})
  const [stage, setStage] = useState<HTMLDivElement | null>(null)
  const [closing, setClosing] = useState(false)
  const thumbImgRef = useRef<HTMLImageElement>(null)
  const heroImgRef = useRef<HTMLImageElement>(null)
  const enteredRef = useRef(false)
  const closingRef = useRef(false)
  const drag = useRef<{x: number; y: number; left: number; top: number; moved: boolean; pointerId: number} | null>(null)
  const suppressClick = useRef(false)
  useEffect(() => {
    if (!stage) return
    const element = stage
    const measure = () => setViewport({width: element.clientWidth, height: element.clientHeight})
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(element)
    return () => observer.disconnect()
  }, [stage])
  const layout = imageLayout(size.width, size.height, Math.max(1, viewport.width - 96), Math.max(1, viewport.height - 64), zoom, rotation)
  useLayoutEffect(() => {
    setPan(value => {
      const next = clampImagePan(value.x, value.y, layout.boundsWidth, layout.boundsHeight, viewport.width, viewport.height)
      return next.x === value.x && next.y === value.y ? value : next
    })
  }, [layout.boundsWidth, layout.boundsHeight, viewport])
  const canPan = layout.boundsWidth > viewport.width || layout.boundsHeight > viewport.height
  const reset = () => {
    setZoom(1)
    setRotation(0)
    setPan({x: 0, y: 0})
    setDragging(false)
    setClosing(false)
    enteredRef.current = false
    closingRef.current = false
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

  const finishDrag = () => {
    if (drag.current?.moved) {
      suppressClick.current = true
      window.setTimeout(() => {suppressClick.current = false}, 0)
    }
    drag.current = null
    setDragging(false)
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

      <div className={cn('fixed bottom-4 right-4 z-20 flex items-center gap-2 transition-opacity duration-150 md:bottom-6 md:right-6', closing && 'opacity-0 pointer-events-none')}>
        <button
          type="button"
          onClick={event => {
            event.stopPropagation()
            setRotation(value => value + 90)
          }}
          aria-label={t('旋转图片', 'Rotate image')}
          title={t('向右旋转 90°', 'Rotate 90° clockwise')}
          className="flex size-10 items-center justify-center rounded-full border border-white/30 bg-black/60 text-white transition-colors hover:bg-white/15 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60"
        >
          <RotateCw className="size-4" />
        </button>
        <a
          href={url}
          download={name}
          onClick={event => event.stopPropagation()}
          aria-label={t('下载图片', 'Download image')}
          title={t('下载图片', 'Download image')}
          className="flex size-10 items-center justify-center rounded-full border border-white/30 bg-black/60 text-white transition-colors hover:bg-white/15 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60"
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
        onWheel={event => {
          event.preventDefault()
          setZoom(value => Math.min(4, Math.max(1, Number((value + (event.deltaY < 0 ? 0.35 : -0.35)).toFixed(2)))))
        }}
        onPointerDown={event => {
          if (!canPan || event.button !== 0) return
          drag.current = {x: event.clientX, y: event.clientY, left: pan.x, top: pan.y, moved: false, pointerId: event.pointerId}
        }}
        onPointerMove={event => {
          if (!drag.current) return
          const dx = event.clientX - drag.current.x
          const dy = event.clientY - drag.current.y
          if (!drag.current.moved) {
            if (Math.hypot(dx, dy) <= 4) return
            drag.current.moved = true
            setDragging(true)
            try {event.currentTarget.setPointerCapture(drag.current.pointerId)} catch {}
          }
          setPan(clampImagePan(drag.current.left + dx, drag.current.top + dy,
            layout.boundsWidth, layout.boundsHeight, viewport.width, viewport.height))
        }}
        onPointerUp={finishDrag}
        onPointerCancel={finishDrag}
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
            if (zoom > 1) {
              setZoom(1)
              setPan({x: 0, y: 0})
            } else {
              setZoom(2)
            }
          }}
          className={cn(
            'absolute left-1/2 top-1/2 max-w-none select-none object-contain',
            dragging ? 'cursor-grabbing' : zoom > 1 ? 'cursor-zoom-out' : 'cursor-zoom-in',
            !dragging && 'transition-[transform,width,height] duration-200 ease-[cubic-bezier(0.22,1,0.36,1)]',
          )}
          style={{width: layout.width, height: layout.height, transform: `translate(calc(-50% + ${pan.x}px), calc(-50% + ${pan.y}px)) rotate(${rotation}deg)`}}
        />
      </div>
    </DialogContent>
  </Dialog>
}
