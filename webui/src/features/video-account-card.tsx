import {useCallback, useEffect, useRef, useState} from 'react'
import {Check, Clapperboard, Download, Play, Radio, RefreshCw, X} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Spinner} from '@/components/ui/spinner'
import {Progress, formatTransferProgress} from '@/components/ui/progress'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {messagesApi, messageError, type ChatMessage, type MediaFile, type TransferProgress} from '@/lib/messages-api'
import {createMediaQueue} from '@/lib/media-queue'
import {findMessageViewport} from '@/lib/scroll-anchor'
import {useContextMenuContributor, type ContextMenuItemSpec} from '@/lib/context-menu'
import {useI18n} from '@/lib/i18n'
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
  const {t} = useI18n()
  const va = message.details?.videoAccount
  const nickname = va?.nickname?.trim() || message.details?.title?.trim() || t('微信视频号', 'WeChat Channels')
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
  const [stage, setStage] = useState<'idle' | 'fetching' | 'downloading' | 'saved'>('idle')
  const [progress, setProgress] = useState<TransferProgress | null>(null)
  const [activeAction, setActiveAction] = useState<'open' | 'download' | null>(null)
  const [playing, setPlaying] = useState(false)
  const [error, setError] = useState('')
  const savedTimer = useRef<number | null>(null)

  const markSaved = useCallback(() => {
    if (savedTimer.current !== null) window.clearTimeout(savedTimer.current)
    setStage('saved')
    savedTimer.current = window.setTimeout(() => {
      savedTimer.current = null
      setStage(prev => prev === 'saved' ? 'idle' : prev)
    }, 2500)
  }, [])

  const cancelMedia = useCallback(() => {
    if (!mediaController.current) return
    mediaController.current.abort()
    mediaController.current = null
    setBusy(false)
    setStage('idle')
    setProgress(null)
    setActiveAction(null)
  }, [])

  useEffect(() => {
    setCoverUrl('')
    setMediaUrl('')
    setMedia(null)
    setBusy(false)
    setStage('idle')
    setProgress(null)
    setActiveAction(null)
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
      if (savedTimer.current !== null) {
        window.clearTimeout(savedTimer.current)
        savedTimer.current = null
      }
      if (urls.current.cover) URL.revokeObjectURL(urls.current.cover)
      if (urls.current.file) URL.revokeObjectURL(urls.current.file)
      urls.current = {cover: '', file: ''}
    }
  }, [token, message.id, coverPath])

  const loadMedia = useCallback(async (action: 'open' | 'download') => {
    if (mediaController.current) return
    if (action === 'download' && urls.current.file && mediaInfo.current) {
      const link = document.createElement('a')
      link.href = urls.current.file
      link.download = mediaInfo.current.name || `channels-${message.id}.mp4`
      document.body.append(link)
      link.click()
      link.remove()
      markSaved()
      return
    }
    const req = new AbortController()
    mediaController.current = req
    setBusy(true)
    setError('')
    setActiveAction(action)
    setStage(mediaInfo.current ? 'downloading' : 'fetching')
    setProgress(null)
    let saved = false
    try {
      await scheduleChannels(async () => {
        if (req.signal.aborted) return
        if (!mediaInfo.current) setStage('fetching')
        const file = mediaInfo.current || await messagesApi.media(token, message.id, req.signal)
        if (req.signal.aborted) return
        mediaInfo.current = file
        setMedia(file)
        if (!urls.current.file) {
          setStage('downloading')
          setProgress({loaded: 0, total: file.size || null, percent: file.size ? 0 : null})
          const blob = await messagesApi.blob(token, `/api/media/${encodeURIComponent(file.id)}`, req.signal, {
            totalHint: file.size,
            onProgress: p => {
              if (!req.signal.aborted) setProgress(p)
            },
          })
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
          saved = true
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
        setActiveAction(null)
        setProgress(null)
        if (saved) markSaved()
        else setStage(prev => prev === 'saved' ? prev : 'idle')
      }
    }
  }, [token, message.id, markSaved])

  const isImagePost = Boolean(media?.mime.startsWith('image/'))
  const transferVerb = activeAction === 'download' ? t('下载中', 'Downloading') : t('加载中', 'Loading')
  const transferText = stage === 'fetching'
    ? t('正在从微信拉取…', 'Fetching from WeChat…')
    : stage === 'downloading'
      ? `${transferVerb} ${progress ? formatTransferProgress(progress.loaded, progress.total, progress.percent) : ''}`.trim()
      : stage === 'saved'
        ? t('已开始保存', 'Saving started')
        : ''
  const showProgressBar = busy && (stage === 'fetching' || stage === 'downloading')

  useContextMenuContributor(host, () => {
    if (!canPlay) return null
    const items: ContextMenuItemSpec[] = []
    if (busy) {
      items.push({
        id: 'va-cancel',
        icon: <X className="size-4" />,
        label: t('取消下载', 'Cancel download'),
        onSelect: cancelMedia,
      })
      return {id: 'video-account', items}
    }
    if (!playing) {
      items.push({
        id: 'va-play',
        icon: <Play className="size-4" />,
        label: t('播放视频', 'Play video'),
        onSelect: () => void loadMedia('open'),
      })
    }
    items.push({
      id: 'va-download',
      icon: stage === 'saved' ? <Check className="size-4 text-success" /> : <Download className="size-4" />,
      label: stage === 'saved' ? t('已开始保存', 'Saving started') : t('下载视频号视频', 'Download Channels video'),
      onSelect: () => void loadMedia('download'),
    })
    return {id: 'video-account', items}
  })

  return (
    <div
      ref={host}
      data-slot="video-account-card"
      className="w-72 max-w-full overflow-hidden rounded-xl border border-border/75 bg-card/95 shadow-xs ring-1 ring-border/50 sm:w-80"
    >
      {playing && mediaUrl && isImagePost ? (
        <ImagePreview url={mediaUrl} name={description || nickname} onError={() => setError(t('图片加载失败，请重试。', 'Failed to load image. Please retry.'))} />
      ) : playing && mediaUrl ? (
        <video
          src={mediaUrl}
          poster={coverUrl || undefined}
          controls
          autoPlay
          playsInline
          preload="metadata"
          className="max-h-96 w-full bg-black"
          onError={() => setError(t('浏览器无法播放此视频，请下载后查看。', 'Browser cannot play this video. Download it to view.'))}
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
            <div className="flex size-full items-center justify-center bg-muted text-muted-foreground/60">
              {isLive ? <Radio className="size-10" /> : <Clapperboard className="size-10" />}
            </div>
          )}

          <div className="pointer-events-none absolute inset-x-0 top-0 flex items-center justify-between px-2.5 py-2">
            <span className="inline-flex items-center gap-1 rounded-full bg-black/70 px-2 py-0.5 text-[11px] font-medium text-white">
              {isLive ? (
                <>
                  <span className="size-1.5 rounded-full bg-red-500" />
                  {t('视频号直播', 'Channels Live')}
                </>
              ) : (
                <>
                  <Clapperboard className="size-3" />
                  {t('视频号', 'Channels')}
                </>
              )}
            </span>
            {durationLabel && !isLive && (
              <span className="rounded-full bg-black/70 px-2 py-0.5 text-[11px] font-medium text-white tabular-nums">
                {durationLabel}
              </span>
            )}
          </div>

          {canPlay && (
            busy ? (
              <div className="absolute inset-0 flex items-center justify-center bg-black/35">
                <div role="status" className="flex items-center gap-2 rounded-full bg-black/85 px-3.5 py-1.5 text-xs font-medium text-white shadow-sm ring-1 ring-white/20 tabular-nums">
                  <Spinner className="size-3.5 shrink-0 text-white" />
                  <span>{transferText || t('加载中…', 'Loading…')}</span>
                  <button type="button" onClick={cancelMedia} aria-label={t('取消', 'Cancel')} className="ml-0.5 rounded-full p-0.5 text-white/75 hover:bg-white/15 hover:text-white">
                    <X className="size-3.5" />
                  </button>
                </div>
              </div>
            ) : (
              <button
                type="button"
                aria-label={t('播放视频号 {name}', 'Play Channels video {name}', {name: nickname})}
                onClick={() => void loadMedia('open')}
                className="absolute inset-0 flex items-center justify-center bg-black/15 transition-colors hover:bg-black/25 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
              >
                <span className="flex size-11 items-center justify-center rounded-full bg-black/75 text-white shadow-sm ring-1 ring-white/25">
                  <Play className="ml-0.5 size-5 fill-current" />
                </span>
              </button>
            )
          )}
          {showProgressBar && (
            <div className="absolute inset-x-0 bottom-0 bg-black/35">
              <Progress
                value={stage === 'downloading' ? progress?.percent : null}
                indeterminate={stage === 'fetching'}
                className="h-1 rounded-none bg-transparent"
                label={transferText}
              />
            </div>
          )}
        </div>
      )}

      <div className="flex flex-col gap-1 px-3 py-2.5">
        <div className="flex items-center gap-2">
          <span className="inline-flex min-w-0 flex-1 items-center gap-1.5 text-sm font-medium text-foreground">
            <Clapperboard className="size-3.5 shrink-0 text-amber-500" />
            <span className="truncate" title={nickname}>{nickname}</span>
          </span>
          {canPlay && busy && (
            <Button
              type="button"
              variant="ghost"
              size="icon"
              aria-label={t('取消下载', 'Cancel download')}
              title={t('取消', 'Cancel')}
              onClick={cancelMedia}
              className="size-8 shrink-0 rounded-full opacity-75 transition-opacity hover:bg-foreground/10 hover:opacity-100"
            >
              <X className="size-4" />
            </Button>
          )}
        </div>
        {((busy && playing) || stage === 'saved') && transferText && (
          <div className="flex flex-col gap-1">
            <span className="text-[11px] text-muted-foreground tabular-nums">{transferText}</span>
            {showProgressBar && playing && (
              <Progress value={stage === 'downloading' ? progress?.percent : null} indeterminate={stage === 'fetching'} className="h-1" label={transferText} />
            )}
          </div>
        )}
        {description && (
          <p className="line-clamp-2 text-xs leading-relaxed text-muted-foreground" title={description}>
            {description}
          </p>
        )}
        {isLive && (
          <p className="text-[11px] text-muted-foreground/80">{t('直播内容请在微信客户端观看', 'Watch live streams in WeChat')}</p>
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
                <RefreshCw className="mr-1 size-3" />{t('重试', 'Retry')}
              </Button>
            </AlertDescription>
          </Alert>
        )}
      </div>
    </div>
  )
}
