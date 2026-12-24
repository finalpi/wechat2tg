import {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react'
import {Plus, RefreshCw, Search, Star, X} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Input} from '@/components/ui/input'
import {Spinner} from '@/components/ui/spinner'
import {wechatEmoji} from '@/lib/wechat-emoji'
import {messagesApi, messageError, type CachedSticker} from '@/lib/messages-api'
import {getCachedMediaUrl, putCachedMediaBlob, readPersistentMediaUrl} from '@/lib/media-cache'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

const TAB_STORAGE_KEY = 'wx2tg-emoji-picker-tab'
type PickerTab = 'emoji' | 'stickers'
type StickerFilter = 'all' | 'favorites'

function readInitialTab(): PickerTab {
  try {
    return sessionStorage.getItem(TAB_STORAGE_KEY) === 'stickers' ? 'stickers' : 'emoji'
  } catch {
    return 'emoji'
  }
}

const StickerTile = memo(function StickerTile({
  token,
  sticker,
  sending,
  disabled,
  onSend,
  onToggleFavorite,
  onDelete,
}: {
  token: string
  sticker: CachedSticker
  sending: boolean
  disabled: boolean
  onSend: (sticker: CachedSticker) => void
  onToggleFavorite: (sticker: CachedSticker) => void
  onDelete: (sticker: CachedSticker) => void
}) {
  const {t} = useI18n()
  const path = `/api/media/${encodeURIComponent(sticker.attachmentId)}`
  const [url, setUrl] = useState<string>(() => getCachedMediaUrl(path) || '')
  const [failed, setFailed] = useState(false)

  useEffect(() => {
    let alive = true
    const cached = getCachedMediaUrl(path)
    if (cached) {
      setUrl(cached)
      setFailed(false)
      return
    }
    const controller = new AbortController()
    void (async () => {
      const persisted = await readPersistentMediaUrl(path)
      if (!alive) return
      if (persisted) {
        setUrl(persisted)
        setFailed(false)
        return
      }
      try {
        const blob = await messagesApi.blob(token, path, controller.signal)
        if (!alive) return
        const nextUrl = putCachedMediaBlob(path, blob)
        setUrl(nextUrl)
        setFailed(false)
      } catch {
        if (alive && !controller.signal.aborted) setFailed(true)
      }
    })()
    return () => {
      alive = false
      controller.abort()
    }
  }, [token, path])

  const tooltip = [
    sticker.label || t('点击发送表情', 'Click to send sticker'),
    sticker.wechatMd5Verified ? t('MD5 极速发送', 'Fast MD5 send') : '',
  ]
    .filter(Boolean)
    .join(' · ')

  return (
    <div className="group/stk relative aspect-square rounded-[8px] border border-transparent bg-muted/35 transition-colors hover:border-border hover:bg-accent/55">
      <button
        type="button"
        disabled={disabled || sending}
        title={tooltip}
        aria-label={tooltip}
        onClick={() => onSend(sticker)}
        className="flex size-full items-center justify-center overflow-hidden rounded-[8px] p-1.5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50"
      >
        {url && !failed ? (
          <img
            src={url}
            alt={sticker.label || 'sticker'}
            loading="lazy"
            onError={() => setFailed(true)}
            className="max-h-full max-w-full object-contain transition-transform duration-150 group-hover/stk:scale-[1.06]"
          />
        ) : failed ? (
          <span className="text-[10px] text-muted-foreground">{t('加载失败', 'Failed')}</span>
        ) : (
          <Spinner className="size-4 text-muted-foreground/60" />
        )}
        {sending && (
          <span className="absolute inset-0 flex items-center justify-center rounded-[8px] bg-background/65">
            <Spinner className="size-4 text-primary" />
          </span>
        )}
      </button>

      <button
        type="button"
        title={sticker.favorite ? t('取消收藏', 'Unstar') : t('收藏表情', 'Star sticker')}
        aria-label={sticker.favorite ? t('取消收藏', 'Unstar') : t('收藏表情', 'Star sticker')}
        onClick={event => {
          event.stopPropagation()
          onToggleFavorite(sticker)
        }}
        className={cn(
          'absolute top-0.5 left-0.5 flex size-5 items-center justify-center rounded-full bg-background/85 text-muted-foreground shadow-xs transition-opacity hover:text-amber-500 focus-visible:opacity-100',
          sticker.favorite
            ? 'text-amber-500 opacity-90'
            : 'opacity-0 group-hover/stk:opacity-100 focus-within:opacity-100',
        )}
      >
        <Star className={cn('size-3', sticker.favorite && 'fill-current')} />
      </button>

      <button
        type="button"
        title={t('移除此表情', 'Remove sticker')}
        aria-label={t('移除此表情', 'Remove sticker')}
        onClick={event => {
          event.stopPropagation()
          onDelete(sticker)
        }}
        className="absolute top-0.5 right-0.5 flex size-5 items-center justify-center rounded-full bg-background/85 text-muted-foreground opacity-0 shadow-xs transition-opacity hover:text-destructive group-hover/stk:opacity-100 focus-visible:opacity-100"
      >
        <X className="size-3" />
      </button>
    </div>
  )
})

export function EmojiPicker({
  token,
  online = true,
  align = 'left',
  phase = 'enter',
  onPick,
  onSendSticker,
  onClose,
}: {
  token: string
  online?: boolean
  align?: 'left' | 'right'
  phase?: 'enter' | 'exit'
  onPick: (text: string) => void
  onSendSticker?: (sticker: CachedSticker) => Promise<void> | void
  onClose: () => void
}) {
  const {t} = useI18n()
  const [tab, setTab] = useState<PickerTab>(readInitialTab)
  const [query, setQuery] = useState('')
  const [stickerFilter, setStickerFilter] = useState<StickerFilter>('all')
  const [stickerQuery, setStickerQuery] = useState('')
  const [stickers, setStickers] = useState<CachedSticker[]>([])
  const [loadingStickers, setLoadingStickers] = useState(false)
  const [syncingHistory, setSyncingHistory] = useState(false)
  const [uploading, setUploading] = useState(false)
  const [sendingMd5, setSendingMd5] = useState('')
  const [stickerError, setStickerError] = useState('')
  const [stickerHint, setStickerHint] = useState('')
  const fileInputRef = useRef<HTMLInputElement>(null)
  const loadedOnceRef = useRef(false)

  const switchTab = (next: PickerTab) => {
    setTab(next)
    try {
      sessionStorage.setItem(TAB_STORAGE_KEY, next)
    } catch {
      // ignore storage errors
    }
  }

  const loadStickers = useCallback(async (signal?: AbortSignal) => {
    setLoadingStickers(true)
    setStickerError('')
    try {
      const res = await messagesApi.stickers(token, undefined, signal)
      if (!signal?.aborted) {
        setStickers(res.stickers || [])
        loadedOnceRef.current = true
      }
    } catch (e) {
      if (!signal?.aborted) setStickerError(messageError(e))
    } finally {
      if (!signal?.aborted) setLoadingStickers(false)
    }
  }, [token])

  useEffect(() => {
    if (tab !== 'stickers') return
    const controller = new AbortController()
    void loadStickers(controller.signal)
    return () => controller.abort()
  }, [tab, loadStickers])

  const filteredEmoji = useMemo(() => {
    const q = query.trim().toLocaleLowerCase()
    if (!q) return wechatEmoji
    return wechatEmoji.filter(emoji => emoji.name.toLocaleLowerCase().includes(q))
  }, [query])

  const filteredStickers = useMemo(() => {
    const q = stickerQuery.trim().toLocaleLowerCase()
    return stickers.filter(s => {
      if (stickerFilter === 'favorites' && !s.favorite) return false
      if (!q) return true
      return s.label.toLocaleLowerCase().includes(q) || s.md5.includes(q)
    })
  }, [stickers, stickerFilter, stickerQuery])

  const handleSyncHistory = async () => {
    if (syncingHistory) return
    setSyncingHistory(true)
    setStickerError('')
    setStickerHint('')
    try {
      const res = await messagesApi.syncStickersHistory(token)
      setStickers(res.stickers || [])
      setStickerHint(
        res.imported > 0
          ? t('已从历史消息导入 {n} 个表情', 'Imported {n} stickers from history', {n: res.imported})
          : t('历史表情已是最新（共 {n} 个）', 'History up to date ({n} total)', {n: res.total}),
      )
    } catch (e) {
      setStickerError(messageError(e))
    } finally {
      setSyncingHistory(false)
    }
  }

  const handleUploadFiles = async (fileList: FileList | null) => {
    if (!fileList?.length || uploading) return
    const items = Array.from(fileList).slice(0, 12)
    setUploading(true)
    setStickerError('')
    setStickerHint('')
    let added = 0
    try {
      for (const file of items) {
        const res = await messagesApi.uploadSticker(token, file)
        if (res.sticker) {
          added++
          setStickers(prev => {
            const rest = prev.filter(s => s.md5 !== res.sticker.md5)
            return [res.sticker, ...rest]
          })
        }
      }
      if (added > 0) {
        setStickerHint(t('已添加 {n} 个表情到表情包', 'Added {n} sticker(s)', {n: added}))
      }
    } catch (e) {
      setStickerError(messageError(e))
    } finally {
      setUploading(false)
      if (fileInputRef.current) fileInputRef.current.value = ''
    }
  }

  const handleToggleFavorite = useCallback(async (sticker: CachedSticker) => {
    const nextFav = !sticker.favorite
    setStickers(prev => prev.map(s => (s.md5 === sticker.md5 ? {...s, favorite: nextFav} : s)))
    try {
      const res = await messagesApi.updateSticker(token, sticker.md5, {favorite: nextFav})
      setStickers(prev => prev.map(s => (s.md5 === sticker.md5 ? res.sticker : s)))
    } catch (e) {
      setStickers(prev => prev.map(s => (s.md5 === sticker.md5 ? sticker : s)))
      setStickerError(messageError(e))
    }
  }, [token])

  const handleDelete = useCallback(async (sticker: CachedSticker) => {
    setStickers(prev => prev.filter(s => s.md5 !== sticker.md5))
    try {
      await messagesApi.deleteSticker(token, sticker.md5)
    } catch (e) {
      setStickers(prev => [sticker, ...prev])
      setStickerError(messageError(e))
    }
  }, [token])

  const handleSend = useCallback(async (sticker: CachedSticker) => {
    if (!onSendSticker || !online || sendingMd5) return
    setSendingMd5(sticker.md5)
    setStickerError('')
    try {
      await onSendSticker(sticker)
    } catch (e) {
      setStickerError(messageError(e))
    } finally {
      setSendingMd5('')
    }
  }, [onSendSticker, online, sendingMd5])

  return (
    <section
      data-phase={phase}
      aria-label={t('表情与表情包', 'Emoji and sticker picker')}
      style={{transformOrigin: align === 'right' ? 'right bottom' : 'left bottom'}}
      className={cn(
        'wx-sheet-up wx-popover-surface absolute bottom-full z-20 mb-2 flex w-[344px] max-w-[calc(100vw-1rem)] flex-col gap-2.5 rounded-[12px] border border-border bg-popover p-3 text-popover-foreground shadow-lg',
        align === 'right' ? 'right-2 md:right-4' : 'left-2 md:left-3',
      )}
      onKeyDown={event => {
        if (event.key === 'Escape') {
          event.preventDefault()
          onClose()
        }
      }}
    >
      <header className="flex items-center justify-between gap-2">
        <div className="inline-flex rounded-[8px] bg-muted/70 p-0.5" role="tablist">
          <button
            type="button"
            role="tab"
            aria-selected={tab === 'emoji'}
            onClick={() => switchTab('emoji')}
            className={cn(
              'rounded-[6px] px-2.5 py-1 text-xs font-medium transition-colors',
              tab === 'emoji'
                ? 'bg-background text-foreground shadow-xs'
                : 'text-muted-foreground hover:text-foreground',
            )}
          >
            {t('微信表情', 'Emoji')}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tab === 'stickers'}
            onClick={() => switchTab('stickers')}
            className={cn(
              'inline-flex items-center gap-1 rounded-[6px] px-2.5 py-1 text-xs font-medium transition-colors',
              tab === 'stickers'
                ? 'bg-background text-foreground shadow-xs'
                : 'text-muted-foreground hover:text-foreground',
            )}
          >
            {t('表情包', 'Stickers')}
            {loadedOnceRef.current && stickers.length > 0 && (
              <span className="text-[10px] tabular-nums text-muted-foreground">{stickers.length}</span>
            )}
          </button>
        </div>

        <div className="flex items-center gap-0.5">
          {tab === 'stickers' && (
            <>
              <input
                ref={fileInputRef}
                type="file"
                multiple
                accept="image/gif,image/png,image/jpeg,image/webp"
                className="hidden"
                onChange={e => void handleUploadFiles(e.target.files)}
              />
              <Button
                variant="ghost"
                size="icon"
                className="size-7 rounded-[6px]"
                disabled={uploading}
                title={t('上传 GIF / 图片到表情包', 'Upload GIF / image sticker')}
                aria-label={t('上传表情', 'Upload sticker')}
                onClick={() => fileInputRef.current?.click()}
              >
                {uploading ? <Spinner className="size-3.5" /> : <Plus className="size-4" />}
              </Button>
              <Button
                variant="ghost"
                size="icon"
                className="size-7 rounded-[6px]"
                disabled={syncingHistory}
                title={t('从历史聊天记录扫描缓存表情', 'Scan cached stickers from chat history')}
                aria-label={t('扫描历史表情', 'Scan history stickers')}
                onClick={() => void handleSyncHistory()}
              >
                <RefreshCw className={cn('size-3.5', syncingHistory && 'animate-spin')} />
              </Button>
            </>
          )}
          <Button
            variant="ghost"
            size="icon"
            className="size-7 rounded-[6px]"
            aria-label={t('关闭表情', 'Close emoji picker')}
            onClick={onClose}
          >
            <X className="size-4" />
          </Button>
        </div>
      </header>

      {tab === 'emoji' ? (
        <>
          <div className="relative">
            <Search className="pointer-events-none absolute top-2.5 left-2.5 size-3.5 text-muted-foreground" />
            <Input
              autoFocus
              aria-label={t('搜索微信表情', 'Search WeChat emoji')}
              placeholder={t('搜索表情', 'Search emoji')}
              value={query}
              maxLength={50}
              className="h-8 rounded-[6px] pl-8 text-xs"
              onChange={event => setQuery(event.target.value)}
            />
          </div>
          <div className="wx-scroll grid max-h-60 grid-cols-7 gap-1 overflow-y-auto overscroll-contain">
            {filteredEmoji.map(emoji => (
              <button
                key={emoji.text}
                type="button"
                title={emoji.name}
                aria-label={t('插入{emoji}', 'Insert {emoji}', {emoji: emoji.text})}
                className="flex aspect-square items-center justify-center rounded-[6px] hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                onClick={() => onPick(emoji.text)}
              >
                <img src={emoji.url} alt={emoji.name} loading="lazy" className="size-8 object-contain" />
              </button>
            ))}
          </div>
          {!filteredEmoji.length && (
            <p className="py-4 text-center text-xs text-muted-foreground">{t('未找到表情。', 'No matching emoji.')}</p>
          )}
        </>
      ) : (
        <>
          <div className="flex items-center gap-1.5">
            <div className="inline-flex shrink-0 items-center gap-0.5 rounded-[6px] bg-muted/50 p-0.5">
              <button
                type="button"
                onClick={() => setStickerFilter('all')}
                className={cn(
                  'rounded-[5px] px-2 py-0.5 text-[11px] font-medium transition-colors',
                  stickerFilter === 'all'
                    ? 'bg-background text-foreground shadow-2xs'
                    : 'text-muted-foreground hover:text-foreground',
                )}
              >
                {t('全部', 'All')}
              </button>
              <button
                type="button"
                onClick={() => setStickerFilter('favorites')}
                className={cn(
                  'rounded-[5px] px-2 py-0.5 text-[11px] font-medium transition-colors',
                  stickerFilter === 'favorites'
                    ? 'bg-background text-foreground shadow-2xs'
                    : 'text-muted-foreground hover:text-foreground',
                )}
              >
                {t('收藏', 'Starred')}
              </button>
            </div>
            <div className="relative min-w-0 flex-1">
              <Search className="pointer-events-none absolute top-2 left-2 size-3.5 text-muted-foreground" />
              <Input
                aria-label={t('筛选表情包', 'Filter stickers')}
                placeholder={t('筛选…', 'Filter…')}
                value={stickerQuery}
                maxLength={50}
                className="h-7 rounded-[6px] pl-7 text-xs"
                onChange={event => setStickerQuery(event.target.value)}
              />
            </div>
          </div>

          {stickerError && (
            <p className="rounded-[6px] bg-destructive/10 px-2.5 py-1.5 text-[11px] text-destructive">
              {stickerError}
            </p>
          )}
          {stickerHint && !stickerError && (
            <p className="px-0.5 text-[11px] text-muted-foreground">{stickerHint}</p>
          )}

          {loadingStickers && !stickers.length ? (
            <div className="flex h-48 items-center justify-center gap-2 text-xs text-muted-foreground">
              <Spinner className="size-4" />
              {t('加载缓存表情…', 'Loading stickers…')}
            </div>
          ) : filteredStickers.length > 0 ? (
            <div className="wx-scroll grid max-h-64 grid-cols-4 gap-1.5 overflow-y-auto overscroll-contain pr-0.5">
              {filteredStickers.map(sticker => (
                <StickerTile
                  key={sticker.md5}
                  token={token}
                  sticker={sticker}
                  sending={sendingMd5 === sticker.md5}
                  disabled={!online || !onSendSticker || Boolean(sendingMd5)}
                  onSend={s => void handleSend(s)}
                  onToggleFavorite={s => void handleToggleFavorite(s)}
                  onDelete={s => void handleDelete(s)}
                />
              ))}
            </div>
          ) : (
            <div className="flex flex-col items-center justify-center gap-2.5 py-7 text-center">
              <p className="max-w-[26ch] text-xs leading-relaxed text-muted-foreground">
                {stickerFilter === 'favorites'
                  ? t('还没有收藏的表情，悬停表情点击星标即可收藏。', 'No starred stickers yet. Click the star on any sticker to favorite it.')
                  : t('聊天中收发过的微信表情会自动缓存在这里，也支持直接上传 GIF/图片。', 'WeChat stickers you send or receive are cached here automatically. You can also upload GIFs or images.')}
              </p>
              <div className="flex items-center gap-2">
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  className="h-7 rounded-[6px] px-2.5 text-xs"
                  disabled={uploading}
                  onClick={() => fileInputRef.current?.click()}
                >
                  <Plus className="mr-1 size-3.5" />
                  {t('上传表情', 'Upload')}
                </Button>
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  className="h-7 rounded-[6px] px-2.5 text-xs"
                  disabled={syncingHistory}
                  onClick={() => void handleSyncHistory()}
                >
                  <RefreshCw className={cn('mr-1 size-3.5', syncingHistory && 'animate-spin')} />
                  {t('扫描历史', 'Scan history')}
                </Button>
              </div>
            </div>
          )}
        </>
      )}
    </section>
  )
}
