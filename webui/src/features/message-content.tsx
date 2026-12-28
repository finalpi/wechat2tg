import {Fragment, createContext, memo, useCallback, useContext, useEffect, useMemo, useState, type ReactNode} from 'react'
import {Check, ChevronRight, MessagesSquare, UserPlus, UserRound, Users} from 'lucide-react'
import {messageError, messagesApi, type ChatMessage, type Transcript} from '@/lib/messages-api'
import {ArticleCards} from './article-cards'
import {MediaAttachment} from './media-attachment'
import {RedPacket} from './red-packet'
import {VideoAccountCard} from './video-account-card'
import {VoiceMessage} from './voice-message'
import {wechatEmojiByText} from '@/lib/wechat-emoji'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

function emojiText(text: string): ReactNode {
  return text.split(/(\[[^\[\]\r\n]{1,30}\])/u).map((part, index) => {
    const emoji = wechatEmojiByText.get(part)
    return emoji ? <img key={index} src={emoji.url} alt={part} title={emoji.name} className="inline-block size-[1.28em] align-[-0.22em] object-contain" /> : part
  })
}

export function safeLink(url?: string) {
  if (!url) return undefined
  try {
    const parsed = new URL(url)
    if (parsed.protocol === 'https:' || parsed.protocol === 'http:') return parsed.href
  } catch { /* Untrusted message links remain text. */ }
  return undefined
}

/** Telegram's small HTML subset, rendered as React nodes rather than injected markup. */
export const MessageText = memo(function MessageText({body, format, inlineTimeSpacer = false}: {body: string; format?: string; inlineTimeSpacer?: boolean}) {
  const rendered = useMemo<ReactNode>(() => {
    if (format !== 'telegram_html') return emojiText(body)
    const document = new DOMParser().parseFromString(body, 'text/html')
    const render = (node: Node, key: number): ReactNode => {
      if (node.nodeType === Node.TEXT_NODE) return emojiText(node.textContent || '')
      if (!(node instanceof Element)) return null
      const tag = node.tagName.toLowerCase()
      if (tag === 'script' || tag === 'style' || tag === 'iframe') return null
      if (tag === 'code') return <code key={key} className="rounded-[4px] border border-border/70 bg-muted px-1 py-0.5 text-[0.86em]">{node.textContent}</code>
      if (tag === 'pre') return <pre key={key} className="my-1 overflow-x-auto whitespace-pre-wrap rounded-[6px] border border-border bg-muted/60 px-2.5 py-2 text-[12.5px] leading-relaxed">{node.textContent}</pre>
      if (tag === 'br') return <br key={key} />
      if (tag === 'img') {
        const src = node.getAttribute('src') || ''
        const alt = node.getAttribute('alt') || ''
        return /^\/(?:assets\/wechat-emoji|emoji)\/emoji-[a-f0-9]{16}\.(png|webp)$/.test(src)
          ? <img key={key} src={src} alt={alt} className="inline-block size-[1.28em] align-[-0.22em] object-contain" /> : alt
      }
      const children = Array.from(node.childNodes).map(render)
      switch (tag) {
        case 'b': case 'strong': return <strong key={key}>{children}</strong>
        case 'i': case 'em': return <em key={key}>{children}</em>
        case 'u': return <u key={key}>{children}</u>
        case 's': case 'del': return <s key={key}>{children}</s>
        case 'blockquote': return <blockquote key={key} className="border-l-2 pl-3">{children}</blockquote>
        case 'a': {
          const href = safeLink(node.getAttribute('href') || '')
          return href ? <a key={key} href={href} target="_blank" rel="noopener noreferrer" className="underline">{children}</a> : <Fragment key={key}>{children}</Fragment>
        }
        default: return <Fragment key={key}>{children}</Fragment>
      }
    }
    return Array.from(document.body.childNodes).map(render)
  }, [body, format])
  return (
    <span className="whitespace-pre-wrap break-words">
      {rendered}
      {inlineTimeSpacer && <span aria-hidden="true" className="inline-block w-[3.35rem] select-none">&nbsp;</span>}
    </span>
  )
})

type AvatarEntry = {controller:AbortController; promise:Promise<string>; url?:string; disposed?:boolean}
const AvatarCache = createContext<Map<string,AvatarEntry>|null>(null)
const AvatarRefresh = createContext<()=>void>(()=>undefined)
export const useRefreshAvatars = ()=>useContext(AvatarRefresh)
export function AvatarCacheProvider({token,children}:{token:string;children:ReactNode}) {
  const [revision,setRevision] = useState(0)
  const refresh = useCallback(()=>setRevision(value=>value+1),[])
  const cache = useMemo(()=>new Map<string,AvatarEntry>(),[token,revision])
  useEffect(()=>()=>{
    cache.forEach(entry=>{entry.disposed = true;entry.controller.abort();if(entry.url)URL.revokeObjectURL(entry.url)})
    cache.clear()
  },[cache])
  return <AvatarRefresh.Provider value={refresh}><AvatarCache.Provider value={cache}>{children}</AvatarCache.Provider></AvatarRefresh.Provider>
}

export const ContactAvatar = memo(function ContactAvatar({token, wxId, name, available, group = false, roomId, className}: {token: string; wxId: string; name: string; available?: boolean; group?: boolean; roomId?: string; className?: string}) {
  const {t} = useI18n()
  const cache = useContext(AvatarCache)
  const [url, setUrl] = useState('')
  useEffect(() => {
    setUrl('')
    if (!available || !wxId) return
    const path = `/api/avatar?wxId=${encodeURIComponent(wxId)}${roomId?`&roomId=${encodeURIComponent(roomId)}`:''}`
    let entry = cache?.get(path)
    if (!entry) {
      const controller = new AbortController()
      const created: AvatarEntry = {
        controller,
        promise: messagesApi.blob(token, path, controller.signal).then(blob => {
          if (created.disposed) return ''
          const objectUrl = URL.createObjectURL(blob)
          created.url = objectUrl
          return objectUrl
        }).catch(() => {
          if (cache?.get(path) === created) cache.delete(path)
          return ''
        }),
      }
      entry = created
      if (cache) {
        if (cache.size >= 512) {
          const oldestKey = cache.keys().next().value!
          const oldest = cache.get(oldestKey)
          if (oldest) {oldest.disposed = true; oldest.controller.abort(); if (oldest.url) URL.revokeObjectURL(oldest.url)}
          cache.delete(oldestKey)
        }
        cache.set(path, entry)
      }
    }
    let disposed = false
    entry.promise.then(objectUrl => {
      if (disposed || !objectUrl) return
      setUrl(objectUrl)
    })
    return () => {
      disposed = true
      if (!cache) {
        entry.disposed = true
        entry.controller.abort()
        if (entry.url) URL.revokeObjectURL(entry.url)
      }
    }
  }, [token, wxId, available, roomId, cache])
  return <span data-slot="wx-avatar" role="img" aria-label={t('{name}的头像', "{name}'s avatar", {name: name || t('联系人', 'Contact')})} className={cn('flex size-8 shrink-0 items-center justify-center overflow-hidden rounded-full bg-muted text-xs font-medium text-foreground/85 ring-1 ring-border/70', className)}>
    {url ? <img src={url} alt="" onError={()=>setUrl('')} className="size-full object-cover" /> : group ? <Users className="size-1/2 text-muted-foreground" /> : Array.from(name || '?')[0]}
  </span>
})

function formatTranscriptTitle(raw: string | undefined, t: (zh: string, en: string) => string): string {
  const cleaned = (raw || '').trim()
  if (!cleaned || cleaned === '群聊的聊天记录' || cleaned === '群聊聊天记录' || cleaned === '群聊') {
    return t('群聊的聊天记录', 'Group Chat History')
  }
  if (cleaned === '聊天记录') {
    return t('聊天记录', 'Chat History')
  }
  return cleaned
}

function TranscriptView({
  token,
  messageId,
  transcript,
  nested = false,
}: {
  token: string
  messageId: number
  transcript: Transcript
  nested?: boolean
}) {
  const {t} = useI18n()
  const entries = transcript.entries || []
  const referencedFiles = new Set(entries.map(entry => entry.attachmentId).filter(Boolean))
  const referencedChildren = new Set(entries.map(entry => entry.nestedId).filter(Boolean))
  const attachmentById = useMemo(() => {
    const map = new Map<string, NonNullable<Transcript['attachments']>[number]>()
    for (const file of transcript.attachments || []) {
      map.set(String(file.id), file)
    }
    return map
  }, [transcript.attachments])
  const displayTitle = formatTranscriptTitle(transcript.title, t)
  const previewLines = useMemo(() => {
    if (entries.length) {
      return entries.slice(0, 4).map(entry => {
        const text = (entry.text || '').replace(/\s+/g, ' ').trim()
        let body = text
        if (!body && entry.attachmentId) {
          const att = attachmentById.get(String(entry.attachmentId))
          const kind = att?.type || ''
          const attTitle = (att?.title || att?.name || '').trim()
          if (kind === 'image') body = t('[图片]', '[Image]')
          else if (kind === 'video') body = t('[视频]', '[Video]')
          else if (kind === 'voice' || kind === 'audio') body = t('[语音]', '[Voice]')
          else if (kind === 'file') body = attTitle ? `${t('[文件]', '[File]')} ${attTitle}` : t('[文件]', '[File]')
          else body = attTitle ? `${t('[附件]', '[Attachment]')} ${attTitle}` : t('[附件]', '[Attachment]')
        } else if (!body && entry.nestedId) {
          body = t('[聊天记录]', '[Chat History]')
        } else if (!body && entry.url) {
          body = t('[链接]', '[Link]')
        }
        return entry.sender && body ? `${entry.sender}: ${body}` : (body || entry.sender || '')
      }).filter(Boolean)
    }
    return (transcript.content || '')
      .split(/\r?\n/)
      .map(line => line.trim())
      .filter(Boolean)
      .slice(0, 4)
  }, [entries, attachmentById, transcript.content, t])

  return (
    <details
      className={cn(
        'group/transcript max-w-full',
        nested
          ? 'w-full rounded-[10px] border border-current/12 bg-foreground/[0.04] px-2.5 py-2'
          : 'w-[252px] sm:w-[276px]',
      )}
    >
      <summary className="flex cursor-pointer list-none flex-col select-none [&::-webkit-details-marker]:hidden">
        <span className="truncate text-[13.5px] font-semibold leading-snug">
          {displayTitle}
        </span>

        {previewLines.length > 0 && (
          <span className="mt-1.5 flex flex-col gap-0.5 text-[12px] font-normal leading-[1.42] opacity-75 group-open/transcript:hidden">
            {previewLines.map((line, i) => (
              <span key={i} className="truncate">{line}</span>
            ))}
          </span>
        )}

        <span className="mt-2 flex items-center justify-between gap-2 border-t border-current/12 pt-1.5 text-[11px] font-normal opacity-65">
          <span className="inline-flex min-w-0 items-center gap-1.5">
            <MessagesSquare className="size-3 shrink-0" />
            <span className="truncate">{t('聊天记录', 'Chat History')}</span>
            {entries.length > 0 && (
              <span className="shrink-0 tabular-nums">· {t('{n} 条', '{n} msgs', {n: entries.length})}</span>
            )}
          </span>
          <ChevronRight className="size-3.5 shrink-0 transition-transform duration-150 group-open/transcript:rotate-90" />
        </span>
      </summary>

      <div className="wx-scroll mt-2 flex max-h-[360px] flex-col gap-2 overflow-y-auto border-t border-current/12 pt-2.5 pr-1">
        {entries.length ? entries.map((entry, index) => {
          const prev = index > 0 ? entries[index - 1] : undefined
          const sameSender = Boolean(prev && prev.sender && prev.sender === entry.sender)
          return (
            <div key={`${entry.id}-${index}`} className={cn('flex min-w-0 flex-col gap-0.5', !sameSender && index > 0 && 'pt-1')}>
              {(!sameSender || entry.time) && (
                <div className="flex items-baseline justify-between gap-2 text-[11px] font-normal opacity-65">
                  <span className="truncate font-medium">{!sameSender ? entry.sender : ''}</span>
                  {entry.time && <span className="shrink-0 tabular-nums">{entry.time}</span>}
                </div>
              )}
              {entry.text && (
                <span className="whitespace-pre-wrap break-words text-[13px] font-normal leading-relaxed">
                  {emojiText(entry.text)}
                </span>
              )}
              {safeLink(entry.url) && (
                <a href={safeLink(entry.url)} target="_blank" rel="noopener noreferrer" className="break-all text-[12.5px] underline opacity-85 hover:opacity-100">
                  {entry.url}
                </a>
              )}
              {entry.attachmentId && transcript.attachments?.filter(file => String(file.id) === String(entry.attachmentId)).map(file => (
                <MediaAttachment key={file.id} token={token} messageId={messageId} kind={file.type} title={file.title || file.name} transcriptPath={file.path || transcript.path} attachmentId={String(file.id)} />
              ))}
              {entry.nestedId && transcript.children?.filter(child => child.path === entry.nestedId).map(child => (
                <TranscriptView key={child.path} token={token} messageId={messageId} transcript={child} nested />
              ))}
            </div>
          )
        }) : (
          <span className="whitespace-pre-wrap break-words text-[13px] font-normal leading-relaxed">
            {emojiText(transcript.content)}
          </span>
        )}
        {transcript.attachments?.filter(file => !referencedFiles.has(String(file.id))).map(file => (
          <MediaAttachment key={`${file.path}-${file.id}`} token={token} messageId={messageId} kind={file.type} title={file.title || file.name} transcriptPath={file.path || transcript.path} attachmentId={String(file.id)} />
        ))}
        {transcript.children?.filter(child => !referencedChildren.has(child.path)).map(child => (
          <TranscriptView key={child.path} token={token} messageId={messageId} transcript={child} nested />
        ))}
        {transcript.truncated && (
          <span className="text-[11.5px] font-normal opacity-65">{t('记录过长，部分内容未显示。', 'Transcript truncated; some entries are omitted.')}</span>
        )}
      </div>
    </details>
  )
}

export function isFramelessMessage(message: ChatMessage): boolean {
  const articles = message.details?.articles?.length ? message.details.articles : (message.details?.url || message.type === 'link' && message.details?.title ? [message.details!] : [])
  if (articles.length > 0 || message.transcript || message.details?.attachmentUnavailable) return false
  if (message.type === 'red_packet' || message.type === 'video_account' || message.type === 'video_channel') return true
  if (['image', 'emoji', 'video'].includes(message.type) && !message.body?.trim()) return true
  return false
}

function parseRawContactCardXml(body?: string): {title?: string; wxId?: string; alias?: string; region?: string} | null {
  const raw = (body || '').trim()
  if (!raw || !(raw.startsWith('<?xml') || raw.startsWith('<msg')) || !raw.includes('bigheadimgurl=')) return null
  const attr = (name: string) => {
    const match = new RegExp(`\\b${name}="([^"]*)"`, 'i').exec(raw)
    return match ? match[1].trim() : ''
  }
  const nickname = attr('nickname')
  const alias = attr('alias')
  const wxId = attr('username')
  const region = [attr('province'), attr('city')].filter(Boolean).join(' ')
  return {
    title: nickname || alias || wxId || undefined,
    wxId: wxId || undefined,
    alias: alias || undefined,
    region: region || undefined,
  }
}

function ContactCardView({
  token,
  messageId,
  title,
  wxId,
  alias,
  region,
  cardKind,
  canAddFriend,
}: {
  token: string
  messageId: number
  title?: string
  wxId?: string
  alias?: string
  region?: string
  cardKind?: 'person' | 'official' | 'enterprise'
  canAddFriend?: boolean
}) {
  const {t} = useI18n()
  const [editing, setEditing] = useState(false)
  const [greeting, setGreeting] = useState(() => t('你好', 'Hello'))
  const [busy, setBusy] = useState(false)
  const [sent, setSent] = useState(false)
  const [err, setErr] = useState('')

  const inferredKind = cardKind || (
    wxId?.startsWith('gh_') ? 'official' : wxId?.endsWith('@openim') ? 'enterprise' : 'person'
  )
  const kindLabel = inferredKind === 'official'
    ? t('公众号名片', 'Official Account')
    : inferredKind === 'enterprise'
      ? t('企业微信名片', 'WeCom Contact')
      : t('个人名片', 'Contact Card')
  const allowAdd = canAddFriend ?? (inferredKind === 'person' && Boolean(wxId))
  const displayName = title || alias || wxId || kindLabel
  const subtitle = [alias && alias !== displayName ? alias : '', region].filter(Boolean).join(' · ')

  const submit = async () => {
    if (busy || sent) return
    setBusy(true)
    setErr('')
    try {
      await messagesApi.addFriendFromCard(token, messageId, greeting)
      setSent(true)
      setEditing(false)
    } catch (e) {
      setErr(messageError(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="flex min-w-[200px] max-w-[260px] flex-col gap-2">
      <div className="flex items-center gap-2.5">
        {wxId ? (
          <ContactAvatar token={token} wxId={wxId} name={displayName} available className="size-10 shrink-0 rounded-full text-sm" />
        ) : (
          <span className="flex size-10 shrink-0 items-center justify-center rounded-full bg-foreground/[0.08] text-muted-foreground">
            <UserRound className="size-5" />
          </span>
        )}
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="truncate text-[13.5px] font-medium leading-snug">{displayName}</span>
          {subtitle && <span className="truncate text-[11.5px] opacity-70">{subtitle}</span>}
        </div>
      </div>

      {editing && !sent && (
        <form
          className="flex items-center gap-1.5"
          onSubmit={e => {
            e.preventDefault()
            void submit()
          }}
        >
          <input
            type="text"
            value={greeting}
            onChange={e => setGreeting(e.target.value)}
            maxLength={120}
            disabled={busy}
            placeholder={t('打个招呼…', 'Say hello…')}
            autoFocus
            onKeyDown={e => {
              if (e.key === 'Escape') {
                e.preventDefault()
                setEditing(false)
                setErr('')
              }
            }}
            className="h-7 min-w-0 flex-1 rounded-md border border-foreground/15 bg-background/80 px-2 text-xs text-foreground outline-none focus:border-primary"
          />
          <button
            type="submit"
            disabled={busy}
            className="h-7 shrink-0 cursor-pointer rounded-md bg-primary px-2.5 text-[11.5px] font-medium text-primary-foreground transition-opacity hover:opacity-90 disabled:opacity-50"
          >
            {busy ? t('发送中', 'Sending') : t('发送', 'Send')}
          </button>
        </form>
      )}

      {err && <span className="text-[11px] leading-snug text-destructive">{err}</span>}

      <div className="flex items-center justify-between gap-2 border-t border-foreground/10 pt-1.5 text-[11px]">
        <span className="opacity-65">{kindLabel}</span>
        {allowAdd && (
          sent ? (
            <span className="inline-flex items-center gap-1 font-medium text-success">
              <Check className="size-3" />
              {t('已发送请求', 'Requested')}
            </span>
          ) : (
            <button
              type="button"
              disabled={busy}
              onClick={() => {
                setErr('')
                setEditing(v => !v)
              }}
              className="inline-flex cursor-pointer items-center gap-1 font-medium text-primary transition-opacity hover:opacity-80 disabled:opacity-50"
            >
              <UserPlus className="size-3" />
              {editing ? t('取消', 'Cancel') : t('添加好友', 'Add Friend')}
            </button>
          )
        )}
      </div>
    </div>
  )
}

/** True when a framed bubble ends with plain/formatted text so the timestamp can flow inline at bottom-right (Telegram style). */
export function isInlineTimestampMessage(message: ChatMessage): boolean {
  const articles = message.details?.articles?.length ? message.details.articles : (message.details?.url || message.type === 'link' && message.details?.title ? [message.details!] : [])
  const hasRedPacket = message.type === 'red_packet'
  const hasVideoAccount = message.type === 'video_account' || message.type === 'video_channel'
  const hasContactCard = message.type === 'contact' || message.type === 'card' || Boolean(parseRawContactCardXml(message.body))
  const hasVoice = message.type === 'voice' && !message.details?.attachmentUnavailable
  const hasMedia = ['image', 'emoji', 'video', 'audio', 'file'].includes(message.type) && !message.details?.attachmentUnavailable
  const hasTranscript = Boolean(message.transcript) || message.type === 'chat_histroy'
  const hasUnavailable = Boolean(message.details?.attachmentUnavailable)
  const hasTranscriptAttachments = !message.transcript && Boolean(message.transcriptAttachments?.length)
  if (hasRedPacket || hasVideoAccount || hasContactCard || hasVoice || hasMedia || articles.length > 0 || hasTranscript || hasUnavailable || hasTranscriptAttachments) {
    return false
  }
  return Boolean(message.body)
}

export function MessageQuoteChip({quote, onLocate}: {quote: NonNullable<ChatMessage['details']>['replyTo']; onLocate: (target: {id?: number; remoteId?: string}) => void}) {
  const {t} = useI18n()
  if (!quote) return null
  return (
    <button
      type="button"
      data-slot="quote-chip"
      onClick={() => onLocate(quote)}
      className="flex max-w-full items-start gap-1.5 rounded-[7px] border-l-2 border-primary/65 bg-foreground/[0.055] px-2.5 py-1.5 text-left text-xs leading-snug text-muted-foreground transition-colors hover:bg-foreground/[0.09] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
    >
      <span className="line-clamp-2 min-w-0 break-words">
        {quote.name && <span className="font-medium text-foreground/85">{quote.name}{t('：', ': ')}</span>}
        <span>{quote.preview || t('查看原消息', 'View original message')}</span>
      </span>
    </button>
  )
}

export const MessageBody = memo(function MessageBody({token, message, onLocate, hideQuote = false, inlineTimeSpacer = false}: {token: string; message: ChatMessage; onLocate: (target: {id?: number; remoteId?: string}) => void; hideQuote?: boolean; inlineTimeSpacer?: boolean}) {
  const {t} = useI18n()
  const mediaLabels: Record<string, string> = {
    image: t('图片', 'Image'), emoji: t('表情', 'Sticker'), video: t('视频', 'Video'), voice: t('语音', 'Voice'), audio: t('音频', 'Audio'), file: t('文件', 'File'),
    video_account: t('视频号', 'Channels'), video_channel: t('视频号', 'Channels'),
    location: t('位置', 'Location'), link: t('链接', 'Link'), card: t('名片', 'Contact Card'), miniapp: t('小程序', 'Mini Program'), transfer: t('转账', 'Transfer'),
    voip: t('音视频通话', 'Call'), app: t('应用消息', 'App Message'), quote: t('引用消息', 'Quoted Message'),
  }
  const quote = hideQuote ? undefined : message.details?.replyTo
  const articles = message.details?.articles?.length ? message.details.articles : (message.details?.url || message.type==='link' && message.details?.title ? [message.details!] : [])
  const hasRedPacket = message.type === 'red_packet'
  const hasVideoAccount = message.type === 'video_account' || message.type === 'video_channel'
  const rawContactCard = parseRawContactCardXml(message.body)
  const hasContactCard = message.type === 'contact' || message.type === 'card' || Boolean(rawContactCard)
  const hasVoice = message.type === 'voice' && !message.details?.attachmentUnavailable
  const hasMedia = ['image', 'emoji', 'video', 'audio', 'file'].includes(message.type) && !message.details?.attachmentUnavailable
  const normalizedBody = (message.body || '').trim()
  const normalizedTitle = (message.details?.title || '').trim()
  const duplicateMediaTitle = hasMedia && (
    message.type === 'file'
    || (Boolean(normalizedTitle) && normalizedBody === normalizedTitle)
  )
  const hasText = Boolean(message.body) && !hasRedPacket && !hasVideoAccount && !hasContactCard && !hasVoice && !duplicateMediaTitle && !message.transcript && !(['link', 'official_account', 'article'].includes(message.type) && articles.length)
  const hasArticles = articles.length > 0
  const hasTranscript = Boolean(message.transcript) || message.type === 'chat_histroy'
  const hasUnavailable = Boolean(message.details?.attachmentUnavailable)
  const hasTranscriptAttachments = !message.transcript && Boolean(message.transcriptAttachments?.length)
  const hasAnyContent = Boolean(quote || hasRedPacket || hasVideoAccount || hasContactCard || hasVoice || hasText || hasArticles || hasTranscript || hasMedia || hasUnavailable || hasTranscriptAttachments)
  const fallbackLabel = message.details?.title || mediaLabels[message.type] || (message.type && message.type !== 'text' ? message.type : t('空消息', 'Empty message'))

  return <div className="flex min-w-0 flex-col gap-1.5">
    {quote && <MessageQuoteChip quote={quote} onLocate={onLocate} />}
    {hasRedPacket && <RedPacket key={message.id} token={token} message={message} />}
    {hasVideoAccount && <VideoAccountCard key={message.id} token={token} message={message} />}
    {hasContactCard && (
      <ContactCardView
        token={token}
        messageId={message.id}
        title={message.details?.title || rawContactCard?.title || (!rawContactCard ? normalizedBody : undefined)}
        wxId={message.details?.wxId || rawContactCard?.wxId}
        alias={message.details?.alias || rawContactCard?.alias}
        region={[message.details?.province, message.details?.city].filter(Boolean).join(' ') || rawContactCard?.region}
        cardKind={message.details?.cardKind}
        canAddFriend={message.details?.canAddFriend}
      />
    )}
    {hasVoice && <VoiceMessage key={message.id} token={token} message={message} />}
    {hasText && <MessageText body={message.body} format={message.bodyFormat} inlineTimeSpacer={inlineTimeSpacer} />}
    {hasArticles && <ArticleCards token={token} articles={articles} />}
    {message.transcript ? <TranscriptView token={token} messageId={message.id} transcript={message.transcript} />
      : message.type === 'chat_histroy' && <span className="text-xs text-muted-foreground">{t('聊天记录暂不可用。', 'Chat history unavailable.')}</span>}
    {hasMedia && <MediaAttachment token={token} messageId={message.id} kind={message.type} title={message.details?.title || (message.type === 'file' ? normalizedBody : '') || mediaLabels[message.type] || t('附件', 'Attachment')} size={message.details?.size} />}
    {hasUnavailable && <span className="text-xs text-muted-foreground">{t('附件暂不可用。', 'Attachment unavailable.')}</span>}
    {hasTranscriptAttachments && message.transcriptAttachments?.map(file => <MediaAttachment key={`${file.path}-${file.id}`} token={token} messageId={message.id} kind={file.type} transcriptPath={file.path} attachmentId={String(file.id)} title={file.title || file.name} />)}
    {!hasAnyContent && <span className="text-[13px] text-muted-foreground">[{fallbackLabel}]</span>}
  </div>
})
