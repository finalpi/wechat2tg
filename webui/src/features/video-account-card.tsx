import {useCallback, useEffect, useRef, useState} from 'react'
import {Clapperboard, Download, Play, Radio, RefreshCw} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Spinner} from '@/components/ui/spinner'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {messagesApi, messageError, type ChatMessage, type MediaFile} from '@/lib/messages-api'
import {createMediaQueue} from '@/lib/media-queue'
import {findMessageViewport} from '@/lib/scroll-anchor'
import {ImagePreview} from './image-preview'

const scheduleChannels = createMediaQueue()

function formatDurationBadge(seconds?: number): string {
  if (!seconds || !Number.isFinite(seconds) || seconds <= 0) return ''
  const total = Math.round(seconds)
  const h = Math.floor(total / 3600)
  const m = Math.floor((total % 3600) / 60)
  const s = total % 60
  return h > 0
    ? `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
    : `${m}:${String(s).padStart(2, '0')}`
}

export function VideoAccountCard({token, message}: {token: string; message: ChatMessage}) {
  const va = message.details?.videoAccount
  const nickname = va?.nickname?.trim() || message.details?.title?.trim() || '微信视频号'
  const description = va?.description?.trim() || message.details?.description?.trim() || ''
  const durationLabel = formatDurationBadge(va?.durationSec)
  const isLive = Boolean(va?.isLive)
  const canPlay = Boolean(va?.canPlay) && !isLive
  const coverPath = va?.coverPath

  const host = useRef<HTMLDivElement>(null)
  const coverController = useRef<AbortController | null>(null)
  const mediaController = useRef<AbortController | null>(null)
  const urls = useRef({cover: '', file: ''})
  const mediaInfo = useRef<MediaFile | null>(null)

  const [coverUrl, setCoverUrl] = useState('')
  const [mediaUrl, setMediaUrl] = useState('')
  const [media, setMedia] = useState<MediaFile | null>(null)
  const [busy, setBusy] = useState(false)
  const [playing, setPlaying] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    setCoverUrl('')
    setMediaUrl('')
    setMedia(null)
    setBusy(false)
    setPlaying(false)
    setError('')
    mediaInfo.current = null

    let observer: IntersectionObserver | undefined
    const fetchCover = () => {
      if (!coverPath || coverController.current) return
      const req = new AbortController()
      coverController.current = req
      void scheduleChannels(async () => {
        if (req.signal.aborted) return
        const blob = await messagesApi.blob(token, coverPath, req.signal)
        if (req.signal.aborted) return
        const objectUrl = URL.createObjectURL(blob)
        urls.current.cover = objectUrl
        setCoverUrl(objectUrl)
      }, req.signal).catch(() => undefined).finally(() => {
        if (coverController.current === req) coverController.current = null
      })
    }

    if (coverPath && host.current) {
      if (!('IntersectionObserver' in window)) fetchCover()
      else {
        const viewport = findMessageViewport(host.current)
        observer = new IntersectionObserver(entries => {
          if (entries.some(entry => entry.isIntersecting)) {
            observer?.disconnect()
            fetchCover()
          }
        }, {root: viewport, rootMargin: '600px 0px 400px 0px'})
        observer.observe(host.current)
      }
    }

    return () => {
      observer?.disconnect()
      coverController.current?.abort()
      coverController.current = null
      mediaController.current?.abort()
      mediaController.current = null
      if (urls.current.cover) URL.revokeObjectURL(urls.current.cover)
      if (urls.current.file) URL.revokeObjectURL(urls.current.file)
      urls.current = {cover: '', file: ''}
    }
  }, [token, message.id, coverPath])

  const loadMedia = useCallback(async (action: 'open' | 'download') => {
    if (mediaController.current) return
    const req = new AbortController()
    mediaController.current = req
    setBusy(true)
    setError('')
    try {
      await scheduleChannels(async () => {
        if (req.signal.aborted) return
        const file = mediaInfo.current || await messagesApi.media(token, message.id, req.signal)
        if (req.signal.aborted) return
        mediaInfo.current = file
        setMedia(file)
        if (!urls.current.file) {
          const blob = await messagesApi.blob(token, `/api/media/${encodeURIComponent(file.id)}`, req.signal)
          if (req.signal.aborted) return
          const objectUrl = URL.createObjectURL(blob)
          urls.current.file = objectUrl
          setMediaUrl(objectUrl)
        }
        if (action === 'open') setPlaying(true)
        if (action === 'download' && urls.current.file) {
          const link = document.createElement('a')
          link.href = urls.current.file
          link.download = file.name || `channels-${message.id}.mp4`
          document.body.append(link)
          link.click()
          link.remove()
        }
      }, req.signal)
    } catch (e) {
      if (!req.signal.aborted) {
        setError(messageError(e))
      }
    } finally {
      if (mediaController.current === req) {
        mediaController.current = null
        setBusy(false)
      }
    }
  }, [token, message.id])

  const isImagePost = Boolean(media?.mime.startsWith('image/'))

  return (
    <div
      ref={host}
      data-slot="video-account-card"
      className="w-72 max-w-full overflow-hidden rounded-xl border border-border/75 bg-card/95 shadow-xs ring-1 ring-border/50 sm:w-80"
    >
      {playing && mediaUrl && isImagePost ? (
        <ImagePreview url={mediaUrl} name={description || nickname} onError={() => setError('图片加载失败，请重试。')} />
      ) : playing && mediaUrl ? (
        <video
          src={mediaUrl}
          poster={coverUrl || undefined}
          controls
          autoPlay
          playsInline
          preload="metadata"
          className="max-h-96 w-full bg-black"
          onError={() => setError('浏览器无法播放此视频，请下载后查看。')}
        />
      ) : (
        <div className="relative aspect-video w-full overflow-hidden bg-muted/80">
          {coverUrl ? (
            <img
              src={coverUrl}
              alt={description || nickname}
              decoding="async"
              className="size-full object-cover"
              onError={() => {
                if (urls.current.cover) {
                  URL.revokeObjectURL(urls.current.cover)
                  urls.current.cover = ''
                }
                setCoverUrl('')
              }}
            />
          ) : (
            <div className="flex size-full items-center justify-center bg-gradient-to-br from-muted to-muted/50 text-muted-foreground/60">
              {isLive ? <Radio className="size-10" /> : <Clapperboard className="size-10" />}
            </div>
          )}

          <div className="pointer-events-none absolute inset-x-0 top-0 flex items-center justify-between bg-gradient-to-b from-black/55 to-transparent px-2.5 py-2">
            <span className="inline-flex items-center gap-1 rounded-full bg-black/45 px-2 py-0.5 text-[11px] font-medium text-white backdrop-blur-xs">
              {isLive ? (
                <>
                  <span className="size-1.5 rounded-full bg-red-500" />
                  视频号直播
                </>
              ) : (
                <>
                  <Clapperboard className="size-3" />
                  视频号
                </>
              )}
            </span>
            {durationLabel && !isLive && (
              <span className="rounded-full bg-black/55 px-2 py-0.5 text-[11px] font-medium text-white tabular-nums backdrop-blur-xs">
                {durationLabel}
              </span>
            )}
          </div>

          {canPlay && (
            <button
              type="button"
              disabled={busy}
              aria-label={`播放视频号 ${nickname}`}
              onClick={() => void loadMedia('open')}
              className="absolute inset-0 flex items-center justify-center bg-black/15 transition-colors hover:bg-black/25 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
            >
              <span className="flex size-12 items-center justify-center rounded-full bg-black/60 text-white shadow-md ring-1 ring-white/25 backdrop-blur-xs">
                {busy ? <Spinner className="size-5 text-white" /> : <Play className="ml-0.5 size-5 fill-current" />}
              </span>
            </button>
          )}
        </div>
      )}

      <div className="flex flex-col gap-1 px-3 py-2.5">
        <div className="flex items-center gap-2">
          <span className="inline-flex min-w-0 flex-1 items-center gap-1.5 text-sm font-medium text-foreground">
            <Clapperboard className="size-3.5 shrink-0 text-amber-500" />
            <span className="truncate" title={nickname}>{nickname}</span>
          </span>
          {canPlay && (
            <Button
              type="button"
              variant="ghost"
              size="icon"
              disabled={busy}
              aria-label="下载视频号视频"
              onClick={() => void loadMedia('download')}
              className="size-7 shrink-0"
            >
              <Download className="size-3.5" />
            </Button>
          )}
        </div>
        {description && (
          <p className="line-clamp-2 text-xs leading-relaxed text-muted-foreground" title={description}>
            {description}
          </p>
        )}
        {isLive && (
          <p className="text-[11px] text-muted-foreground/80">直播内容请在微信客户端观看</p>
        )}
        {error && (
          <Alert variant="destructive" className="mt-1 py-1.5">
            <AlertDescription className="flex flex-wrap items-center gap-2 text-xs">
              <span>{error}</span>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                disabled={busy}
                onClick={() => void loadMedia('open')}
                className="h-6 px-1.5 text-xs"
              >
                <RefreshCw className="mr-1 size-3" />重试
              </Button>
            </AlertDescription>
          </Alert>
        )}
      </div>
    </div>
  )
}
