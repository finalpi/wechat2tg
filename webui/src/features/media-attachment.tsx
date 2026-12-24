import {memo, Suspense, lazy, useCallback, useEffect, useLayoutEffect, useRef, useState} from 'react'
import {
  Check,
  Copy,
  Download,
  Eye,
  FileArchive,
  FileCode2,
  FileSpreadsheet,
  FileText,
  Music,
  Play,
  Presentation,
  RefreshCw,
  X,
} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Spinner} from '@/components/ui/spinner'
import {Progress, formatTransferProgress, formatTransferSize} from '@/components/ui/progress'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Attachment, AttachmentMedia, AttachmentContent, AttachmentTitle, AttachmentDescription, AttachmentActions} from '@/components/ui/attachment'
import {messagesApi, messageError, type MediaFile, type TransferProgress} from '@/lib/messages-api'
import {createMediaQueue} from '@/lib/media-queue'
import {copyTextToClipboard, useContextMenuContributor, type ContextMenuItemSpec} from '@/lib/context-menu'
import {
  evictCachedMediaUrl,
  getCachedMediaBlob,
  getCachedMediaInfo,
  getCachedMediaUrl,
  isManagedMediaUrl,
  putCachedMediaBlob,
  readPersistentMediaBlob,
  setCachedMediaInfo,
} from '@/lib/media-cache'
import {canOfflinePreview, detectPreviewKind} from '@/lib/offline-file-preview'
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

const FilePreviewDialog = lazy(() =>
  import('./file-preview-dialog').then(m => ({default: m.FilePreviewDialog})),
)

const scheduleMedia = createMediaQueue(4, {lifo: true})

type TransferStage = 'idle' | 'fetching' | 'downloading' | 'saved'
type LoadAction = 'preview' | 'open' | 'download' | 'preview-file'

export const MediaAttachment = memo(function MediaAttachment({token, messageId, title, kind, size, transcriptPath, attachmentId}: {
  token: string; messageId: number; title?: string; kind?: string; size?: number; transcriptPath?: string; attachmentId?: string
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
  const initialFileBlob = initialFilePath ? getCachedMediaBlob(initialFilePath) : null
  const initialPosterUrl = initialPosterPath ? (getCachedMediaUrl(initialPosterPath) || '') : ''
  const info = useRef<MediaFile | null>(initialInfo)
  const urls = useRef({file: initialFileUrl, poster: initialPosterUrl})
  const fileBlobRef = useRef<Blob | null>(initialFileBlob)
  const pendingAnchor = useRef<ScrollAnchorSnapshot | null>(null)
  const savedTimer = useRef<number | null>(null)
  const [media, setMedia] = useState<MediaFile | null>(initialInfo)
  const [url, setUrl] = useState(initialFileUrl)
  const [fileBlob, setFileBlob] = useState<Blob | null>(initialFileBlob)
  const [filePreviewOpen, setFilePreviewOpen] = useState(false)
  const [imageViewerOpen, setImageViewerOpen] = useState(false)
  const [poster, setPoster] = useState(initialPosterUrl)
  const [fromCache, setFromCache] = useState(Boolean(initialFileUrl))
  const [dims, setDims] = useState<MediaDimensions | null>(() => getCachedMediaSize(cacheKey))
  const [busy, setBusy] = useState(false)
  const [stage, setStage] = useState<TransferStage>('idle')
  const [progress, setProgress] = useState<TransferProgress | null>(null)
  const [activeAction, setActiveAction] = useState<LoadAction | null>(null)
  const [playing, setPlaying] = useState(false)
  const [error, setError] = useState('')
  const [previewFailed, setPreviewFailed] = useState(false)
  const lastAction = useRef<LoadAction>('preview')
  const displayName = media?.name || title || ''
  const visual = ['image', 'emoji', 'video', 'voice'].includes(kind || '')
  const isAudioName = /\.(mp3|wav|m4a|ogg|oga|opus|aac|flac|weba)$/i.test(displayName)
  const image = media ? media.mime.startsWith('image/') && media.mime !== 'image/svg+xml' : kind === 'image' || kind === 'emoji'
  const video = media ? media.mime.startsWith('video/') : kind === 'video'
  const audio = media ? media.mime.startsWith('audio/') || isAudioName : ['audio', 'voice'].includes(kind || '') || isAudioName
  const previewable = image || video || audio
  const filePreviewKind = detectPreviewKind(displayName, media?.mime)
  const filePreviewable = !previewable && canOfflinePreview(displayName, media?.mime)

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

  const load = useCallback(async (action: LoadAction) => {
    if (controller.current) return
    if (action === 'download' && urls.current.file && info.current) {
      const link = document.createElement('a')
      link.href = urls.current.file; link.download = info.current.name
      document.body.append(link); link.click(); link.remove()
      markSaved()
      return
    }
    if (action === 'preview-file' && fileBlobRef.current && urls.current.file) {
      setFilePreviewOpen(true)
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
        const needsBlob = action === 'preview-file' && !fileBlobRef.current
        if (!urls.current[target] || needsBlob) {
          // Check L2 in-memory LRU and L3 CacheStorage before hitting the network.
          const cached = await readPersistentMediaBlob(path)
          if (request.signal.aborted) return
          if (cached) {
            let measured = getCachedMediaSize(cacheKey)
            if (!videoPreview && imagePreview && !measured) {
              measured = await decodeImageSize(cached.url, request.signal)
              if (request.signal.aborted) return
              if (measured) setCachedMediaSize(cacheKey, measured)
            }
            urls.current[target] = cached.url
            if (!videoPreview) {
              fileBlobRef.current = cached.blob
              setFileBlob(cached.blob)
            }
            pendingAnchor.current = captureScrollAnchor(host.current)
            if (videoPreview) {
              setPoster(cached.url); setPreviewFailed(false)
            } else {
              if (measured) setDims(measured)
              setFromCache(true)
              setUrl(cached.url)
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
            if (!videoPreview) {
              fileBlobRef.current = blob
              setFileBlob(blob)
            }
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
        if (action === 'preview-file') {
          setFilePreviewOpen(true)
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
    const cachedFileBlob = cachedFilePath ? getCachedMediaBlob(cachedFilePath) : null
    const cachedPosterUrl = cachedPosterPath ? (getCachedMediaUrl(cachedPosterPath) || '') : ''
    info.current = cachedInfo; pendingAnchor.current = null
    urls.current = {file: cachedFileUrl, poster: cachedPosterUrl}
    fileBlobRef.current = cachedFileBlob
    setMedia(cachedInfo); setUrl(cachedFileUrl); setFileBlob(cachedFileBlob); setFilePreviewOpen(false); setPoster(cachedPosterUrl); setFromCache(Boolean(cachedFileUrl))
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
  const transferVerb = activeAction === 'download'
    ? t('下载中', 'Downloading')
    : activeAction === 'preview-file'
      ? t('准备预览', 'Preparing preview')
      : t('加载中', 'Loading')
  const transferText = stage === 'fetching'
    ? t('正在从微信拉取…', 'Fetching from WeChat…')
    : stage === 'downloading'
      ? `${transferVerb} ${progress ? formatTransferProgress(progress.loaded, progress.total, progress.percent) : ''}`.trim()
      : stage === 'saved'
        ? t('已开始保存', 'Saving started')
        : ''
  const showProgressBar = busy && (stage === 'fetching' || stage === 'downloading')

  useContextMenuContributor(host, () => {
    const items: ContextMenuItemSpec[] = []
    if (busy && activeAction !== 'preview') {
      items.push({
        id: 'media-cancel',
        icon: <X className="size-4" />,
        label: t('取消下载', 'Cancel download'),
        onSelect: cancelLoad,
      })
      return {id: 'media-transfer', items}
    }
    if (image) {
      if (url) {
        items.push({
          id: 'media-image-view',
          icon: <Eye className="size-4" />,
          label: t('查看大图', 'View image'),
          onSelect: () => setImageViewerOpen(true),
        })
      }
      items.push({
        id: 'media-image-download',
        icon: stage === 'saved' ? <Check className="size-4 text-success" /> : <Download className="size-4" />,
        label: stage === 'saved' ? t('已开始保存', 'Saving started') : t('下载图片', 'Download image'),
        disabled: busy,
        onSelect: () => void load('download'),
      })
      return {id: 'media-image', items}
    }
    if (video) {
      if (!playing) {
        items.push({
          id: 'media-video-play',
          icon: <Play className="size-4" />,
          label: t('播放视频', 'Play video'),
          disabled: busy,
          onSelect: () => void load('open'),
        })
      }
      items.push({
        id: 'media-video-download',
        icon: stage === 'saved' ? <Check className="size-4 text-success" /> : <Download className="size-4" />,
        label: stage === 'saved' ? t('已开始保存', 'Saving started') : t('下载视频', 'Download video'),
        disabled: busy,
        onSelect: () => void load('download'),
      })
      return {id: 'media-video', items}
    }
    if (audio) {
      if (!url) {
        items.push({
          id: 'media-audio-play',
          icon: <Play className="size-4" />,
          label: t('播放音频', 'Play audio'),
          disabled: busy,
          onSelect: () => void load('open'),
        })
      }
      items.push({
        id: 'media-audio-download',
        icon: stage === 'saved' ? <Check className="size-4 text-success" /> : <Download className="size-4" />,
        label: stage === 'saved' ? t('已开始保存', 'Saving started') : t('下载音频', 'Download audio'),
        disabled: busy,
        onSelect: () => void load('download'),
      })
      return {id: 'media-audio', items}
    }
    if (filePreviewable) {
      items.push({
        id: 'media-file-preview',
        icon: <Eye className="size-4" />,
        label: t('预览文件', 'Preview file'),
        disabled: busy,
        onSelect: () => void load('preview-file'),
      })
    }
    items.push({
      id: 'media-file-download',
      icon: stage === 'saved' ? <Check className="size-4 text-success" /> : <Download className="size-4" />,
      label: stage === 'saved' ? t('已开始保存', 'Saving started') : t('下载文件', 'Download file'),
      disabled: busy,
      onSelect: () => void load('download'),
    })
    if (displayName) {
      items.push({
        id: 'media-file-copy-name',
        icon: <Copy className="size-4" />,
        label: t('复制文件名', 'Copy filename'),
        onSelect: () => void copyTextToClipboard(displayName),
      })
    }
    return {id: 'media-file', items}
  })

  const fileIcon = audio
    ? <Music className="size-4" />
    : filePreviewKind === 'xlsx' || filePreviewKind === 'csv' || filePreviewKind === 'tsv'
      ? <FileSpreadsheet className="size-4" />
      : filePreviewKind === 'pptx'
        ? <Presentation className="size-4" />
        : filePreviewKind === 'zip'
          ? <FileArchive className="size-4" />
          : filePreviewKind === 'json' || filePreviewKind === 'text' || filePreviewKind === 'markdown'
            ? <FileCode2 className="size-4" />
            : <FileText className="size-4" />

  const handleCardPrimaryAction = () => {
    if (busy) return
    if (previewable) {
      void load('open')
    } else if (filePreviewable) {
      void load('preview-file')
    } else {
      void load('download')
    }
  }

  return <div ref={host} data-slot="media-attachment" data-kind={kind} className="flex min-w-0 max-w-full flex-col gap-2">
    {image && url && !error ? <ImagePreview url={url} name={media?.name || title || t('图片', 'Image')} emoji={isEmoji} intrinsicSize={dims} animateReveal={!fromCache} open={imageViewerOpen} onOpenChange={setImageViewerOpen} onError={() => {
        if (info.current) evictCachedMediaUrl(`/api/media/${encodeURIComponent(info.current.id)}`)
        pendingAnchor.current = captureScrollAnchor(host.current); setError(t('图片加载失败，请重试。', 'Failed to load image. Please retry.'))
      }} />
      : video ? <div className="group/video relative w-fit max-w-[min(100%,22rem)] overflow-hidden rounded-[12px] border border-border bg-muted">
        {playing && url ? <video src={url} poster={poster || undefined} controls autoPlay playsInline preload="metadata" className="block max-h-80 max-w-full bg-black" onError={() => {pendingAnchor.current = captureScrollAnchor(host.current); setError(t('浏览器无法播放此视频，请下载后查看。', 'Browser cannot play this video. Download it to view.'))}} />
          : <div className="relative flex min-h-36 min-w-44 items-center justify-center overflow-hidden bg-muted text-foreground">
            {poster ? <img src={poster} alt={title || t('视频缩略图', 'Video thumbnail')} decoding="async" className="block max-h-80 max-w-full object-contain" onError={() => {
              if (info.current) evictCachedMediaUrl(`/api/media/${encodeURIComponent(info.current.id)}/thumbnail`)
              if (urls.current.poster && !isManagedMediaUrl(urls.current.poster)) URL.revokeObjectURL(urls.current.poster)
              urls.current.poster = ''; setPoster(''); setPreviewFailed(true)
            }} /> : <div className="aspect-video w-64 max-w-full" />}
            {busy && activeAction !== 'preview' ? (
              <div role="status" className="absolute z-10 flex items-center gap-2 rounded-full border border-border bg-background/95 px-3.5 py-1.5 text-xs font-medium text-foreground shadow-sm tabular-nums">
                <Spinner className="size-3.5 shrink-0" />
                <span>{transferText || t('加载中…', 'Loading…')}</span>
                <button type="button" onClick={cancelLoad} aria-label={t('取消', 'Cancel')} className="ml-0.5 rounded-full p-0.5 text-muted-foreground hover:bg-muted hover:text-foreground">
                  <X className="size-3.5" />
                </button>
              </div>
            ) : (
              <button type="button" aria-label={t('播放 {name}', 'Play {name}', {name: title || t('视频', 'video')})} disabled={busy} onClick={() => void load('open')}
                className="absolute inset-0 flex items-center justify-center focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
                <span className="relative flex size-11 items-center justify-center rounded-full border border-white/25 bg-black/65 text-white shadow-sm transition-transform duration-150 hover:scale-105">{busy ? <Spinner className="text-white" /> : <Play className="ml-0.5 size-5 fill-current" />}</span>
              </button>
            )}
            {showProgressBar && activeAction !== 'preview' && (
              <div className="absolute inset-x-0 bottom-0 z-10 bg-background/80">
                <Progress
                  value={stage === 'downloading' ? progress?.percent : null}
                  indeterminate={stage === 'fetching'}
                  className="h-1 rounded-none bg-transparent"
                  label={transferText}
                />
              </div>
            )}
          </div>}
        {previewFailed && !playing && <p className="px-3 py-1.5 text-xs text-muted-foreground">{t('缩略图暂不可用，可点击播放或下载。', 'Thumbnail unavailable. Click to play or download.')}</p>}
      </div>
      : image && !error ? <div
        role="status"
        aria-label={transferText || t('正在加载图片', 'Loading image')}
        style={placeholderSize && dims ? {width: placeholderSize.width, height: placeholderSize.height, aspectRatio: `${dims.width} / ${dims.height}`} : undefined}
        className={placeholderSize
          ? 'wx-media-shimmer flex max-h-80 max-w-full flex-col items-center justify-center gap-2 overflow-hidden rounded-[10px] border border-border bg-muted/50 px-3'
          : isEmoji
            ? 'wx-media-shimmer flex size-32 max-w-full flex-col items-center justify-center gap-2 overflow-hidden rounded-[10px] border border-border bg-muted/50 px-3'
            : 'wx-media-shimmer flex h-48 w-56 max-w-full flex-col items-center justify-center gap-2 overflow-hidden rounded-[10px] border border-border bg-muted/50 px-3'}
      >
        <Spinner />
        {showProgressBar && stage === 'downloading' && progress?.percent !== null && progress && (progress.total === null || progress.total >= 150 * 1024) && (
          <div className="flex w-full max-w-28 flex-col items-center gap-1">
            <Progress value={progress.percent} className="h-1" label={t('图片加载中 {pct}%', 'Loading image {pct}%', {pct: progress.percent})} />
            <span className="text-[11px] text-muted-foreground tabular-nums">{progress.percent}%</span>
          </div>
        )}
      </div>
      : audio && url && !error ? <div className="flex min-w-56 max-w-full flex-col gap-1.5">
        {(media?.name || title) && <span className="truncate text-[13px] font-medium text-foreground">{media?.name || title}</span>}
        <audio src={url} controls autoPlay={playing} preload="metadata" className="h-9 max-w-full" />
        {stage === 'saved' && <span className="text-[11px] text-muted-foreground">{transferText}</span>}
      </div>
      : audio && busy && !error ? <div role="status" aria-label={transferText || t('正在加载音频', 'Loading audio')} className="flex w-52 max-w-full flex-col gap-1.5 text-xs text-muted-foreground">
        <div className="flex items-center gap-2 tabular-nums"><Spinner className="size-3.5 shrink-0" /><span className="truncate">{transferText || t('加载音频…', 'Loading audio…')}</span></div>
        <Progress value={stage === 'downloading' ? progress?.percent : null} indeterminate={stage === 'fetching'} className="h-1" label={transferText} />
      </div>
      : <Attachment state={busy ? 'processing' : error ? 'error' : 'done'} className="w-full min-w-52 max-w-full gap-2.5 border-0 bg-transparent p-0">
        <button
          type="button"
          disabled={busy}
          onClick={handleCardPrimaryAction}
          title={filePreviewable ? t('点击预览文件', 'Click to preview file') : previewable ? t('点击查看', 'Click to view') : t('点击下载', 'Click to download')}
          className="flex min-w-0 flex-1 items-center gap-2.5 rounded-[8px] text-left transition-opacity hover:opacity-85 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-default"
        >
          <AttachmentMedia className="size-9 rounded-[8px] border border-border/70 bg-background/80 text-foreground/80">
            {fileIcon}
          </AttachmentMedia>
          <AttachmentContent>
            <AttachmentTitle className="line-clamp-2 whitespace-normal break-all text-[14px] font-medium leading-snug">{displayName || t('附件', 'Attachment')}</AttachmentTitle>
            <AttachmentDescription className="tabular-nums text-[12px]">
              {busy || stage === 'saved'
                ? transferText
                : media?.size
                  ? formatTransferSize(media.size)
                  : size && size > 0
                    ? formatTransferSize(size)
                    : audio ? t('音频文件', 'Audio file') : filePreviewable ? t('点击预览或下载', 'Click to preview or download') : previewable ? t('点击查看或下载', 'Click to view or download') : t('点击下载', 'Download')}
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
        </button>
        {busy && activeAction !== 'preview' && (
          <AttachmentActions className="gap-0.5">
            <Button
              variant="ghost"
              size="icon"
              className="size-8 shrink-0 rounded-full opacity-75 transition-opacity hover:bg-foreground/10 hover:opacity-100"
              aria-label={t('取消下载', 'Cancel download')}
              title={t('取消', 'Cancel')}
              onClick={cancelLoad}
            >
              <X className="size-4" />
            </Button>
          </AttachmentActions>
        )}
      </Attachment>}
    {filePreviewOpen && (
      <Suspense fallback={null}>
        <FilePreviewDialog
          open={filePreviewOpen}
          onOpenChange={setFilePreviewOpen}
          name={displayName || t('附件', 'Attachment')}
          mime={media?.mime}
          size={media?.size || size}
          blob={fileBlob}
          url={url}
          onDownload={() => void load('download')}
        />
      </Suspense>
    )}
    {error && <Alert variant="destructive"><AlertDescription className="flex flex-wrap items-center gap-2"><span>{error}</span>
      <Button variant="ghost" size="sm" disabled={busy} onClick={() => {
        const retryAction = video ? (lastAction.current === 'download' ? 'download' : 'open') : lastAction.current || (visual ? 'preview' : 'open')
        if (retryAction === 'preview' && video) {
          if (info.current) evictCachedMediaUrl(`/api/media/${encodeURIComponent(info.current.id)}/thumbnail`)
          if (urls.current.poster && !isManagedMediaUrl(urls.current.poster)) URL.revokeObjectURL(urls.current.poster)
          urls.current.poster = ''; setPoster('')
        } else if (urls.current.file || fileBlobRef.current) {
          if (info.current) evictCachedMediaUrl(`/api/media/${encodeURIComponent(info.current.id)}`)
          if (urls.current.file && !isManagedMediaUrl(urls.current.file)) URL.revokeObjectURL(urls.current.file)
          urls.current.file = ''; fileBlobRef.current = null; setUrl(''); setFileBlob(null); setPlaying(false)
        }
        void load(retryAction)
      }}><RefreshCw className="size-3" />{t('重试', 'Retry')}</Button>
    </AlertDescription></Alert>}
  </div>
})
