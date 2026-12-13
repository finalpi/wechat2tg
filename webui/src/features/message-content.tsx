import {Fragment, createContext, memo, useCallback, useContext, useEffect, useMemo, useState, type ReactNode} from 'react'
import {Users} from 'lucide-react'
import {messagesApi, type ChatMessage, type Transcript} from '@/lib/messages-api'
import {ArticleCards} from './article-cards'
import {MediaAttachment} from './media-attachment'
import {RedPacket} from './red-packet'
import {VideoAccountCard} from './video-account-card'
import {VoiceMessage} from './voice-message'
import {wechatEmojiByText} from '@/lib/wechat-emoji'

function emojiText(text: string): ReactNode {
  return text.split(/(\[[^\[\]\r\n]{1,30}\])/u).map((part, index) => {
    const emoji = wechatEmojiByText.get(part)
    return emoji ? <img key={index} src={emoji.url} alt={part} title={emoji.name} className="inline-block size-6 align-text-bottom object-contain" /> : part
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
export const MessageText = memo(function MessageText({body, format}: {body: string; format?: string}) {
  const rendered = useMemo<ReactNode>(() => {
    if (format !== 'telegram_html') return emojiText(body)
    const document = new DOMParser().parseFromString(body, 'text/html')
    const render = (node: Node, key: number): ReactNode => {
      if (node.nodeType === Node.TEXT_NODE) return emojiText(node.textContent || '')
      if (!(node instanceof Element)) return null
      const tag = node.tagName.toLowerCase()
      if (tag === 'script' || tag === 'style' || tag === 'iframe') return null
      if (tag === 'code') return <code key={key}>{node.textContent}</code>
      if (tag === 'pre') return <pre key={key} className="overflow-x-auto whitespace-pre-wrap">{node.textContent}</pre>
      if (tag === 'br') return <br key={key} />
      if (tag === 'img') {
        const src = node.getAttribute('src') || ''
        const alt = node.getAttribute('alt') || ''
        return /^\/(?:assets\/wechat-emoji|emoji)\/emoji-[a-f0-9]{16}\.(png|webp)$/.test(src)
          ? <img key={key} src={src} alt={alt} className="inline-block size-5 align-text-bottom" /> : alt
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
  return <span className="whitespace-pre-wrap break-words">{rendered}</span>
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
  return <span role="img" aria-label={`${name || '联系人'}的头像`} className={`flex size-9 shrink-0 items-center justify-center overflow-hidden rounded-xl bg-muted text-sm font-medium text-foreground/80 ring-1 ring-border/60 ${className || ''}`}>
    {url ? <img src={url} alt="" onError={()=>setUrl('')} className="size-full object-cover" /> : group ? <Users className="size-4 text-muted-foreground" /> : Array.from(name || '?')[0]}
  </span>
})

function TranscriptView({token, messageId, transcript}: {token: string; messageId: number; transcript: Transcript}) {
  const referencedFiles = new Set(transcript.entries?.map(entry => entry.attachmentId).filter(Boolean))
  const referencedChildren = new Set(transcript.entries?.map(entry => entry.nestedId).filter(Boolean))
  return <details className="min-w-0 rounded-xl border border-border/70 bg-background/45 p-3">
    <summary className="cursor-pointer font-medium">{transcript.title || '聊天记录'}</summary>
    <div className="mt-3 flex flex-col gap-3">
      {transcript.entries?.length ? transcript.entries.map((entry, index) => <div key={`${entry.id}-${index}`} className="flex min-w-0 flex-col gap-1">
        <span className="text-xs text-muted-foreground">{entry.sender} {entry.time}</span>
        <span className="whitespace-pre-wrap break-words">{entry.text}</span>
        {safeLink(entry.url) && <a href={safeLink(entry.url)} target="_blank" rel="noreferrer" className="break-all underline">{entry.url}</a>}
        {entry.attachmentId && transcript.attachments?.filter(file => String(file.id) === String(entry.attachmentId)).map(file => <MediaAttachment key={file.id} token={token} messageId={messageId} kind={file.type} title={file.title || file.name} transcriptPath={file.path || transcript.path} attachmentId={String(file.id)} />)}
        {entry.nestedId && transcript.children?.filter(child => child.path === entry.nestedId).map(child => <TranscriptView key={child.path} token={token} messageId={messageId} transcript={child} />)}
      </div>) : <span className="whitespace-pre-wrap break-words">{transcript.content}</span>}
      {transcript.attachments?.filter(file => !referencedFiles.has(String(file.id))).map(file => <MediaAttachment key={`${file.path}-${file.id}`} token={token} messageId={messageId} kind={file.type} title={file.title || file.name} transcriptPath={file.path || transcript.path} attachmentId={String(file.id)} />)}
      {transcript.children?.filter(child => !referencedChildren.has(child.path)).map(child => <TranscriptView key={child.path} token={token} messageId={messageId} transcript={child} />)}
      {transcript.truncated && <span className="text-xs text-muted-foreground">记录过长，部分内容未显示。</span>}
    </div>
  </details>
}

export function isFramelessMessage(message: ChatMessage): boolean {
  const articles = message.details?.articles?.length ? message.details.articles : (message.details?.url || message.type === 'link' && message.details?.title ? [message.details!] : [])
  if (articles.length > 0 || message.transcript || message.details?.attachmentUnavailable) return false
  if (message.type === 'red_packet' || message.type === 'video_account' || message.type === 'video_channel') return true
  if (['image', 'emoji', 'video'].includes(message.type) && !message.body?.trim()) return true
  return false
}

export function MessageQuoteChip({quote, onLocate}: {quote: NonNullable<ChatMessage['details']>['replyTo']; onLocate: (target: {id?: number; remoteId?: string}) => void}) {
  if (!quote) return null
  return (
    <button
      type="button"
      onClick={() => onLocate(quote)}
      className="flex max-w-full items-start gap-1.5 rounded-lg border-l-2 border-primary/60 bg-background/45 px-2.5 py-1.5 text-left text-xs leading-snug text-muted-foreground transition-colors hover:bg-background/70 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
    >
      <span className="line-clamp-2 min-w-0 break-words">
        {quote.name && <span className="font-medium text-foreground/85">{quote.name}：</span>}
        <span>{quote.preview || '查看原消息'}</span>
      </span>
    </button>
  )
}

export const MessageBody = memo(function MessageBody({token, message, onLocate, hideQuote = false}: {token: string; message: ChatMessage; onLocate: (target: {id?: number; remoteId?: string}) => void; hideQuote?: boolean}) {
  const mediaLabels: Record<string, string> = {
    image: '图片', emoji: '表情', video: '视频', voice: '语音', audio: '音频', file: '文件',
    video_account: '视频号', video_channel: '视频号',
    location: '位置', link: '链接', card: '名片', miniapp: '小程序', transfer: '转账',
    voip: '音视频通话', app: '应用消息', quote: '引用消息',
  }
  const quote = hideQuote ? undefined : message.details?.replyTo
  const articles = message.details?.articles?.length ? message.details.articles : (message.details?.url || message.type==='link' && message.details?.title ? [message.details!] : [])
  const hasRedPacket = message.type === 'red_packet'
  const hasVideoAccount = message.type === 'video_account' || message.type === 'video_channel'
  const hasVoice = message.type === 'voice' && !message.details?.attachmentUnavailable
  const hasText = Boolean(message.body) && !hasRedPacket && !hasVideoAccount && !hasVoice && !message.transcript && !(['link', 'official_account', 'article'].includes(message.type) && articles.length)
  const hasArticles = articles.length > 0
  const hasTranscript = Boolean(message.transcript) || message.type === 'chat_histroy'
  const hasMedia = ['image', 'emoji', 'video', 'audio', 'file'].includes(message.type) && !message.details?.attachmentUnavailable
  const hasUnavailable = Boolean(message.details?.attachmentUnavailable)
  const hasTranscriptAttachments = !message.transcript && Boolean(message.transcriptAttachments?.length)
  const hasAnyContent = Boolean(quote || hasRedPacket || hasVideoAccount || hasVoice || hasText || hasArticles || hasTranscript || hasMedia || hasUnavailable || hasTranscriptAttachments)
  const fallbackLabel = message.details?.title || mediaLabels[message.type] || (message.type && message.type !== 'text' ? message.type : '空消息')

  return <div className="flex min-w-0 flex-col gap-1.5">
    {quote && <MessageQuoteChip quote={quote} onLocate={onLocate} />}
    {hasRedPacket && <RedPacket key={message.id} token={token} message={message} />}
    {hasVideoAccount && <VideoAccountCard key={message.id} token={token} message={message} />}
    {hasVoice && <VoiceMessage key={message.id} token={token} message={message} />}
    {hasText && <MessageText body={message.body} format={message.bodyFormat} />}
    {hasArticles && <ArticleCards token={token} articles={articles} />}
    {message.transcript ? <TranscriptView token={token} messageId={message.id} transcript={message.transcript} />
      : message.type === 'chat_histroy' && <span className="text-xs text-muted-foreground">聊天记录暂不可用。</span>}
    {hasMedia && <MediaAttachment token={token} messageId={message.id} kind={message.type} title={message.details?.title || mediaLabels[message.type] || '附件'} />}
    {hasUnavailable && <span className="text-xs text-muted-foreground">附件暂不可用。</span>}
    {hasTranscriptAttachments && message.transcriptAttachments?.map(file => <MediaAttachment key={`${file.path}-${file.id}`} token={token} messageId={message.id} kind={file.type} transcriptPath={file.path} attachmentId={String(file.id)} title={file.title || file.name} />)}
    {!hasAnyContent && <span className="text-[13px] text-muted-foreground">[{fallbackLabel}]</span>}
  </div>
})
