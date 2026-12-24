import {useEffect, useLayoutEffect, useRef, useState} from 'react'
import {RotateCw} from 'lucide-react'
import {CfDownload, CfRemove} from '@/components/campfire-icons'
import {Dialog, DialogClose, DialogContent, DialogTitle, DialogTrigger} from '@/components/ui/dialog'
import {clampImagePan, imageLayout} from '@/lib/image-viewer'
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
    drag.current = null
    suppressClick.current = false
  }
  const finishDrag = () => {
    if (drag.current?.moved) {
      suppressClick.current = true
      window.setTimeout(() => {suppressClick.current = false}, 0)
    }
    drag.current = null
    setDragging(false)
  }
  return <Dialog open={open} onOpenChange={value => {setOpen(value); if (value) reset()}}>
    <DialogTrigger asChild>
      <button type="button" className={cn('group/img block w-fit max-w-full cursor-zoom-in overflow-hidden rounded-[12px] transition-transform duration-150 ease-out active:scale-[0.99] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring', !emoji && 'border border-border', animateReveal && 'wx-media-reveal')} aria-label={t('预览 {name}', 'Preview {name}', {name})}>
        <img
          src={url}
          alt={name}
          width={fitted?.width}
          height={fitted?.height}
          decoding="async"
          style={intrinsicSize && intrinsicSize.width > 0 && intrinsicSize.height > 0 ? {aspectRatio: `${intrinsicSize.width} / ${intrinsicSize.height}`} : undefined}
          onError={onError}
          onLoad={event => setSize({width: event.currentTarget.naturalWidth, height: event.currentTarget.naturalHeight})}
          className={cn('block h-auto max-h-80 max-w-full object-contain transition-transform duration-200 ease-out group-hover/img:scale-[1.015]', emoji ? 'max-h-40 max-w-40' : 'max-w-[min(100%,24rem)]')}
        />
      </button>
    </DialogTrigger>
    <DialogContent
      showCloseButton={false}
      aria-describedby={undefined}
      data-slot="image-viewer"
      onCloseAutoFocus={event => event.preventDefault()}
      className="fixed inset-0 left-0 top-0 flex h-[100dvh] w-screen max-w-none translate-x-0 translate-y-0 items-center justify-center rounded-none border-0 bg-black/92 p-0 shadow-none sm:max-w-none"
    >
      <DialogTitle className="sr-only">{name}</DialogTitle>

      {/* Minimal floating controls: top-right X, bottom-right Rotate & Download */}
      <DialogClose asChild>
        <button
          type="button"
          aria-label={t('关闭预览', 'Close preview')}
          className="fixed right-4 top-4 z-20 flex size-10 items-center justify-center rounded-full border border-white/30 bg-black/60 text-white transition-colors hover:bg-white/15 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60 md:right-6 md:top-6"
        >
          <CfRemove className="size-4" />
        </button>
      </DialogClose>

      <div className="fixed bottom-4 right-4 z-20 flex items-center gap-2 md:bottom-6 md:right-6">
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
          if (event.target === event.currentTarget) setOpen(false)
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
