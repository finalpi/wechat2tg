import {memo, useCallback, useEffect, useLayoutEffect, useRef, useState} from 'react'
import {Download, FileText, Film, ImageIcon, Play, RefreshCw} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Spinner} from '@/components/ui/spinner'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Attachment, AttachmentMedia, AttachmentContent, AttachmentTitle, AttachmentDescription, AttachmentActions} from '@/components/ui/attachment'
import {messagesApi, messageError, type MediaFile} from '@/lib/messages-api'
import {createMediaQueue} from '@/lib/media-queue'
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
import {ImagePreview} from './image-preview'

const scheduleMedia = createMediaQueue(4, {lifo: true})

export const MediaAttachment = memo(function MediaAttachment({token, messageId, title, kind, transcriptPath, attachmentId}: {
  token: string; messageId: number; title?: string; kind?: string; transcriptPath?: string; attachmentId?: string
}) {
  const cacheKey = `${messageId}:${transcriptPath || ''}:${attachmentId || ''}`
  const host = useRef<HTMLDivElement>(null)
  const controller = useRef<AbortController | null>(null)
  const info = useRef<MediaFile | null>(null)
  const urls = useRef({file: '', poster: ''})
  const pendingAnchor = useRef<ScrollAnchorSnapshot | null>(null)
  const [media, setMedia] = useState<MediaFile | null>(null)
  const [url, setUrl] = useState('')
  const [poster, setPoster] = useState('')
  const [dims, setDims] = useState<MediaDimensions | null>(() => getCachedMediaSize(cacheKey))
  const [busy, setBusy] = useState(false)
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

  const load = useCallback(async (action: 'preview' | 'open' | 'download') => {
    if (controller.current) return
    lastAction.current = action
    const request = new AbortController()
    controller.current = request
    setBusy(true); setError('')
    try {
      await scheduleMedia(async () => {
        if (request.signal.aborted) return
        const file = info.current || (transcriptPath && attachmentId
          ? await messagesApi.transcriptMedia(token, messageId, transcriptPath, attachmentId, request.signal)
          : await messagesApi.media(token, messageId, request.signal))
        if (request.signal.aborted) return
        info.current = file; setMedia(file)
        const videoPreview = action === 'preview' && file.mime.startsWith('video/')
        const imagePreview = file.mime.startsWith('image/') && file.mime !== 'image/svg+xml'
        const audioPreview = file.mime.startsWith('audio/')
        if (action === 'preview' && !videoPreview && !imagePreview && !audioPreview) return
        const target = videoPreview ? 'poster' : 'file'
        if (!urls.current[target]) {
          const path = `/api/media/${encodeURIComponent(file.id)}${videoPreview ? '/thumbnail' : ''}`
          const blob = await messagesApi.blob(token, path, request.signal)
          if (request.signal.aborted) return
          const objectUrl = URL.createObjectURL(blob)
          let measured: MediaDimensions | null = null
          if (!videoPreview && imagePreview) {
            measured = await decodeImageSize(objectUrl, request.signal)
            if (request.signal.aborted) {
              URL.revokeObjectURL(objectUrl)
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
            setUrl(objectUrl)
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
        }
      }, request.signal)
    } catch (e) {
      if (!request.signal.aborted) {
        pendingAnchor.current = captureScrollAnchor(host.current)
        if (action === 'preview' && info.current?.mime.startsWith('video/')) setPreviewFailed(true)
        else setError(messageError(e))
      }
    } finally {
      if (controller.current === request) {controller.current = null; setBusy(false)}
    }
  }, [token, messageId, transcriptPath, attachmentId, cacheKey])

  useEffect(() => {
    info.current = null; pendingAnchor.current = null
    setMedia(null); setUrl(''); setPoster(''); setDims(getCachedMediaSize(cacheKey)); setPlaying(false); setError(''); setBusy(false); setPreviewFailed(false)
    let observer: IntersectionObserver | undefined
    if (visual && host.current) {
      if (!('IntersectionObserver' in window)) void load('preview')
      else {
        const viewport = findMessageViewport(host.current)
        observer = new IntersectionObserver(entries => {
          if (entries.some(entry => entry.isIntersecting)) {observer?.disconnect(); void load('preview')}
        }, {root: viewport, rootMargin: '800px 0px 400px 0px'})
        observer.observe(host.current)
      }
    }
    return () => {
      observer?.disconnect(); controller.current?.abort(); controller.current = null
      Object.values(urls.current).forEach(value => {if (value) URL.revokeObjectURL(value)})
      urls.current = {file: '', poster: ''}
    }
  }, [load, visual, cacheKey])

  const isEmoji = kind === 'emoji'
  const placeholderSize = dims ? fitPreviewDimensions(dims.width, dims.height, isEmoji) : null
  const download = <Button variant="ghost" size="icon" disabled={busy} aria-label="下载附件" onClick={() => void load('download')}><Download /></Button>
  return <div ref={host} data-slot="media-attachment" data-kind={kind} className="flex min-w-0 max-w-full flex-col gap-2">
    {image && url && !error ? <ImagePreview url={url} name={media?.name || title || '图片'} emoji={isEmoji} intrinsicSize={dims} onError={() => {pendingAnchor.current = captureScrollAnchor(host.current); setError('图片加载失败，请重试。')}} />
      : video ? <div className="w-80 max-w-full overflow-hidden rounded-xl border border-border/75 bg-card/80 ring-1 ring-border/60">
        {playing && url ? <video src={url} poster={poster || undefined} controls autoPlay playsInline preload="metadata" className="max-h-80 w-full bg-background" onError={() => {pendingAnchor.current = captureScrollAnchor(host.current); setError('浏览器无法播放此视频，请下载后查看。')}} />
          : <button type="button" aria-label={`播放 ${title || '视频'}`} disabled={busy} onClick={() => void load('open')}
            className="relative flex aspect-video w-full items-center justify-center overflow-hidden bg-muted text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
            {poster && <img src={poster} alt={title || '视频缩略图'} decoding="async" className="absolute inset-0 size-full object-contain" onError={() => {if (urls.current.poster) {URL.revokeObjectURL(urls.current.poster); urls.current.poster = ''} setPoster(''); setPreviewFailed(true)}} />}
            <span className="relative flex size-12 items-center justify-center rounded-full bg-background/75 text-foreground shadow-sm ring-1 ring-border/80 backdrop-blur-sm">{busy ? <Spinner /> : <Play className="ml-0.5 size-5 fill-current" />}</span>
          </button>}
        <div className="flex items-center gap-2 px-3 py-1.5">
          <Film className="size-4 shrink-0 text-muted-foreground" /><span className="min-w-0 flex-1 truncate text-sm">{media?.name || title || '视频'}</span>{download}
        </div>
        {previewFailed && !playing && <p className="px-3 pb-2 text-xs text-muted-foreground">缩略图暂不可用，可点击播放或下载。</p>}
      </div>
      : image && !error ? <div
        role="status"
        aria-label="正在加载图片"
        style={placeholderSize && dims ? {width: placeholderSize.width, aspectRatio: `${dims.width} / ${dims.height}`} : undefined}
        className={placeholderSize
          ? 'flex max-h-80 max-w-full items-center justify-center rounded-xl bg-muted/60 ring-1 ring-border/70'
          : isEmoji
            ? 'flex size-32 max-w-full items-center justify-center rounded-xl bg-muted/60 ring-1 ring-border/70'
            : 'flex h-48 w-56 max-w-full items-center justify-center rounded-xl bg-muted/60 ring-1 ring-border/70'}
      ><Spinner /></div>
      : audio && url && !error ? <div className="flex items-center gap-2 rounded-xl border border-border/70 bg-background/50 px-2.5 py-1.5">
        <audio src={url} controls preload="metadata" className="h-9 max-w-full flex-1" />
        {download}
      </div>
      : audio && busy && !error ? <div role="status" aria-label="正在加载语音" className="flex h-11 w-48 max-w-full items-center gap-2 rounded-xl border border-border/70 bg-muted/50 px-3 text-xs text-muted-foreground"><Spinner className="size-4" />加载语音…</div>
      : <Attachment state={busy ? 'processing' : error ? 'error' : 'done'} className="rounded-xl border-border/70 bg-background/45">
        <AttachmentMedia className="rounded-xl bg-primary/15 text-primary"><FileText /></AttachmentMedia>
        <AttachmentContent><AttachmentTitle>{media?.name || title || '附件'}</AttachmentTitle>
          <AttachmentDescription className="tabular-nums">{media ? `${(media.size / 1024 / 1024).toFixed(1)} MB` : previewable ? '点击查看或下载' : '点击下载附件'}</AttachmentDescription></AttachmentContent>
        <AttachmentActions>{download}{previewable && !url && !error && <Button variant="ghost" size="sm" disabled={busy} onClick={() => void load('open')}>{busy ? <Spinner /> : <ImageIcon />} 查看</Button>}</AttachmentActions>
      </Attachment>}
    {error && <Alert variant="destructive"><AlertDescription className="flex flex-wrap items-center gap-2"><span>{error}</span>
      <Button variant="ghost" size="sm" disabled={busy} onClick={() => {
        const retryAction = video ? (lastAction.current === 'download' ? 'download' : 'open') : lastAction.current || (visual ? 'preview' : 'open')
        if (retryAction === 'preview' && video) {
          if (urls.current.poster) {URL.revokeObjectURL(urls.current.poster); urls.current.poster = ''; setPoster('')}
        } else if (urls.current.file) {
          URL.revokeObjectURL(urls.current.file); urls.current.file = ''; setUrl(''); setPlaying(false)
        }
        void load(retryAction)
      }}><RefreshCw className="size-3" />重试</Button>
    </AlertDescription></Alert>}
  </div>
})
