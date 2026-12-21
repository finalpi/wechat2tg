import {memo, useCallback, useEffect, useLayoutEffect, useRef, useState} from 'react'
import {Check, Download, FileText, Film, ImageIcon, Play, RefreshCw, X} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Spinner} from '@/components/ui/spinner'
import {Progress, formatTransferProgress, formatTransferSize} from '@/components/ui/progress'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Attachment, AttachmentMedia, AttachmentContent, AttachmentTitle, AttachmentDescription, AttachmentActions} from '@/components/ui/attachment'
import {messagesApi, messageError, type MediaFile, type TransferProgress} from '@/lib/messages-api'
import {createMediaQueue} from '@/lib/media-queue'
import {
  evictCachedMediaUrl,
  getCachedMediaInfo,
  getCachedMediaUrl,
  isManagedMediaUrl,
  putCachedMediaBlob,
  readPersistentMediaUrl,
  setCachedMediaInfo,
} from '@/lib/media-cache'
import {
  captureScrollAnchor,
  compensateScrollAnchor,
  decodeImageSize,
  findMessageViewport,
  fitPreviewDimensions,
  getCachedMediaSize,
  setCachedMediaSize,
  type MediaDimensions,
  type ScrollAnchorSnapshot,
} from '@/lib/scroll-anchor'
import {useI18n} from '@/lib/i18n'
import {ImagePreview} from './image-preview'

const scheduleMedia = createMediaQueue(4, {lifo: true})

type TransferStage = 'idle' | 'fetching' | 'downloading' | 'saved'

export const MediaAttachment = memo(function MediaAttachment({token, messageId, title, kind, transcriptPath, attachmentId}: {
  token: string; messageId: number; title?: string; kind?: string; transcriptPath?: string; attachmentId?: string
}) {
  const {t} = useI18n()
  const cacheKey = `${messageId}:${transcriptPath || ''}:${attachmentId || ''}`
  const host = useRef<HTMLDivElement>(null)
  const controller = useRef<AbortController | null>(null)
  const initialInfo = getCachedMediaInfo(cacheKey)
  const initialFilePath = initialInfo ? `/api/media/${encodeURIComponent(initialInfo.id)}` : ''
  const initialPosterPath = initialInfo && initialInfo.mime.startsWith('video/')
    ? `/api/media/${encodeURIComponent(initialInfo.id)}/thumbnail`
    : ''
  const initialFileUrl = initialFilePath ? (getCachedMediaUrl(initialFilePath) || '') : ''
  const initialPosterUrl = initialPosterPath ? (getCachedMediaUrl(initialPosterPath) || '') : ''
  const info = useRef<MediaFile | null>(initialInfo)
  const urls = useRef({file: initialFileUrl, poster: initialPosterUrl})
  const pendingAnchor = useRef<ScrollAnchorSnapshot | null>(null)
  const savedTimer = useRef<number | null>(null)
  const [media, setMedia] = useState<MediaFile | null>(initialInfo)
  const [url, setUrl] = useState(initialFileUrl)
  const [poster, setPoster] = useState(initialPosterUrl)
  const [fromCache, setFromCache] = useState(Boolean(initialFileUrl))
  const [dims, setDims] = useState<MediaDimensions | null>(() => getCachedMediaSize(cacheKey))
  const [busy, setBusy] = useState(false)
  const [stage, setStage] = useState<TransferStage>('idle')
  const [progress, setProgress] = useState<TransferProgress | null>(null)
  const [activeAction, setActiveAction] = useState<'preview' | 'open' | 'download' | null>(null)
  const [playing, setPlaying] = useState(false)
  const [error, setError] = useState('')
  const [previewFailed, setPreviewFailed] = useState(false)
  const lastAction = useRef<'preview' | 'open' | 'download'>('preview')
  const visual = ['image', 'emoji', 'video', 'voice'].includes(kind || '')
  const image = media ? media.mime.startsWith('image/') && media.mime !== 'image/svg+xml' : kind === 'image' || kind === 'emoji'
  const video = media ? media.mime.startsWith('video/') : kind === 'video'
  const audio = media ? media.mime.startsWith('audio/') : ['audio', 'voice'].includes(kind || '')
  const previewable = image || video || audio

  useLayoutEffect(() => {
    const snapshot = pendingAnchor.current
    if (!snapshot) return
    pendingAnchor.current = null
    compensateScrollAnchor(host.current, snapshot)
  }, [url, poster, playing, error, dims])

  const markSaved = useCallback(() => {
    if (savedTimer.current !== null) window.clearTimeout(savedTimer.current)
    setStage('saved')
    savedTimer.current = window.setTimeout(() => {
      savedTimer.current = null
      setStage(prev => prev === 'saved' ? 'idle' : prev)
    }, 2500)
  }, [])

  const cancelLoad = useCallback(() => {
    if (!controller.current) return
    controller.current.abort()
    controller.current = null
    setBusy(false)
    setStage('idle')
    setProgress(null)
    setActiveAction(null)
  }, [])

  const load = useCallback(async (action: 'preview' | 'open' | 'download') => {
    if (controller.current) return
    if (action === 'download' && urls.current.file && info.current) {
      const link = document.createElement('a')
      link.href = urls.current.file; link.download = info.current.name
      document.body.append(link); link.click(); link.remove()
      markSaved()
      return
    }
    lastAction.current = action
    const request = new AbortController()
    controller.current = request
    setBusy(true); setError(''); setActiveAction(action)
    setStage(info.current ? 'downloading' : 'fetching')
    setProgress(null)
    let saved = false
    try {
      await scheduleMedia(async () => {
        if (request.signal.aborted) return
        if (!info.current) setStage('fetching')
        const file = info.current || getCachedMediaInfo(cacheKey) || (transcriptPath && attachmentId
          ? await messagesApi.transcriptMedia(token, messageId, transcriptPath, attachmentId, request.signal)
          : await messagesApi.media(token, messageId, request.signal))
        if (request.signal.aborted) return
        setCachedMediaInfo(cacheKey, file)
        info.current = file; setMedia(file)
        const videoPreview = action === 'preview' && file.mime.startsWith('video/')
        const imagePreview = file.mime.startsWith('image/') && file.mime !== 'image/svg+xml'
        const audioPreview = file.mime.startsWith('audio/')
        if (action === 'preview' && !videoPreview && !imagePreview && !audioPreview) return
        const target = videoPreview ? 'poster' : 'file'
        const path = `/api/media/${encodeURIComponent(file.id)}${videoPreview ? '/thumbnail' : ''}`
        if (!urls.current[target]) {
          // Check L2 in-memory LRU and L3 CacheStorage before hitting the network.
          const cachedUrl = await readPersistentMediaUrl(path)
          if (request.signal.aborted) return
          if (cachedUrl) {
            let measured = getCachedMediaSize(cacheKey)
            if (!videoPreview && imagePreview && !measured) {
              measured = await decodeImageSize(cachedUrl, request.signal)
              if (request.signal.aborted) return
              if (measured) setCachedMediaSize(cacheKey, measured)
            }
            urls.current[target] = cachedUrl
            pendingAnchor.current = captureScrollAnchor(host.current)
            if (videoPreview) {
              setPoster(cachedUrl); setPreviewFailed(false)
            } else {
              if (measured) setDims(measured)
              setFromCache(true)
              setUrl(cachedUrl)
            }
          } else {
            const totalHint = videoPreview ? undefined : file.size
            setStage('downloading')
            setProgress({loaded: 0, total: totalHint ?? null, percent: totalHint ? 0 : null})
            const blob = await messagesApi.blob(token, path, request.signal, {
              totalHint,
              onProgress: p => {
                if (!request.signal.aborted) setProgress(p)
              },
            })
            if (request.signal.aborted) return
            const objectUrl = putCachedMediaBlob(path, blob)
            let measured: MediaDimensions | null = null
            if (!videoPreview && imagePreview) {
              measured = await decodeImageSize(objectUrl, request.signal)
              if (request.signal.aborted) {
                if (!isManagedMediaUrl(objectUrl)) URL.revokeObjectURL(objectUrl)
                return
              }
              if (measured) setCachedMediaSize(cacheKey, measured)
            }
            urls.current[target] = objectUrl
            pendingAnchor.current = captureScrollAnchor(host.current)
            if (videoPreview) {
              setPoster(objectUrl); setPreviewFailed(false)
            } else {
              if (measured) setDims(measured)
              setFromCache(false)
              setUrl(objectUrl)
            }
          }
        }
        if (action === 'open') {
          pendingAnchor.current = captureScrollAnchor(host.current)
          setPlaying(true)
        }
        if (action === 'download') {
          const link = document.createElement('a')
          link.href = urls.current.file; link.download = file.name
          document.body.append(link); link.click(); link.remove()
          saved = true
        }
      }, request.signal)
    } catch (e) {
      if (!request.signal.aborted) {
        pendingAnchor.current = captureScrollAnchor(host.current)
        if (action === 'preview' && info.current?.mime.startsWith('video/')) setPreviewFailed(true)
        else setError(messageError(e))
      }
    } finally {
      if (controller.current === request) {
        controller.current = null
        setBusy(false)
        setActiveAction(null)
        setProgress(null)
        if (saved) markSaved()
        else setStage(prev => prev === 'saved' ? prev : 'idle')
      }
    }
  }, [token, messageId, transcriptPath, attachmentId, cacheKey, markSaved])

  useEffect(() => {
    const cachedInfo = getCachedMediaInfo(cacheKey)
    const cachedFilePath = cachedInfo ? `/api/media/${encodeURIComponent(cachedInfo.id)}` : ''
    const cachedPosterPath = cachedInfo && cachedInfo.mime.startsWith('video/')
      ? `/api/media/${encodeURIComponent(cachedInfo.id)}/thumbnail`
      : ''
    const cachedFileUrl = cachedFilePath ? (getCachedMediaUrl(cachedFilePath) || '') : ''
    const cachedPosterUrl = cachedPosterPath ? (getCachedMediaUrl(cachedPosterPath) || '') : ''
    info.current = cachedInfo; pendingAnchor.current = null
    urls.current = {file: cachedFileUrl, poster: cachedPosterUrl}
    setMedia(cachedInfo); setUrl(cachedFileUrl); setPoster(cachedPosterUrl); setFromCache(Boolean(cachedFileUrl))
    setDims(getCachedMediaSize(cacheKey)); setPlaying(false); setError(''); setBusy(false); setPreviewFailed(false)
    setStage('idle'); setProgress(null); setActiveAction(null)
    const alreadyReady = Boolean(
      cachedInfo && (
        (cachedInfo.mime.startsWith('video/') && cachedPosterUrl) ||
        (!cachedInfo.mime.startsWith('video/') && cachedFileUrl)
      ),
    )
    let observer: IntersectionObserver | undefined
    if (visual && !alreadyReady && host.current) {
      if (!('IntersectionObserver' in window)) void load('preview')
      else {
        const viewport = findMessageViewport(host.current)
        observer = new IntersectionObserver(entries => {
          if (entries.some(entry => entry.isIntersecting)) {observer?.disconnect(); void load('preview')}
        }, {root: viewport, rootMargin: '420px 0px 300px 0px'})
        observer.observe(host.current)
      }
    }
    return () => {
      observer?.disconnect(); controller.current?.abort(); controller.current = null
      if (savedTimer.current !== null) {window.clearTimeout(savedTimer.current); savedTimer.current = null}
      Object.values(urls.current).forEach(value => {
        if (value && !isManagedMediaUrl(value)) URL.revokeObjectURL(value)
      })
      urls.current = {file: '', poster: ''}
    }
  }, [load, visual, cacheKey])

  const isEmoji = kind === 'emoji'
  const placeholderSize = dims ? fitPreviewDimensions(dims.width, dims.height, isEmoji) : null
  const transferVerb = activeAction === 'download' ? t('下载中', 'Downloading') : t('加载中', 'Loading')
  const transferText = stage === 'fetching'
    ? t('正在从微信拉取…', 'Fetching from WeChat…')
    : stage === 'downloading'
      ? `${transferVerb} ${progress ? formatTransferProgress(progress.loaded, progress.total, progress.percent) : ''}`.trim()
      : stage === 'saved'
        ? t('已开始保存', 'Saving started')
        : ''
  const showProgressBar = busy && (stage === 'fetching' || stage === 'downloading')
  const download = busy && activeAction !== 'preview'
    ? <Button variant="ghost" size="icon" aria-label={t('取消下载', 'Cancel download')} title={t('取消', 'Cancel')} onClick={cancelLoad}><X /></Button>
    : <Button variant="ghost" size="icon" disabled={busy} aria-label={t('下载附件', 'Download attachment')} title={stage === 'saved' ? t('已开始保存', 'Saving started') : t('下载附件', 'Download attachment')} onClick={() => void load('download')}>{stage === 'saved' ? <Check className="text-success" /> : <Download />}</Button>

  return <div ref={host} data-slot="media-attachment" data-kind={kind} className="flex min-w-0 max-w-full flex-col gap-2">
    {image && url && !error ? <ImagePreview url={url} name={media?.name || title || t('图片', 'Image')} emoji={isEmoji} intrinsicSize={dims} animateReveal={!fromCache} onError={() => {
        if (info.current) evictCachedMediaUrl(`/api/media/${encodeURIComponent(info.current.id)}`)
        pendingAnchor.current = captureScrollAnchor(host.current); setError(t('图片加载失败，请重试。', 'Failed to load image. Please retry.'))
      }} />
      : video ? <div className="w-80 max-w-full overflow-hidden rounded-xl border border-border/75 bg-card/80 ring-1 ring-border/60">
        {playing && url ? <video src={url} poster={poster || undefined} controls autoPlay playsInline preload="metadata" className="max-h-80 w-full bg-background" onError={() => {pendingAnchor.current = captureScrollAnchor(host.current); setError(t('浏览器无法播放此视频，请下载后查看。', 'Browser cannot play this video. Download it to view.'))}} />
          : <div className="relative flex aspect-video w-full items-center justify-center overflow-hidden bg-muted text-foreground">
            {poster && <img src={poster} alt={title || t('视频缩略图', 'Video thumbnail')} decoding="async" className="absolute inset-0 size-full object-contain" onError={() => {
              if (info.current) evictCachedMediaUrl(`/api/media/${encodeURIComponent(info.current.id)}/thumbnail`)
              if (urls.current.poster && !isManagedMediaUrl(urls.current.poster)) URL.revokeObjectURL(urls.current.poster)
              urls.current.poster = ''; setPoster(''); setPreviewFailed(true)
            }} />}
            {busy && activeAction !== 'preview' ? (
              <div role="status" className="relative z-10 flex items-center gap-2 rounded-full bg-background/85 px-3.5 py-1.5 text-xs font-medium text-foreground shadow-md ring-1 ring-border/80 backdrop-blur-sm tabular-nums">
                <Spinner className="size-3.5 shrink-0" />
                <span>{transferText || t('加载中…', 'Loading…')}</span>
                <button type="button" onClick={cancelLoad} aria-label={t('取消', 'Cancel')} className="ml-0.5 rounded-full p-0.5 text-muted-foreground hover:bg-muted hover:text-foreground">
                  <X className="size-3.5" />
                </button>
              </div>
            ) : (
              <button type="button" aria-label={t('播放 {name}', 'Play {name}', {name: title || t('视频', 'video')})} disabled={busy} onClick={() => void load('open')}
                className="absolute inset-0 flex items-center justify-center focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
                <span className="relative flex size-12 items-center justify-center rounded-full bg-background/75 text-foreground shadow-sm ring-1 ring-border/80 backdrop-blur-sm">{busy ? <Spinner /> : <Play className="ml-0.5 size-5 fill-current" />}</span>
              </button>
            )}
            {showProgressBar && activeAction !== 'preview' && (
              <div className="absolute inset-x-0 bottom-0 z-10 bg-background/40 backdrop-blur-xs">
                <Progress
                  value={stage === 'downloading' ? progress?.percent : null}
                  indeterminate={stage === 'fetching'}
                  className="h-1 rounded-none bg-transparent"
                  label={transferText}
                />
              </div>
            )}
          </div>}
        <div className="flex items-center gap-2 px-3 py-1.5">
          <Film className="size-4 shrink-0 text-muted-foreground" />
          <div className="flex min-w-0 flex-1 flex-col">
            <span className="truncate text-sm">{media?.name || title || t('视频', 'Video')}</span>
            {((busy && activeAction !== 'preview' && playing) || stage === 'saved') && (
              <span className="truncate text-[11px] text-muted-foreground tabular-nums">{transferText}</span>
            )}
          </div>
          {download}
        </div>
        {showProgressBar && activeAction !== 'preview' && playing && (
          <div className="px-3 pb-2">
            <Progress value={stage === 'downloading' ? progress?.percent : null} indeterminate={stage === 'fetching'} label={transferText} />
          </div>
        )}
        {previewFailed && !playing && <p className="px-3 pb-2 text-xs text-muted-foreground">{t('缩略图暂不可用，可点击播放或下载。', 'Thumbnail unavailable. Click to play or download.')}</p>}
      </div>
      : image && !error ? <div
        role="status"
        aria-label={transferText || t('正在加载图片', 'Loading image')}
        style={placeholderSize && dims ? {width: placeholderSize.width, height: placeholderSize.height, aspectRatio: `${dims.width} / ${dims.height}`} : undefined}
        className={placeholderSize
          ? 'wx-media-shimmer flex max-h-80 max-w-full flex-col items-center justify-center gap-2 overflow-hidden rounded-xl bg-muted/60 px-3 ring-1 ring-border/70'
          : isEmoji
            ? 'wx-media-shimmer flex size-32 max-w-full flex-col items-center justify-center gap-2 overflow-hidden rounded-xl bg-muted/60 px-3 ring-1 ring-border/70'
            : 'wx-media-shimmer flex h-48 w-56 max-w-full flex-col items-center justify-center gap-2 overflow-hidden rounded-xl bg-muted/60 px-3 ring-1 ring-border/70'}
      >
        <Spinner />
        {showProgressBar && stage === 'downloading' && progress?.percent !== null && progress && (progress.total === null || progress.total >= 150 * 1024) && (
          <div className="flex w-full max-w-28 flex-col items-center gap-1">
            <Progress value={progress.percent} className="h-1" label={t('图片加载中 {pct}%', 'Loading image {pct}%', {pct: progress.percent})} />
            <span className="text-[11px] text-muted-foreground tabular-nums">{progress.percent}%</span>
          </div>
        )}
      </div>
      : audio && url && !error ? <div className="flex flex-col gap-1.5 rounded-xl border border-border/70 bg-background/50 px-2.5 py-1.5">
        <div className="flex items-center gap-2">
          <audio src={url} controls preload="metadata" className="h-9 max-w-full flex-1" />
          {download}
        </div>
        {stage === 'saved' && <span className="text-[11px] text-muted-foreground">{transferText}</span>}
      </div>
      : audio && busy && !error ? <div role="status" aria-label={transferText || t('正在加载语音', 'Loading audio')} className="flex w-52 max-w-full flex-col gap-1.5 rounded-xl border border-border/70 bg-muted/50 px-3 py-2 text-xs text-muted-foreground">
        <div className="flex items-center gap-2 tabular-nums"><Spinner className="size-3.5 shrink-0" /><span className="truncate">{transferText || t('加载语音…', 'Loading audio…')}</span></div>
        <Progress value={stage === 'downloading' ? progress?.percent : null} indeterminate={stage === 'fetching'} className="h-1" label={transferText} />
      </div>
      : <Attachment state={busy ? 'processing' : error ? 'error' : 'done'} className="min-w-56 max-w-full rounded-xl border-border/70 bg-background/45">
        <AttachmentMedia className="rounded-xl bg-primary/15 text-primary"><FileText /></AttachmentMedia>
        <AttachmentContent>
          <AttachmentTitle>{media?.name || title || t('附件', 'Attachment')}</AttachmentTitle>
          <AttachmentDescription className="tabular-nums">
            {busy || stage === 'saved'
              ? transferText
              : media
                ? formatTransferSize(media.size)
                : previewable ? t('点击查看或下载', 'Click to view or download') : t('点击下载附件', 'Click to download')}
          </AttachmentDescription>
          {showProgressBar && (
            <Progress
              className="mt-1.5"
              value={stage === 'downloading' ? progress?.percent : null}
              indeterminate={stage === 'fetching'}
              label={transferText}
            />
          )}
        </AttachmentContent>
        <AttachmentActions>
          {download}
          {previewable && !url && !error && !busy && (
            <Button variant="ghost" size="sm" onClick={() => void load('open')}><ImageIcon /> {t('查看', 'View')}</Button>
          )}
        </AttachmentActions>
      </Attachment>}
    {error && <Alert variant="destructive"><AlertDescription className="flex flex-wrap items-center gap-2"><span>{error}</span>
      <Button variant="ghost" size="sm" disabled={busy} onClick={() => {
        const retryAction = video ? (lastAction.current === 'download' ? 'download' : 'open') : lastAction.current || (visual ? 'preview' : 'open')
        if (retryAction === 'preview' && video) {
          if (info.current) evictCachedMediaUrl(`/api/media/${encodeURIComponent(info.current.id)}/thumbnail`)
          if (urls.current.poster && !isManagedMediaUrl(urls.current.poster)) URL.revokeObjectURL(urls.current.poster)
          urls.current.poster = ''; setPoster('')
        } else if (urls.current.file) {
          if (info.current) evictCachedMediaUrl(`/api/media/${encodeURIComponent(info.current.id)}`)
          if (!isManagedMediaUrl(urls.current.file)) URL.revokeObjectURL(urls.current.file)
          urls.current.file = ''; setUrl(''); setPlaying(false)
        }
        void load(retryAction)
      }}><RefreshCw className="size-3" />{t('重试', 'Retry')}</Button>
    </AlertDescription></Alert>}
  </div>
})
