import {memo, useCallback, useEffect, useRef, useState} from 'react'
import {Archive, Heart, Image as ImageIcon, MessageCircle} from 'lucide-react'
import {
  CfArrowUp as Send,
  CfDownload as Download,
  CfGlobe as Compass,
  CfPerson,
  CfPlay as Play,
  CfRefresh as RefreshCw,
  CfSearch as Search,
} from '@/components/campfire-icons'
import {Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle} from '@/components/ui/dialog'
import {Button} from '@/components/ui/button'
import {Input} from '@/components/ui/input'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Spinner} from '@/components/ui/spinner'
import {Tabs, TabsList, TabsTrigger} from '@/components/ui/tabs'
import {messagesApi, messageError, type Contact, type MomentItem, type SavedMomentContact} from '@/lib/messages-api'
import {
  evictCachedMediaUrl,
  getCachedMediaUrl,
  isManagedMediaUrl,
  putCachedMediaBlob,
  readPersistentMediaUrl,
} from '@/lib/media-cache'
import {formatConversationTime} from '@/lib/wechat-time'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'
import {ImagePreview} from './image-preview'

function formatDuration(seconds?: number): string {
  if (!seconds || !Number.isFinite(seconds) || seconds <= 0) return ''
  const total = Math.round(seconds)
  const mins = Math.floor(total / 60)
  const secs = total % 60
  return `${mins}:${String(secs).padStart(2, '0')}`
}

const MomentPhotoTile = memo(function MomentPhotoTile({
  token,
  path,
  filename,
  single,
}: {
  token: string
  path: string
  filename: string
  single: boolean
}) {
  const [url, setUrl] = useState(() => getCachedMediaUrl(path) || '')
  const [failed, setFailed] = useState(false)

  useEffect(() => {
    const cached = getCachedMediaUrl(path)
    if (cached) {
      setUrl(cached)
      setFailed(false)
      return
    }
    const controller = new AbortController()
    let localUrl = ''
    setUrl('')
    setFailed(false)
    void (async () => {
      try {
        const persisted = await readPersistentMediaUrl(path)
        if (controller.signal.aborted) return
        if (persisted) {
          setUrl(persisted)
          return
        }
        const blob = await messagesApi.blob(token, path, controller.signal)
        if (controller.signal.aborted) return
        const cachedUrl = putCachedMediaBlob(path, blob)
        localUrl = cachedUrl
        setUrl(cachedUrl)
      } catch {
        if (!controller.signal.aborted) setFailed(true)
      }
    })()
    return () => {
      controller.abort()
      if (localUrl && !isManagedMediaUrl(localUrl)) URL.revokeObjectURL(localUrl)
    }
  }, [token, path])

  if (failed) return null
  if (!url) {
    return (
      <div
        className={cn(
          'wx-media-shimmer overflow-hidden rounded-[10px] border border-border bg-muted/60',
          single ? 'h-44 w-56' : 'aspect-square w-full',
        )}
      />
    )
  }
  return (
    <div className={cn('overflow-hidden rounded-[10px]', !single && 'aspect-square w-full [&>button]:size-full [&_img]:size-full [&_img]:max-h-none [&_img]:max-w-none [&_img]:object-cover')}>
      <ImagePreview
        url={url}
        name={filename}
        onError={() => {
          evictCachedMediaUrl(path)
          setFailed(true)
        }}
      />
    </div>
  )
})

const MomentVideoPlayer = memo(function MomentVideoPlayer({
  token,
  videoPath,
  thumbPath,
  duration,
  filename,
}: {
  token: string
  videoPath: string
  thumbPath: string
  duration?: number
  filename: string
}) {
  const {t} = useI18n()
  const [posterUrl, setPosterUrl] = useState(() => (thumbPath ? getCachedMediaUrl(thumbPath) || '' : ''))
  const [videoUrl, setVideoUrl] = useState(() => (videoPath ? getCachedMediaUrl(videoPath) || '' : ''))
  const [loadingVideo, setLoadingVideo] = useState(false)
  const [playing, setPlaying] = useState(false)
  const [videoError, setVideoError] = useState(false)
  const abortRef = useRef<AbortController | null>(null)

  useEffect(() => {
    if (!thumbPath) return
    const cached = getCachedMediaUrl(thumbPath)
    if (cached) {
      setPosterUrl(cached)
      return
    }
    const controller = new AbortController()
    let localUrl = ''
    void (async () => {
      try {
        const persisted = await readPersistentMediaUrl(thumbPath)
        if (controller.signal.aborted) return
        if (persisted) {
          setPosterUrl(persisted)
          return
        }
        const blob = await messagesApi.blob(token, thumbPath, controller.signal)
        if (controller.signal.aborted) return
        const cachedUrl = putCachedMediaBlob(thumbPath, blob)
        localUrl = cachedUrl
        setPosterUrl(cachedUrl)
      } catch {
        // Ignore missing thumbnail; play button still works
      }
    })()
    return () => {
      controller.abort()
      if (localUrl && !isManagedMediaUrl(localUrl)) URL.revokeObjectURL(localUrl)
    }
  }, [token, thumbPath])

  useEffect(() => () => {abortRef.current?.abort()}, [])

  const loadVideoBlobUrl = useCallback(async (): Promise<string | null> => {
    if (!videoPath) return null
    const cached = getCachedMediaUrl(videoPath)
    if (cached) {
      setVideoUrl(cached)
      return cached
    }
    abortRef.current?.abort()
    const controller = new AbortController()
    abortRef.current = controller
    setLoadingVideo(true)
    setVideoError(false)
    try {
      const persisted = await readPersistentMediaUrl(videoPath)
      if (controller.signal.aborted) return null
      if (persisted) {
        setVideoUrl(persisted)
        return persisted
      }
      const blob = await messagesApi.blob(token, videoPath, controller.signal)
      if (controller.signal.aborted) return null
      const url = putCachedMediaBlob(videoPath, blob)
      setVideoUrl(url)
      return url
    } catch {
      if (!controller.signal.aborted) setVideoError(true)
      return null
    } finally {
      if (abortRef.current === controller) abortRef.current = null
      setLoadingVideo(false)
    }
  }, [token, videoPath])

  const handlePlay = async () => {
    if (loadingVideo) return
    const url = videoUrl || await loadVideoBlobUrl()
    if (url) {
      setVideoError(false)
      setPlaying(true)
    }
  }

  const handleDownload = async () => {
    if (loadingVideo) return
    const url = videoUrl || await loadVideoBlobUrl()
    if (!url) return
    const link = document.createElement('a')
    link.href = url
    link.download = filename
    document.body.appendChild(link)
    link.click()
    link.remove()
  }

  const durationLabel = formatDuration(duration)

  return (
    <div className="group/mvideo relative w-fit max-w-[min(100%,20rem)] overflow-hidden rounded-[12px] border border-border bg-black">
      {playing && videoUrl && !videoError ? (
        <video
          src={videoUrl}
          poster={posterUrl || undefined}
          controls
          autoPlay
          playsInline
          preload="metadata"
          className="block max-h-80 max-w-full bg-black"
          onError={() => {
            if (videoPath) evictCachedMediaUrl(videoPath)
            setVideoUrl('')
            setPlaying(false)
            setVideoError(true)
          }}
        />
      ) : (
        <div className="relative flex min-h-36 min-w-44 items-center justify-center overflow-hidden bg-muted">
          {posterUrl ? (
            <img src={posterUrl} alt={filename} decoding="async" className="block max-h-80 max-w-full object-contain" />
          ) : (
            <div className="aspect-video w-60 max-w-full bg-muted" />
          )}
          {videoPath && (
            <button
              type="button"
              disabled={loadingVideo}
              onClick={() => void handlePlay()}
              aria-label={t('播放朋友圈视频', 'Play Moments video')}
              className="absolute inset-0 flex items-center justify-center bg-black/15 transition-colors hover:bg-black/25 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
            >
              <span className="flex size-11 items-center justify-center rounded-full border border-white/25 bg-black/65 text-white shadow-sm transition-transform duration-150 hover:scale-105">
                {loadingVideo ? <Spinner className="size-5 text-white" /> : <Play className="ml-0.5 size-5 fill-current" />}
              </span>
            </button>
          )}
          {durationLabel && (
            <span className="pointer-events-none absolute bottom-2 left-2 rounded-full bg-black/70 px-2 py-0.5 font-mono text-[11px] tabular-nums text-white">
              {durationLabel}
            </span>
          )}
          {videoPath && (
            <button
              type="button"
              disabled={loadingVideo}
              aria-label={t('下载视频', 'Download video')}
              title={t('下载视频', 'Download video')}
              onClick={e => {e.stopPropagation(); void handleDownload()}}
              className="absolute bottom-2 right-2 z-10 flex size-8 items-center justify-center rounded-full border border-white/25 bg-black/60 text-white opacity-0 transition-opacity hover:bg-black/80 group-hover/mvideo:opacity-100 focus-visible:opacity-100"
            >
              <Download className="size-4" />
            </button>
          )}
        </div>
      )}
      {videoError && (
        <p className="bg-background px-3 py-1.5 text-xs text-destructive">
          {t('视频播放失败或链接已过期。', 'Failed to play video or link expired.')}
        </p>
      )}
    </div>
  )
})

type MomentsScope = 'saved' | 'contact' | 'all'

function MomentsWorkspace({
  open,
  variant,
  token,
  contact,
  initialScope = 'all',
  onAuthError,
}: {
  open: boolean
  variant: 'dialog' | 'page'
  token: string
  contact?: Contact | null
  initialScope?: MomentsScope
  onAuthError: (error: unknown) => void
}) {
  const {t} = useI18n()
  const canViewContact = Boolean(contact && contact.kind === 'contact' && contact.category !== 'official' && contact.category !== 'service')
  const resolveScope = useCallback((wanted: MomentsScope): MomentsScope => {
    if (wanted === 'contact' && !canViewContact) return 'all'
    return wanted
  }, [canViewContact])

  const [scope, setScope] = useState<MomentsScope>(() => resolveScope(initialScope))
  const [savedFilterWxId, setSavedFilterWxId] = useState('')
  const [savedQuery, setSavedQuery] = useState('')
  const [savedContacts, setSavedContacts] = useState<SavedMomentContact[]>([])
  const [savedTotal, setSavedTotal] = useState(0)
  const [savedHasMore, setSavedHasMore] = useState(false)
  const [items, setItems] = useState<MomentItem[]>([])
  const [nextMaxId, setNextMaxId] = useState('')
  const [md5, setMd5] = useState('')
  const [tip, setTip] = useState('')
  const [loading, setLoading] = useState(false)
  const [loadingMore, setLoadingMore] = useState(false)
  const [error, setError] = useState('')
  const [likedIds, setLikedIds] = useState<Set<string>>(new Set())
  const [commentTarget, setCommentTarget] = useState<string | null>(null)
  const [commentDraft, setCommentDraft] = useState('')
  const [actionBusy, setActionBusy] = useState<string | null>(null)
  const [feedback, setFeedback] = useState('')
  const reqSeq = useRef(0)

  useEffect(() => {
    if (open) {
      setScope(resolveScope(initialScope))
      setSavedFilterWxId(initialScope === 'saved' && canViewContact && contact ? '' : '')
      setSavedQuery('')
      setCommentTarget(null)
      setCommentDraft('')
      setFeedback('')
    }
  }, [open, initialScope, resolveScope, canViewContact, contact])

  const fetchSaved = useCallback(async (append: boolean, nextOffset = 0, filterWx = savedFilterWxId, q = savedQuery) => {
    const seq = ++reqSeq.current
    if (append) setLoadingMore(true)
    else {
      setLoading(true)
      setItems([])
      setSavedHasMore(false)
    }
    setError('')
    try {
      const page = await messagesApi.savedMoments(token, {
        wxId: filterWx || undefined,
        q: q || undefined,
        offset: append ? nextOffset : 0,
        limit: 30,
      })
      if (seq !== reqSeq.current) return
      setSavedContacts(page.contacts || [])
      setSavedTotal(page.total || 0)
      setSavedHasMore(Boolean(page.hasMore))
      setItems(prev => {
        if (!append) return page.items || []
        const seen = new Set(prev.map(i => `${i.username}:${i.id}`))
        const extra = (page.items || []).filter(i => !seen.has(`${i.username}:${i.id}`))
        return [...prev, ...extra]
      })
    } catch (e) {
      if (seq !== reqSeq.current) return
      setError(messageError(e))
      onAuthError(e)
    } finally {
      if (seq === reqSeq.current) {
        setLoading(false)
        setLoadingMore(false)
      }
    }
  }, [token, savedFilterWxId, savedQuery, onAuthError])

  const fetchLive = useCallback(async (append: boolean, cursorId = '', cursorMd5 = '') => {
    const seq = ++reqSeq.current
    if (append) setLoadingMore(true)
    else {
      setLoading(true)
      setItems([])
      setNextMaxId('')
      setMd5('')
      setTip('')
    }
    setError('')
    try {
      const targetWxId = scope === 'contact' && canViewContact && contact ? contact.wxId : undefined
      const page = await messagesApi.moments(token, {
        wxId: targetWxId,
        maxId: append ? cursorId : undefined,
        md5: append ? cursorMd5 : undefined,
      })
      if (seq !== reqSeq.current) return
      setItems(prev => {
        if (!append) return page.items || []
        const seen = new Set(prev.map(i => i.id))
        const extra = (page.items || []).filter(i => !seen.has(i.id))
        return [...prev, ...extra]
      })
      setNextMaxId(page.nextMaxId && page.nextMaxId !== '0' ? page.nextMaxId : '')
      setMd5(page.md5 || '')
      setTip(page.tip || '')
    } catch (e) {
      if (seq !== reqSeq.current) return
      setError(messageError(e))
      onAuthError(e)
    } finally {
      if (seq === reqSeq.current) {
        setLoading(false)
        setLoadingMore(false)
      }
    }
  }, [scope, canViewContact, contact, token, onAuthError])

  useEffect(() => {
    if (!open) return
    if (scope === 'saved') {
      const timer = window.setTimeout(() => void fetchSaved(false, 0, savedFilterWxId, savedQuery), savedQuery ? 220 : 0)
      return () => window.clearTimeout(timer)
    }
    void fetchLive(false)
  }, [open, scope, savedFilterWxId, savedQuery, fetchSaved, fetchLive])

  const refresh = () => {
    if (scope === 'saved') void fetchSaved(false, 0, savedFilterWxId, savedQuery)
    else void fetchLive(false)
  }

  const handleArchiveContact = async () => {
    if (!canViewContact || !contact || actionBusy) return
    setActionBusy('archive')
    setFeedback('')
    setError('')
    try {
      const res = await messagesApi.archiveMoments(token, contact.wxId)
      const videoNote = res.savedVideos ? t('、{videos} 个本地视频', ', {videos} local videos', {videos: res.savedVideos}) : ''
      setFeedback(
        t('已归档 {name} 的朋友圈：新增 {added} 条（共 {total} 条），保存 {photos} 张本地照片{videoNote}。',
          'Archived {name}’s Moments: {added} new ({total} total), {photos} local photos{videoNote} saved.',
          {name: contact.name || contact.wxId, added: res.added, total: res.total, photos: res.savedPhotos, videoNote}),
      )
    } catch (e) {
      setError(messageError(e))
      onAuthError(e)
    } finally {
      setActionBusy(null)
    }
  }

  const handleSyncSaved = async () => {
    if (actionBusy) return
    const targets = savedFilterWxId
      ? [savedFilterWxId]
      : savedContacts.map(c => c.wxId)
    if (!targets.length) return
    setActionBusy('sync-saved')
    setFeedback('')
    setError('')
    try {
      let totalAdded = 0
      let totalPhotos = 0
      let totalVideos = 0
      for (const wxId of targets) {
        const res = await messagesApi.archiveMoments(token, wxId)
        totalAdded += res.added || 0
        totalPhotos += res.savedPhotos || 0
        totalVideos += res.savedVideos || 0
      }
      await fetchSaved(false, 0, savedFilterWxId, savedQuery)
      setFeedback(
        t('已同步 {count} 位好友的归档：新增 {added} 条动态，下载 {photos} 张照片、{videos} 个视频。',
          'Synced {count} archived contacts: {added} new posts, {photos} photos, {videos} videos saved.',
          {count: targets.length, added: totalAdded, photos: totalPhotos, videos: totalVideos}),
      )
    } catch (e) {
      setError(messageError(e))
      onAuthError(e)
    } finally {
      setActionBusy(null)
    }
  }

  const handleLike = async (item: MomentItem) => {
    if (actionBusy) return
    setActionBusy(`like:${item.id}`)
    setFeedback('')
    try {
      await messagesApi.commentMoment(token, item.id, '', 1)
      setLikedIds(prev => new Set(prev).add(item.id))
      setItems(prev => prev.map(row => row.id === item.id ? {
        ...row,
        likes: row.likes + 1,
        likeList: [...(row.likeList || []), {name: t('我', 'Me')}],
      } : row))
      setFeedback(t('已为 {name} 的动态点赞', 'Liked {name}’s moment', {name: item.name}))
    } catch (e) {
      setError(messageError(e))
      onAuthError(e)
    } finally {
      setActionBusy(null)
    }
  }

  const handleComment = async (item: MomentItem) => {
    const content = commentDraft.trim()
    if (!content || actionBusy) return
    setActionBusy(`comment:${item.id}`)
    setFeedback('')
    try {
      await messagesApi.commentMoment(token, item.id, content, 2)
      setItems(prev => prev.map(row => row.id === item.id ? {
        ...row,
        comments: row.comments + 1,
        commentList: [...(row.commentList || []), {name: t('我', 'Me'), content, time: Math.floor(Date.now() / 1000)}],
      } : row))
      setCommentDraft('')
      setCommentTarget(null)
      setFeedback(t('已评论 {name} 的动态', 'Commented on {name}’s moment', {name: item.name}))
    } catch (e) {
      setError(messageError(e))
      onAuthError(e)
    } finally {
      setActionBusy(null)
    }
  }

  const contactOnly = initialScope === 'contact' && canViewContact && Boolean(contact)
  const titleText = contactOnly && contact ? (contact.name || contact.wxId) : t('微信朋友圈', 'WeChat Moments')
  const isPage = variant === 'page'

  const headerActions = (
    <div className="flex shrink-0 items-center gap-1.5">
      {scope === 'saved' && savedContacts.length > 0 && (
        <Button
          variant="ghost"
          size="icon"
          className="size-8 rounded-full border border-border"
          aria-label={t('同步最新归档', 'Sync latest archive')}
          title={t('同步最新归档到本地', 'Sync latest posts locally')}
          disabled={Boolean(actionBusy) || loading}
          onClick={() => void handleSyncSaved()}
        >
          {actionBusy === 'sync-saved' ? <Spinner className="size-3.5" /> : <Archive className="size-3.5" />}
        </Button>
      )}
      {scope === 'contact' && canViewContact && contact && (
        <Button
          variant="ghost"
          size="icon"
          className="size-8 rounded-full border border-border"
          aria-label={t('立即备份到本地', 'Back up locally')}
          title={t('立即备份该好友朋友圈到本地（离线可看）', 'Back up this contact’s Moments locally')}
          disabled={Boolean(actionBusy) || loading}
          onClick={() => void handleArchiveContact()}
        >
          {actionBusy === 'archive' ? <Spinner className="size-3.5" /> : <Archive className="size-3.5" />}
        </Button>
      )}
      <Button variant="ghost" size="icon" className="size-8 rounded-full border border-border" aria-label={t('刷新朋友圈', 'Refresh Moments')} title={t('刷新', 'Refresh')} disabled={loading} onClick={refresh}>
        {loading ? <Spinner className="size-3.5" /> : <RefreshCw className="size-3.5" />}
      </Button>
    </div>
  )

  return (
    <>
      {isPage ? (
        <header className="flex shrink-0 items-center justify-between gap-3 border-b border-border px-5 py-3.5 md:px-7">
          <div className="mx-auto flex w-full max-w-2xl items-center justify-between gap-2">
            <div className="flex min-w-0 items-center gap-2.5">
              <span className="flex size-8 shrink-0 items-center justify-center rounded-full bg-[var(--cf-ink)] text-[var(--cf-ink-foreground)]">
                <Compass className="size-4" />
              </span>
              <h1 className="truncate text-base font-semibold text-foreground">{titleText}</h1>
            </div>
            {headerActions}
          </div>
        </header>
      ) : (
        <DialogHeader className="flex flex-row items-center justify-between gap-2 border-b border-border px-5 py-3 pr-12">
          <div className="flex min-w-0 items-center gap-2.5">
            <span className="flex size-8 shrink-0 items-center justify-center rounded-full bg-[var(--cf-ink)] text-[var(--cf-ink-foreground)]">
              <Compass className="size-4" />
            </span>
            <DialogTitle className="truncate text-base">{titleText}</DialogTitle>
            <DialogDescription className="sr-only">{titleText}</DialogDescription>
          </div>
          {headerActions}
        </DialogHeader>
      )}

      {!contactOnly && (
        <div className={cn('flex flex-col gap-2.5', isPage ? 'mx-auto w-full max-w-2xl px-5 pt-4 md:px-0' : 'px-5')}>
          <Tabs value={scope} onValueChange={v => {if (v === 'saved' || v === 'contact' || v === 'all') setScope(v)}} className="w-full">
            <TabsList className="h-8 w-full gap-1.5 bg-transparent p-0">
              <TabsTrigger value="all" className="h-8 flex-1 gap-1.5 rounded-full border border-border bg-background text-xs text-muted-foreground data-[state=active]:border-[var(--cf-ink)] data-[state=active]:bg-[var(--cf-ink)] data-[state=active]:text-[var(--cf-ink-foreground)] data-[state=active]:shadow-none">
                <Compass className="size-3.5 shrink-0" />
                {t('实时朋友圈', 'Live Feed')}
              </TabsTrigger>
              {canViewContact && contact && (
                <TabsTrigger value="contact" className="h-8 flex-1 gap-1.5 truncate rounded-full border border-border bg-background text-xs text-muted-foreground data-[state=active]:border-[var(--cf-ink)] data-[state=active]:bg-[var(--cf-ink)] data-[state=active]:text-[var(--cf-ink-foreground)] data-[state=active]:shadow-none">
                  <CfPerson className="size-3.5 shrink-0" />
                  <span className="truncate">{t('{name}', '{name}', {name: contact.name || contact.wxId})}</span>
                </TabsTrigger>
              )}
              <TabsTrigger value="saved" className="h-8 flex-1 gap-1.5 rounded-full border border-border bg-background text-xs text-muted-foreground data-[state=active]:border-[var(--cf-ink)] data-[state=active]:bg-[var(--cf-ink)] data-[state=active]:text-[var(--cf-ink-foreground)] data-[state=active]:shadow-none">
                <Archive className="size-3.5 shrink-0" />
                {t('本地已保存', 'Saved Locally')}
                {savedTotal > 0 && scope === 'saved' && <span className="tabular-nums opacity-80">({savedTotal})</span>}
              </TabsTrigger>
            </TabsList>
          </Tabs>

          {scope === 'saved' && (
            <div className="flex flex-col gap-2">
              <div className="relative flex items-center">
                <Search className="pointer-events-none absolute left-3 size-3.5 text-muted-foreground" />
                <Input
                  value={savedQuery}
                  onChange={e => setSavedQuery(e.target.value)}
                  placeholder={t('搜索已保存的朋友圈内容或好友…', 'Search saved Moments posts or contacts…')}
                  className="h-8 rounded-full border-border bg-background pl-8 text-xs"
                />
              </div>
              {savedContacts.length > 0 && (
                <div className="flex flex-wrap items-center gap-1.5">
                  <button
                    type="button"
                    onClick={() => setSavedFilterWxId('')}
                    className={cn(
                      'rounded-full border px-2.5 py-1 text-[11px] font-medium transition-colors',
                      !savedFilterWxId
                        ? 'border-[var(--cf-ink)] bg-[var(--cf-ink)] text-[var(--cf-ink-foreground)]'
                        : 'border-border bg-background text-muted-foreground hover:bg-muted hover:text-foreground',
                    )}
                  >
                    {t('全部归档', 'All Archived')}
                  </button>
                  {savedContacts.map(c => (
                    <button
                      key={c.wxId}
                      type="button"
                      onClick={() => setSavedFilterWxId(prev => prev === c.wxId ? '' : c.wxId)}
                      className={cn(
                        'inline-flex items-center gap-1 rounded-full border px-2.5 py-1 text-[11px] font-medium transition-colors',
                        savedFilterWxId === c.wxId
                          ? 'border-[var(--cf-ink)] bg-[var(--cf-ink)] text-[var(--cf-ink-foreground)]'
                          : 'border-border bg-background text-muted-foreground hover:bg-muted hover:text-foreground',
                      )}
                    >
                      <span className="max-w-28 truncate">{c.name}</span>
                      <span className="tabular-nums opacity-75">{c.count}</span>
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}
        </div>
        )}

        {feedback && (
          <div className={cn(isPage ? 'mx-auto w-full max-w-2xl px-5 pt-3 md:px-0' : 'px-5')}>
            <p className="rounded-[10px] border border-border bg-[var(--cf-message-bg)] px-3 py-1.5 text-xs text-foreground">{feedback}</p>
          </div>
        )}
        {error && (
          <div className={cn(isPage ? 'mx-auto w-full max-w-2xl px-5 pt-3 md:px-0' : 'px-5')}>
            <Alert variant="destructive"><AlertDescription className="text-xs">{error}</AlertDescription></Alert>
          </div>
        )}

        <div className="wx-scroll min-h-0 flex-1 overflow-y-auto">
          <div className={cn('flex flex-col gap-3', isPage ? 'mx-auto w-full max-w-2xl px-5 py-4 md:px-0' : 'px-5 pb-5')}>
          {loading ? (
            <div className="flex items-center justify-center gap-2 py-12 text-sm text-muted-foreground">
              <Spinner /> {t('正在加载朋友圈…', 'Loading Moments…')}
            </div>
          ) : !items.length ? (
            <div className="flex flex-col items-center justify-center gap-1.5 py-12 text-center text-sm text-muted-foreground">
              <p>{scope === 'saved' ? t('暂无本地已保存的朋友圈', 'No locally archived moments yet') : t('暂无可见动态', 'No moments available')}</p>
              {scope === 'saved' ? (
                <p className="text-xs text-muted-foreground/80">
                  {t('在 Telegram 对应好友窗口发送 /savemoments 归档后，这里即可随时离线浏览文字与照片。', 'Archive a friend’s feed via /savemoments in Telegram to browse posts and photos here anytime.')}
                </p>
              ) : (
                tip && <p className="text-xs text-muted-foreground/80">{tip}</p>
              )}
            </div>
          ) : (
            <>
              {items.map(item => {
                const savedIndices = item.savedPhotos || []
                const livePhotos = item.photos || []
                const photoTiles: {key: string; path: string; filename: string}[] =
                  savedIndices.length > 0
                    ? savedIndices.map(idx => ({
                        key: `saved-${idx}`,
                        path: messagesApi.momentPhotoPath(item.username, item.id, idx),
                        filename: `${item.username}-${item.id}-${idx + 1}.jpg`,
                      }))
                    : livePhotos
                        .map((p, idx) => {
                          const rawUrl = p.url || p.thumb || ''
                          return rawUrl
                            ? {
                                key: `live-${idx}`,
                                path: messagesApi.momentMediaProxyPath(rawUrl),
                                filename: `${item.username}-${item.id}-${idx + 1}.jpg`,
                              }
                            : null
                        })
                        .filter((v): v is {key: string; path: string; filename: string} => v !== null)
                const liveVideos = item.videos || []
                const savedVideos = item.savedVideos || []
                const savedVideoMap = new Map(savedVideos.map(v => [v.index, v]))
                const videoCount = Math.max(liveVideos.length, savedVideos.length)
                const videoTiles: {key: string; videoPath: string; thumbPath: string; duration?: number; filename: string}[] = []
                for (let idx = 0; idx < videoCount; idx += 1) {
                  const live = liveVideos[idx]
                  const saved = savedVideoMap.get(idx)
                  const videoPath = saved
                    ? messagesApi.momentVideoPath(item.username, item.id, idx)
                    : live?.url
                      ? messagesApi.momentMediaProxyPath(live.url)
                      : ''
                  const thumbPath = saved?.hasThumb
                    ? messagesApi.momentVideoThumbPath(item.username, item.id, idx)
                    : live?.thumb
                      ? messagesApi.momentMediaProxyPath(live.thumb)
                      : ''
                  if (videoPath || thumbPath) {
                    videoTiles.push({
                      key: `video-${idx}`,
                      videoPath,
                      thumbPath,
                      duration: live?.duration,
                      filename: `${item.username}-${item.id}-${idx + 1}.mp4`,
                    })
                  }
                }
                const totalRenderedMedia = photoTiles.length + videoTiles.length
                return (
                  <article key={`${item.username}:${item.id}`} className="flex flex-col gap-2.5 rounded-[12px] bg-[var(--cf-message-bg)] p-3.5">
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-2">
                        <span className="truncate text-[13px] font-semibold text-foreground">{item.name || item.username}</span>
                        {item.source === 'saved' && (
                          <span className="shrink-0 rounded-full border border-border bg-background px-1.5 py-0.5 text-[10px] text-muted-foreground">
                            {t('本地', 'Saved')}
                          </span>
                        )}
                      </div>
                      {item.time > 0 && (
                        <span className="shrink-0 text-[11px] tabular-nums text-muted-foreground">
                          {formatConversationTime(item.time)}
                        </span>
                      )}
                    </div>
                    {item.text && (
                      <p className="whitespace-pre-wrap break-words text-[14px] leading-[1.5] text-foreground">
                        {item.text}
                      </p>
                    )}
                    {photoTiles.length > 0 && (
                      <div
                        className={cn(
                          'grid gap-1.5',
                          photoTiles.length === 1
                            ? 'w-fit max-w-full grid-cols-1'
                            : photoTiles.length === 2 || photoTiles.length === 4
                              ? 'max-w-72 grid-cols-2'
                              : 'max-w-96 grid-cols-3',
                        )}
                      >
                        {photoTiles.map(tile => (
                          <MomentPhotoTile
                            key={tile.key}
                            token={token}
                            path={tile.path}
                            filename={tile.filename}
                            single={photoTiles.length === 1}
                          />
                        ))}
                      </div>
                    )}
                    {videoTiles.length > 0 && (
                      <div className="flex flex-col gap-2">
                        {videoTiles.map(v => (
                          <MomentVideoPlayer
                            key={v.key}
                            token={token}
                            videoPath={v.videoPath}
                            thumbPath={v.thumbPath}
                            duration={v.duration}
                            filename={v.filename}
                          />
                        ))}
                      </div>
                    )}
                    <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
                      <div className="flex items-center gap-2 text-xs text-muted-foreground">
                        {item.photoCount > 0 && totalRenderedMedia === 0 && (
                          <span className="inline-flex items-center gap-1 rounded-full border border-border bg-background px-2 py-0.5 text-[11px]">
                            <ImageIcon className="size-3" /> {t('{n} 个媒体', '{n} media', {n: item.photoCount})}
                          </span>
                        )}
                        <span className="tabular-nums">{t('赞 {likes} · 评 {comments}', '{likes} likes · {comments} comments', {likes: item.likes, comments: item.comments})}</span>
                      </div>
                      <div className="flex items-center gap-1">
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          className="h-7 gap-1 rounded-full px-2.5 text-xs hover:bg-background"
                          disabled={Boolean(actionBusy)}
                          onClick={() => void handleLike(item)}
                        >
                          <Heart className={`size-3.5 ${likedIds.has(item.id) ? 'fill-rose-500 text-rose-500' : ''}`} />
                          {likedIds.has(item.id) ? t('已赞', 'Liked') : t('点赞', 'Like')}
                        </Button>
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          className="h-7 gap-1 rounded-full px-2.5 text-xs hover:bg-background"
                          disabled={Boolean(actionBusy)}
                          onClick={() => {
                            setCommentTarget(prev => prev === item.id ? null : item.id)
                            setCommentDraft('')
                          }}
                        >
                          <MessageCircle className="size-3.5" /> {t('评论', 'Comment')}
                        </Button>
                      </div>
                    </div>
                    {((item.likeList && item.likeList.length > 0) || (item.commentList && item.commentList.length > 0)) && (
                      <div className="flex flex-col gap-1.5 rounded-[10px] border border-border/70 bg-background/75 px-3 py-2 text-xs">
                        {item.likeList && item.likeList.length > 0 && (
                          <div className="flex items-start gap-1.5 text-muted-foreground">
                            <Heart className="mt-0.5 size-3 shrink-0 text-rose-500/80" />
                            <span className="leading-relaxed text-foreground/85">
                              {item.likeList.map(l => l.name).join('、')}
                            </span>
                          </div>
                        )}
                        {item.likeList && item.likeList.length > 0 && item.commentList && item.commentList.length > 0 && (
                          <span className="h-px bg-border/60" />
                        )}
                        {item.commentList && item.commentList.length > 0 && (
                          <div className="flex flex-col gap-1">
                            {item.commentList.map((c, idx) => (
                              <p key={c.id || idx} className="whitespace-pre-wrap break-words leading-relaxed text-foreground/90">
                                <span className="font-semibold text-foreground">{c.name}</span>
                                {c.replyToName && (
                                  <>
                                    <span className="mx-1 text-muted-foreground">{t('回复', 'replied to')}</span>
                                    <span className="font-semibold text-foreground">{c.replyToName}</span>
                                  </>
                                )}
                                <span className="text-muted-foreground">{t('：', ': ')}</span>
                                <span>{c.content}</span>
                              </p>
                            ))}
                          </div>
                        )}
                      </div>
                    )}
                    {commentTarget === item.id && (
                      <form
                        className="flex items-center gap-2 pt-1"
                        onSubmit={e => {
                          e.preventDefault()
                          void handleComment(item)
                        }}
                      >
                        <Input
                          value={commentDraft}
                          onChange={e => setCommentDraft(e.target.value)}
                          placeholder={t('评论 {name}…', 'Comment on {name}…', {name: item.name})}
                          className="h-8 flex-1 rounded-full border-border bg-background text-xs"
                          autoFocus
                        />
                        <Button type="submit" size="sm" className="h-8 rounded-full px-3 text-xs" disabled={!commentDraft.trim() || Boolean(actionBusy)}>
                          {actionBusy === `comment:${item.id}` ? <Spinner className="size-3" /> : <Send className="size-3" />}
                          {t('发送', 'Send')}
                        </Button>
                      </form>
                    )}
                  </article>
                )
              })}
              {scope === 'saved' && savedHasMore && (
                <Button variant="outline" size="sm" className="self-center rounded-full text-xs" disabled={loadingMore} onClick={() => void fetchSaved(true, items.length, savedFilterWxId, savedQuery)}>
                  {loadingMore && <Spinner className="size-3" />} {t('加载更多已保存动态', 'Load more saved moments')}
                </Button>
              )}
              {scope !== 'saved' && nextMaxId && (
                <Button variant="outline" size="sm" className="self-center rounded-full text-xs" disabled={loadingMore} onClick={() => void fetchLive(true, nextMaxId, md5)}>
                  {loadingMore && <Spinner className="size-3" />} {t('加载更多动态', 'Load more moments')}
                </Button>
              )}
            </>
          )}
          </div>
        </div>
    </>
  )
}

export function MomentsPanel({
  token,
  contact,
  initialScope = 'all',
  onAuthError,
}: {
  token: string
  contact?: Contact | null
  initialScope?: MomentsScope
  onAuthError: (error: unknown) => void
}) {
  return (
    <section
      aria-label="Moments"
      className="flex h-full min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-background"
    >
      <MomentsWorkspace open variant="page" token={token} contact={contact} initialScope={initialScope} onAuthError={onAuthError} />
    </section>
  )
}

export function MomentsDialog({
  open,
  onOpenChange,
  token,
  contact,
  initialScope = 'all',
  onAuthError,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  token: string
  contact?: Contact | null
  initialScope?: MomentsScope
  onAuthError: (error: unknown) => void
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex max-h-[86dvh] max-w-2xl flex-col gap-3 overflow-hidden rounded-[12px] border-border bg-background p-0 shadow-sm">
        <MomentsWorkspace open={open} variant="dialog" token={token} contact={contact} initialScope={initialScope} onAuthError={onAuthError} />
      </DialogContent>
    </Dialog>
  )
}
