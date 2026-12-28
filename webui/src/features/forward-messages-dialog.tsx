import {useEffect, useMemo, useState} from 'react'
import {Check, Forward, Layers, Search, Send, X} from 'lucide-react'
import {Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle} from '@/components/ui/dialog'
import {Button} from '@/components/ui/button'
import {Input} from '@/components/ui/input'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Spinner} from '@/components/ui/spinner'
import {ContactAvatar} from './message-content'
import {
  messagesApi,
  messageError,
  type ChatMessage,
  type Contact,
  type ForwardResponse,
} from '@/lib/messages-api'
import {appToast} from '@/lib/app-feedback'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

const MAX_TARGETS = 10

function summarizeMessage(msg: ChatMessage, t: (zh: string, en: string) => string): string {
  const sender = msg.direction === 'outgoing'
    ? t('我', 'Me')
    : (msg.senderDisplayName || msg.senderName || msg.senderId || '')
  const body = (msg.body || '').replace(/\s+/g, ' ').trim()
  const title = (msg.details?.title || '').trim()
  let content = ''
  switch (msg.type) {
    case 'image':
      content = t('[图片]', '[Image]')
      break
    case 'video':
      content = t('[视频]', '[Video]')
      break
    case 'voice':
      content = msg.details?.transcriptText
        ? `${t('[语音]', '[Voice]')} ${msg.details.transcriptText}`
        : t('[语音]', '[Voice]')
      break
    case 'file':
    case 'audio':
      content = `${t('[文件]', '[File]')} ${title || body}`
      break
    case 'emoji':
    case 'sticker':
      content = t('[表情]', '[Sticker]')
      break
    case 'chat_histroy':
    case 'chat_history':
      content = `${t('[聊天记录]', '[Chat History]')} ${title || body}`
      break
    case 'link':
    case 'official_account':
    case 'article':
      content = `${t('[链接]', '[Link]')} ${title || body}`
      break
    case 'location':
      content = `${t('[位置]', '[Location]')} ${title || body}`
      break
    default:
      content = body && !body.startsWith('<') ? body : (title || t('[消息]', '[Message]'))
      break
  }
  return sender ? `${sender}: ${content}` : content
}

export function ForwardMessagesDialog({
  open,
  onOpenChange,
  token,
  sourceContact,
  messages,
  initialMode,
  knownContacts,
  online,
  demo,
  onForwarded,
  onAuthError,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  token: string
  sourceContact: Contact
  messages: ChatMessage[]
  initialMode: 'single' | 'merged'
  knownContacts: Contact[]
  online: boolean
  demo?: boolean
  onForwarded?: (response: ForwardResponse) => void
  onAuthError: (error: unknown) => void
}) {
  const {t} = useI18n()
  const [mode, setMode] = useState<'single' | 'merged'>(initialMode)
  const [search, setSearch] = useState('')
  const [remoteContacts, setRemoteContacts] = useState<Contact[]>([])
  const [searching, setSearching] = useState(false)
  const [selected, setSelected] = useState<Map<string, Contact>>(() => new Map())
  const [customTitle, setCustomTitle] = useState('')
  const [note, setNote] = useState('')
  const [submitting, setSubmitting] = useState(false)
  const [err, setErr] = useState('')

  const sortedMessages = useMemo(
    () => [...messages].sort((a, b) => a.timestamp - b.timestamp || a.id - b.id),
    [messages],
  )
  const isSingleChatRecord = sortedMessages.length === 1
    && (sortedMessages[0].type === 'chat_histroy' || sortedMessages[0].type === 'chat_history')
  const defaultTitle = useMemo(() => {
    if (sourceContact.kind === 'group') return t('群聊的聊天记录', 'Group Chat History')
    return t(
      '与{name}的聊天记录',
      'Chat History with {name}',
      {name: sourceContact.name || sourceContact.wxId},
    )
  }, [sourceContact.kind, sourceContact.name, sourceContact.wxId, t])

  useEffect(() => {
    if (!open) return
    setMode(initialMode)
    setSearch('')
    setSelected(new Map())
    setCustomTitle('')
    setNote('')
    setErr('')
    setSubmitting(false)
  }, [open, initialMode])

  useEffect(() => {
    if (!open) return
    const controller = new AbortController()
    const timer = window.setTimeout(() => {
      setSearching(true)
      void messagesApi.contacts(token, search.trim(), 'all', 0, controller.signal).then(page => {
        if (!controller.signal.aborted) setRemoteContacts(page.contacts || [])
      }).catch(error => {
        if (!controller.signal.aborted) onAuthError(error)
      }).finally(() => {
        if (!controller.signal.aborted) setSearching(false)
      })
    }, search.trim() ? 220 : 0)
    return () => {
      window.clearTimeout(timer)
      controller.abort()
    }
  }, [open, token, search, onAuthError])

  const candidates = useMemo(() => {
    const q = search.trim().toLowerCase()
    const merged = new Map<string, Contact>()
    for (const c of remoteContacts) merged.set(c.wxId, c)
    if (!q) {
      for (const c of knownContacts) {
        if (!merged.has(c.wxId)) merged.set(c.wxId, c)
      }
    } else {
      for (const c of knownContacts) {
        if (merged.has(c.wxId)) continue
        const hay = `${c.name} ${c.nickname} ${c.wxId}`.toLowerCase()
        if (hay.includes(q)) merged.set(c.wxId, c)
      }
    }
    return [...merged.values()].filter(c => {
      if (c.category === 'official' || c.category === 'service') return false
      if (c.wxId.startsWith('gh_')) return false
      return true
    })
  }, [remoteContacts, knownContacts, search])

  const toggleTarget = (contact: Contact) => {
    setSelected(prev => {
      const next = new Map(prev)
      if (next.has(contact.wxId)) {
        next.delete(contact.wxId)
      } else if (next.size < MAX_TARGETS) {
        next.set(contact.wxId, contact)
      }
      return next
    })
  }

  const handleSubmit = async () => {
    if (!selected.size || !sortedMessages.length || submitting) return
    if (demo) {
      setErr(t('演示模式下暂不支持转发消息。', 'Forwarding is disabled in demo mode.'))
      return
    }
    if (!online) {
      setErr(t('微信未在线，暂时无法转发。', 'WeChat is offline. Unable to forward right now.'))
      return
    }
    setSubmitting(true)
    setErr('')
    try {
      const res = await messagesApi.forward(token, {
        targetWxIds: [...selected.keys()],
        messageIds: sortedMessages.map(m => m.id),
        mode,
        ...(mode === 'merged' && customTitle.trim() ? {title: customTitle.trim()} : {}),
        ...(note.trim() ? {note: note.trim()} : {}),
      })
      const okCount = res.results.filter(r => r.ok && !r.partial).length
      const failCount = res.results.length - okCount
      if (res.ok) {
        appToast(
          failCount > 0
            ? t('已转发至 {ok} 个会话，{fail} 个失败', 'Forwarded to {ok} chat(s), {fail} failed', {ok: okCount, fail: failCount})
            : mode === 'merged'
              ? t('已合并转发至 {n} 个会话', 'Merged & forwarded to {n} chat(s)', {n: okCount})
              : t('已转发至 {n} 个会话', 'Forwarded to {n} chat(s)', {n: okCount}),
          failCount > 0 ? 'default' : 'success',
        )
        onForwarded?.(res)
        onOpenChange(false)
      } else {
        const firstErr = res.results.find(r => r.error)?.error
        setErr(firstErr || t('转发失败，请稍后重试。', 'Forward failed. Please try again.'))
      }
    } catch (error) {
      onAuthError(error)
      setErr(messageError(error))
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <Dialog open={open} onOpenChange={next => {if (!submitting) onOpenChange(next)}}>
      <DialogContent className="flex max-h-[88vh] flex-col gap-3 overflow-hidden sm:max-w-[520px]">
        <DialogHeader className="shrink-0">
          <DialogTitle className="flex items-center gap-2">
            {mode === 'merged' ? <Layers className="size-4 text-primary" /> : <Forward className="size-4 text-primary" />}
            <span>
              {mode === 'merged'
                ? t('合并转发消息', 'Forward as Chat History')
                : sortedMessages.length > 1
                  ? t('逐条转发消息', 'Forward Individually')
                  : t('转发消息', 'Forward Message')}
            </span>
          </DialogTitle>
          <DialogDescription>
            {t('选择 1–10 个目标联系人或群聊（支持图片、文件、视频与聊天记录）。', 'Select 1–10 recipients (images, files, videos, and chat histories supported).')}
          </DialogDescription>
        </DialogHeader>

        {/* Mode toggle when multiple messages selected (or non-record single message) */}
        {(sortedMessages.length > 1 || !isSingleChatRecord) && (
          <div className="grid shrink-0 grid-cols-2 gap-1.5 rounded-[10px] bg-muted/60 p-1">
            <button
              type="button"
              disabled={submitting}
              onClick={() => setMode('merged')}
              className={cn(
                'flex cursor-pointer items-center justify-center gap-1.5 rounded-[8px] px-3 py-1.5 text-xs font-medium transition-colors',
                mode === 'merged'
                  ? 'bg-background text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground',
              )}
            >
              <Layers className="size-3.5" />
              <span>{t('合并转发', 'Merged Record')}</span>
            </button>
            <button
              type="button"
              disabled={submitting}
              onClick={() => setMode('single')}
              className={cn(
                'flex cursor-pointer items-center justify-center gap-1.5 rounded-[8px] px-3 py-1.5 text-xs font-medium transition-colors',
                mode === 'single'
                  ? 'bg-background text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground',
              )}
            >
              <Send className="size-3.5" />
              <span>{sortedMessages.length > 1 ? t('逐条转发', 'One by One') : t('原样转发', 'Direct Forward')}</span>
            </button>
          </div>
        )}

        {/* Search + candidate list */}
        <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-hidden">
          <div className="relative shrink-0">
            <Search className="pointer-events-none absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-muted-foreground" />
            <Input
              value={search}
              onChange={e => setSearch(e.target.value)}
              placeholder={t('搜索联系人或群聊…', 'Search contacts or groups…')}
              className="h-9 rounded-[10px] pl-8 pr-8 text-xs"
              disabled={submitting}
            />
            {searching && (
              <Spinner className="absolute top-1/2 right-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" />
            )}
          </div>

          {selected.size > 0 && (
            <div className="flex max-h-20 shrink-0 flex-wrap gap-1.5 overflow-y-auto rounded-[10px] border border-border/70 bg-muted/30 p-2">
              {[...selected.values()].map(c => (
                <span
                  key={c.wxId}
                  className="inline-flex max-w-[180px] items-center gap-1 rounded-full bg-primary/12 py-0.5 pr-1 pl-2 text-[11.5px] font-medium text-primary"
                >
                  <span className="truncate">{c.name || c.wxId}</span>
                  <button
                    type="button"
                    aria-label={t('移除 {name}', 'Remove {name}', {name: c.name || c.wxId})}
                    onClick={() => toggleTarget(c)}
                    disabled={submitting}
                    className="flex size-4 shrink-0 cursor-pointer items-center justify-center rounded-full hover:bg-primary/20"
                  >
                    <X className="size-3" />
                  </button>
                </span>
              ))}
            </div>
          )}

          <div className="wx-scroll flex min-h-[160px] max-h-[240px] flex-1 flex-col gap-0.5 overflow-y-auto rounded-[10px] border border-border/70 p-1">
            {candidates.length === 0 ? (
              <div className="flex flex-1 items-center justify-center py-8 text-xs text-muted-foreground">
                {searching ? t('搜索中…', 'Searching…') : t('未找到匹配的联系人或群聊', 'No matching contacts or groups')}
              </div>
            ) : (
              candidates.map(c => {
                const checked = selected.has(c.wxId)
                const atLimit = !checked && selected.size >= MAX_TARGETS
                return (
                  <button
                    key={c.wxId}
                    type="button"
                    disabled={submitting || atLimit}
                    onClick={() => toggleTarget(c)}
                    className={cn(
                      'flex w-full cursor-pointer items-center gap-2.5 rounded-[8px] px-2 py-1.5 text-left transition-colors',
                      checked
                        ? 'bg-primary/10 text-foreground'
                        : 'hover:bg-foreground/[0.045]',
                      atLimit && 'cursor-not-allowed opacity-45',
                    )}
                  >
                    <span
                      className={cn(
                        'flex size-4 shrink-0 items-center justify-center rounded-full border transition-colors',
                        checked
                          ? 'border-primary bg-primary text-primary-foreground'
                          : 'border-muted-foreground/45',
                      )}
                    >
                      {checked && <Check className="size-3" />}
                    </span>
                    <ContactAvatar
                      token={token}
                      wxId={c.wxId}
                      name={c.name}
                      available={c.hasAvatar}
                      group={c.kind === 'group'}
                      className="size-7 shrink-0 rounded-full text-[11px]"
                    />
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-xs font-medium text-foreground">{c.name || c.wxId}</span>
                      {c.kind === 'group' && (
                        <span className="block text-[10.5px] text-muted-foreground">{t('群聊', 'Group')}</span>
                      )}
                    </span>
                  </button>
                )
              })
            )}
          </div>
        </div>

        {/* Summary preview & optional title / note */}
        <div className="flex shrink-0 flex-col gap-2 rounded-[10px] border border-border/70 bg-muted/30 p-2.5">
          <div className="flex items-center justify-between gap-2 text-[11.5px] font-medium text-foreground">
            <span>
              {mode === 'merged'
                ? t('合并转发预览（{n} 条消息）', 'Merged preview ({n} messages)', {n: sortedMessages.length})
                : t('转发内容（{n} 条消息）', 'Forwarding ({n} messages)', {n: sortedMessages.length})}
            </span>
          </div>
          <div className="flex flex-col gap-0.5 text-[11.5px] text-muted-foreground">
            {sortedMessages.slice(0, 3).map(m => (
              <div key={m.id} className="truncate">{summarizeMessage(m, t)}</div>
            ))}
            {sortedMessages.length > 3 && (
              <div className="text-[11px] opacity-80">
                {t('…等共 {n} 条消息', '…and {n} messages total', {n: sortedMessages.length})}
              </div>
            )}
          </div>
          {mode === 'merged' && !isSingleChatRecord && (
            <Input
              value={customTitle}
              onChange={e => setCustomTitle(e.target.value)}
              maxLength={64}
              placeholder={t('聊天记录标题（默认：{title}）', 'Record title (default: {title})', {title: defaultTitle})}
              className="h-8 rounded-[8px] bg-background text-xs"
              disabled={submitting}
            />
          )}
          <Input
            value={note}
            onChange={e => setNote(e.target.value)}
            maxLength={500}
            placeholder={t('给朋友留言（可选）', 'Add a message (optional)')}
            className="h-8 rounded-[8px] bg-background text-xs"
            disabled={submitting}
          />
        </div>

        {err && (
          <Alert variant="destructive" className="shrink-0 py-2">
            <AlertDescription className="text-xs">{err}</AlertDescription>
          </Alert>
        )}

        <div className="flex shrink-0 items-center justify-between gap-2 pt-0.5">
          <span className="text-[11.5px] text-muted-foreground">
            {selected.size > 0
              ? t('已选 {n}/{max} 个接收方', '{n}/{max} selected', {n: selected.size, max: MAX_TARGETS})
              : t('请选择接收方', 'Select recipients')}
          </span>
          <div className="flex items-center gap-2">
            <Button type="button" variant="outline" size="sm" disabled={submitting} onClick={() => onOpenChange(false)}>
              {t('取消', 'Cancel')}
            </Button>
            <Button
              type="button"
              size="sm"
              disabled={submitting || selected.size === 0 || sortedMessages.length === 0}
              onClick={() => void handleSubmit()}
            >
              {submitting && <Spinner />}
              {submitting
                ? t('转发中…', 'Forwarding…')
                : t('发送 ({n})', 'Send ({n})', {n: selected.size})}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  )
}
