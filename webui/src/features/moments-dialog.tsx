import {useCallback, useEffect, useState} from 'react'
import {Compass, Heart, Image as ImageIcon, MessageCircle, RefreshCw, Send} from 'lucide-react'
import {Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle} from '@/components/ui/dialog'
import {Button} from '@/components/ui/button'
import {Input} from '@/components/ui/input'
import {Badge} from '@/components/ui/badge'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Spinner} from '@/components/ui/spinner'
import {Tabs, TabsList, TabsTrigger} from '@/components/ui/tabs'
import {messagesApi, messageError, type Contact, type MomentItem} from '@/lib/messages-api'
import {formatConversationTime} from '@/lib/wechat-time'
import {useI18n} from '@/lib/i18n'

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
  initialScope?: 'contact' | 'all'
  onAuthError: (error: unknown) => void
}) {
  const {t} = useI18n()
  const canViewContact = Boolean(contact && contact.kind === 'contact' && contact.category !== 'official' && contact.category !== 'service')
  const [scope, setScope] = useState<'contact' | 'all'>(initialScope === 'contact' && canViewContact ? 'contact' : 'all')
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

  useEffect(() => {
    if (open) {
      setScope(initialScope === 'contact' && canViewContact ? 'contact' : 'all')
      setCommentTarget(null)
      setCommentDraft('')
      setFeedback('')
    }
  }, [open, initialScope, canViewContact])

  const fetchPage = useCallback(async (append: boolean, cursorId = '', cursorMd5 = '') => {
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
      setError(messageError(e))
      onAuthError(e)
    } finally {
      setLoading(false)
      setLoadingMore(false)
    }
  }, [scope, canViewContact, contact, token, onAuthError])

  useEffect(() => {
    if (!open) return
    void fetchPage(false)
  }, [open, scope, fetchPage])

  const handleLike = async (item: MomentItem) => {
    if (actionBusy) return
    setActionBusy(`like:${item.id}`)
    setFeedback('')
    try {
      await messagesApi.commentMoment(token, item.id, '', 1)
      setLikedIds(prev => new Set(prev).add(item.id))
      setItems(prev => prev.map(row => row.id === item.id ? {...row, likes: row.likes + 1} : row))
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
      setItems(prev => prev.map(row => row.id === item.id ? {...row, comments: row.comments + 1} : row))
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

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex max-h-[84dvh] max-w-xl flex-col gap-3 overflow-hidden rounded-2xl border-border/80 bg-popover p-0 shadow-xl">
        <DialogHeader className="flex flex-row items-center justify-between gap-2 border-b border-border/75 px-5 py-3.5 pr-12">
          <div className="flex items-center gap-2">
            <span className="flex size-8 items-center justify-center rounded-xl bg-primary/15 text-primary">
              <Compass className="size-4" />
            </span>
            <div className="flex flex-col text-left">
              <DialogTitle className="text-base">{t('微信朋友圈', 'WeChat Moments')}</DialogTitle>
              <DialogDescription className="text-xs">{t('无需 Telegram，直接在 WebUI 浏览动态、点赞与评论', 'Browse, like, and comment on WeChat Moments right in WebUI')}</DialogDescription>
            </div>
          </div>
          <Button variant="ghost" size="icon" className="size-8 rounded-xl" aria-label={t('刷新朋友圈', 'Refresh Moments')} disabled={loading} onClick={() => void fetchPage(false)}>
            {loading ? <Spinner className="size-4" /> : <RefreshCw className="size-4" />}
          </Button>
        </DialogHeader>

        <div className="flex items-center justify-between gap-2 px-5">
          {canViewContact && contact ? (
            <Tabs value={scope} onValueChange={v => {if (v === 'contact' || v === 'all') setScope(v)}} className="w-full">
              <TabsList className="h-8 w-full">
                <TabsTrigger value="contact" className="h-7 flex-1 text-xs">{t('{name} 的朋友圈', "{name}'s Moments", {name: contact.name || contact.wxId})}</TabsTrigger>
                <TabsTrigger value="all" className="h-7 flex-1 text-xs">{t('全部朋友圈', 'All Moments')}</TabsTrigger>
              </TabsList>
            </Tabs>
          ) : (
            <Badge variant="secondary" className="text-xs">{t('全部朋友圈', 'All Moments')}</Badge>
          )}
        </div>

        {feedback && (
          <div className="px-5">
            <p className="rounded-xl border border-primary/25 bg-primary/10 px-3 py-1.5 text-xs text-foreground">{feedback}</p>
          </div>
        )}
        {error && (
          <div className="px-5">
            <Alert variant="destructive"><AlertDescription className="text-xs">{error}</AlertDescription></Alert>
          </div>
        )}

        <div className="wx-scroll flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-5 pb-5">
          {loading ? (
            <div className="flex items-center justify-center gap-2 py-12 text-sm text-muted-foreground">
              <Spinner /> {t('正在加载朋友圈…', 'Loading Moments…')}
            </div>
          ) : !items.length ? (
            <div className="flex flex-col items-center justify-center gap-1.5 py-12 text-center text-sm text-muted-foreground">
              <p>{t('暂无可见动态', 'No moments available')}</p>
              {tip && <p className="text-xs text-muted-foreground/80">{tip}</p>}
            </div>
          ) : (
            <>
              {items.map(item => (
                <article key={item.id} className="flex flex-col gap-2 rounded-xl border border-border/75 bg-card/70 p-3.5">
                  <div className="flex items-center justify-between gap-2">
                    <span className="truncate text-sm font-medium text-foreground">{item.name || item.username}</span>
                    {item.time > 0 && (
                      <span className="shrink-0 text-[11px] tabular-nums text-muted-foreground">
                        {formatConversationTime(item.time)}
                      </span>
                    )}
                  </div>
                  {item.text && (
                    <p className="whitespace-pre-wrap break-words text-[13px] leading-relaxed text-foreground/90">
                      {item.text}
                    </p>
                  )}
                  <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
                    <div className="flex items-center gap-2 text-xs text-muted-foreground">
                      {item.photoCount > 0 && (
                        <Badge variant="outline" className="gap-1 text-[11px] font-normal">
                          <ImageIcon className="size-3" /> {t('{n} 个媒体', '{n} media', {n: item.photoCount})}
                        </Badge>
                      )}
                      <span className="tabular-nums">{t('赞 {likes} · 评 {comments}', '{likes} likes · {comments} comments', {likes: item.likes, comments: item.comments})}</span>
                    </div>
                    <div className="flex items-center gap-1">
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-7 gap-1 rounded-lg px-2 text-xs"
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
                        className="h-7 gap-1 rounded-lg px-2 text-xs"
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
                        className="h-8 flex-1 rounded-lg text-xs"
                        autoFocus
                      />
                      <Button type="submit" size="sm" className="h-8 rounded-lg px-2.5 text-xs" disabled={!commentDraft.trim() || Boolean(actionBusy)}>
                        {actionBusy === `comment:${item.id}` ? <Spinner className="size-3" /> : <Send className="size-3" />}
                        {t('发送', 'Send')}
                      </Button>
                    </form>
                  )}
                </article>
              ))}
              {nextMaxId && (
                <Button variant="outline" size="sm" className="self-center rounded-xl text-xs" disabled={loadingMore} onClick={() => void fetchPage(true, nextMaxId, md5)}>
                  {loadingMore && <Spinner className="size-3" />} {t('加载更多动态', 'Load more moments')}
                </Button>
              )}
            </>
          )}
        </div>
      </DialogContent>
    </Dialog>
  )
}
