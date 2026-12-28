import {useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState} from 'react'
import {createRequestId} from '@/lib/request-id'
import {AtSign, Maximize2, Minimize2, SendHorizontal, Smile, Terminal} from 'lucide-react'
import {
  CfAiSparkle as Sparkles,
  CfAttachment as Paperclip,
  CfCheck as CheckCircle2,
  CfRemove as X,
} from '@/components/campfire-icons'
import {Button} from '@/components/ui/button'
import {Switch} from '@/components/ui/switch'
import {Spinner} from '@/components/ui/spinner'
import {InfiniteScrollSentinel} from '@/components/ui/infinite-scroll-sentinel'
import {Progress, formatTransferProgress, formatTransferSize} from '@/components/ui/progress'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Field, FieldLabel} from '@/components/ui/field'
import {Attachment, AttachmentMedia, AttachmentContent, AttachmentTitle, AttachmentDescription, AttachmentActions} from '@/components/ui/attachment'
import {ApiError} from '@/lib/api'
import {messagesApi, messageError, type CachedSticker, type ChatMessage, type Contact, type Member, type SendMessage} from '@/lib/messages-api'
import {
  matchSlashCommands,
  parseAiCommandArgs,
  parseLocationArgs,
  parseSlashCommand,
  parseSolitaireArgs,
  slashCommandDescription,
  slashCommandSyntax,
  type ParsedSlashCommand,
  type SlashCommandSpec,
} from '@/lib/slash-commands'
import {tr, useI18n} from '@/lib/i18n'
import {appConfirm} from '@/lib/app-feedback'
import {usePresence} from '@/lib/motion'
import {cn} from '@/lib/utils'
import {ContactAvatar} from './message-content'
import {EmojiPicker} from './emoji-picker'
import {MessageEditor, type MessageEditorHandle} from './message-editor'
import {MomentsDialog} from './moments-dialog'
import {SlashCommandDock, type AiRunMode, type SlashDockState} from './slash-command-dock'
import {composerMentions, editMentions, insertMention, mentionQuery, replaceMentionRange, type InlineMention, type MentionQuery} from '@/lib/composer-mentions'

const MAX_FILES_PER_BATCH = 9
const MAX_FILE_BYTES = 50 * 1024 * 1024
const AUDIO_EXT_RE = /\.(mp3|wav|m4a|ogg|oga|opus|amr|silk|aac|flac|wma|weba)$/i
const IMAGE_EXT_RE = /\.(png|jpe?g|gif|webp|bmp|avif|svg)$/i

function isAudioFile(file: File): boolean {
  return file.type.startsWith('audio/') || AUDIO_EXT_RE.test(file.name)
}
function isImageFile(file: File): boolean {
  return file.type.startsWith('image/') || IMAGE_EXT_RE.test(file.name)
}
const OPTIMISTIC_ID_BASE = 9_000_000_000_000
let optimisticSeq = 0

function createOptimisticTextMessage(wxId: string, body: string, quote: ChatMessage | null): ChatMessage {
  return {
    id: OPTIMISTIC_ID_BASE + (++optimisticSeq),
    wxId,
    body,
    direction: 'outgoing',
    type: 'text',
    status: 'sending',
    timestamp: Math.floor(Date.now() / 1000),
    telegramStatus: 'none',
    details: quote ? {
      replyTo: {
        id: quote.id,
        remoteId: quote.remoteId || '',
        name: quote.senderDisplayName || quote.senderName || '',
        preview: quote.body || `[${quote.type}]`,
        type: quote.type,
      },
    } : undefined,
  }
}

type FileUploadPhase = 'queued' | 'uploading' | 'processing' | 'uploaded' | 'sending' | 'done' | 'error'
interface FileUploadState {
  phase: FileUploadPhase
  loaded: number
  total: number
  percent: number | null
}

function fileUploadLabel(state: FileUploadState): string {
  switch (state.phase) {
    case 'queued': return tr('等待上传…', 'Queued…')
    case 'uploading': return tr('上传中 {progress}', 'Uploading {progress}', {progress: formatTransferProgress(state.loaded, state.total, state.percent)})
    case 'processing': return tr('上传完成，服务端处理中…', 'Uploaded, processing on server…')
    case 'uploaded': return tr('已上传，等待发送到微信…', 'Uploaded, waiting to send…')
    case 'sending': return tr('正在发送到微信…', 'Sending to WeChat…')
    case 'done': return tr('已发送', 'Sent')
    case 'error': return tr('发送失败', 'Failed')
  }
}

function DraftFileThumb({file}: {file: File}) {
  const isImage = isImageFile(file)
  const [url, setUrl] = useState('')
  const [failed, setFailed] = useState(false)
  useEffect(() => {
    setFailed(false)
    if (!isImage) {
      setUrl('')
      return
    }
    const next = URL.createObjectURL(file)
    setUrl(next)
    return () => {
      URL.revokeObjectURL(next)
    }
  }, [file, isImage])
  if (url && !failed) {
    return <img src={url} alt={file.name} onError={() => setFailed(true)} className="size-10 shrink-0 rounded-lg object-cover" />
  }
  return <Paperclip />
}

export interface ComposerDraft {
  body?: string
  quote?: ChatMessage | null
  files?: File[]
  voice?: boolean
  selected?: Member[]
  all?: boolean
  inlineMentions?: InlineMention[]
  attempt?: {parts: SendMessage[]; next: number} | null
  inFlight?: boolean
  error?: string
}

export function MessageComposer({token, contact, online, quote, draft, droppedBatch, focusAiRequest, mentionRequest, onClearQuote, onSending, onSent, onSendFailed, onAuthError, onOpenSettings, onContactRenamed, offlineReason, composerStyle = 'floating'}: {
  token: string; contact: Contact; online: boolean; quote: ChatMessage | null; draft: ComposerDraft; droppedBatch?: {id: number; files: File[]} | null; focusAiRequest?: {id: number; message: ChatMessage} | null; mentionRequest?: {id: number; member: Pick<Member, 'wxId' | 'name' | 'displayName'>} | null; offlineReason?:string
  onClearQuote: () => void; onSending?: (row: ChatMessage) => void; onSent: (row: ChatMessage, replacedTempId?: number) => void; onSendFailed?: (tempId: number) => void; onAuthError: (error: unknown) => void
  onOpenSettings?: () => void; onContactRenamed?: (wxId: string, newName: string) => void; composerStyle?: 'floating' | 'bar' | 'panel' | 'card'
}) {
  const {t} = useI18n()
  const [body, setBody] = useState(draft.body || '')
  const [files, setFiles] = useState<File[]>(draft.files || [])
  const hasFiles = files.length > 0
  const [voice, setVoice] = useState(draft.voice || false)
  const [busy, setBusy] = useState(false)
  const busyRef = useRef(false)
  const [fileProgress, setFileProgress] = useState<Record<number, FileUploadState>>({})
  const [sendSummary, setSendSummary] = useState('')
  const [focusAfterSend, setFocusAfterSend] = useState(false)
  const [error, setError] = useState(draft.error || '')
  const [pending, setPending] = useState(Boolean(draft.attempt))
  const attempt = useRef<ComposerDraft['attempt']>(draft.attempt)
  const [showMembers, setShowMembers] = useState(false)
  const [memberQuery, setMemberQuery] = useState('')
  const [members, setMembers] = useState<Member[]>([])
  const [memberOffset, setMemberOffset] = useState(0)
  const [hasMoreMembers, setHasMoreMembers] = useState(false)
  const [membersBusy, setMembersBusy] = useState(false)
  const [memberError, setMemberError] = useState('')
  const [selected, setSelected] = useState<Member[]>(draft.selected || [])
  const [all, setAll] = useState(draft.all || false)
  const [inlineMentions, setInlineMentions] = useState<InlineMention[]>(draft.inlineMentions || [])
  const [mentionTarget, setMentionTarget] = useState<MentionQuery | null>(null)
  const [activeMember, setActiveMember] = useState(0)
  const [showEmoji, setShowEmoji] = useState(false)
  const emojiPresence = usePresence(showEmoji, 150)
  const lastQuoteRef = useRef(quote)
  if (quote) lastQuoteRef.current = quote
  const quotePresence = usePresence(Boolean(quote), 190)
  const displayQuote = quote || (quotePresence.mounted ? lastQuoteRef.current : null)
  const [halfScreen, setHalfScreen] = useState(false)
  const [slashDock, setSlashDock] = useState<SlashDockState | null>(null)
  const [slashDismissed, setSlashDismissed] = useState(false)
  const [activeSlash, setActiveSlash] = useState(0)
  const [momentsOpen, setMomentsOpen] = useState(false)
  const [momentsScope, setMomentsScope] = useState<'contact' | 'all'>('contact')
  const slashAbortRef = useRef<AbortController | null>(null)
  const qrUrlRef = useRef('')
  const selection = useRef({start: body.length, end: body.length})
  const composing = useRef(false)
  const dismissedMention = useRef('')
  const composer = useRef<HTMLDivElement>(null)
  // Dismiss floating composer popovers (emoji / slash suggestions / @mentions) when clicking outside the composer.
  useEffect(() => {
    if (!showEmoji && !showMembers && slashDismissed) return
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null
      if (target && composer.current?.contains(target)) return
      setShowEmoji(false)
      setShowMembers(false)
      setSlashDismissed(true)
    }
    document.addEventListener('pointerdown', onPointerDown)
    return () => document.removeEventListener('pointerdown', onPointerDown)
  }, [showEmoji, showMembers, slashDismissed])
  const listId = useId()
  const input = useRef<HTMLInputElement>(null)
  const textarea = useRef<MessageEditorHandle>(null)
  const resizeInput = () => {
    const field=textarea.current?.element
    if(!field || composing.current || textarea.current?.isComposing)return
    if (halfScreen) {
      field.style.height = ''
      return
    }
    const desktop = (window.innerWidth || 0) >= 768
    const minHeight = composerStyle === 'panel' ? (desktop ? 76 : 42) : composerStyle === 'card' ? (desktop ? 44 : 34) : 30
    field.style.height=`${minHeight}px`
    const maximum=Math.min(desktop ? 180 : 140,Math.max(minHeight,(window.visualViewport?.height || window.innerHeight)*0.26))
    field.style.height=`${Math.min(maximum,Math.max(minHeight,field.scrollHeight))}px`
  }
  useLayoutEffect(resizeInput,[body, halfScreen, composerStyle])
  useEffect(()=>{
    let width=0
    const observer=new ResizeObserver(entries=>{const next=entries[0]?.contentRect.width || 0;if(next!==width){width=next;resizeInput()}})
    if(textarea.current?.element)observer.observe(textarea.current.element)
    window.visualViewport?.addEventListener('resize',resizeInput)
    return()=>{observer.disconnect();window.visualViewport?.removeEventListener('resize',resizeInput)}
  },[])
  const memberGeneration = useRef(0)
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
      slashAbortRef.current?.abort()
      slashAbortRef.current = null
      if (qrUrlRef.current) {URL.revokeObjectURL(qrUrlRef.current); qrUrlRef.current = ''}
    }
  }, [])
  useEffect(() => {if (!draft.inFlight) Object.assign(draft, {body, files, voice, selected, all, inlineMentions, attempt: attempt.current})}, [draft, body, files, voice, selected, all, inlineMentions, pending])
  useEffect(() => {
    const warn = (event: BeforeUnloadEvent) => {if (draft.body?.trim() || draft.files?.length || draft.attempt || draft.inFlight) {event.preventDefault(); event.returnValue = ''}}
    window.addEventListener('beforeunload', warn)
    return () => window.removeEventListener('beforeunload', warn)
  }, [draft])
  useEffect(() => {
    if (quote && !draft.inFlight && !attempt.current) {setFiles([]); setVoice(false); setSelected([]); setAll(false); setInlineMentions([]); setShowMembers(false); setMentionTarget(null)}
  }, [quote, draft])

  const closeMembers = () => {
    dismissedMention.current = `${body}:${textarea.current?.selectionStart}`
    setShowMembers(false); setMentionTarget(null)
  }
  useEffect(() => {
    const dismiss = (event: PointerEvent) => {
      if (!composer.current?.contains(event.target as Node)) {setShowMembers(false); setMentionTarget(null); setShowEmoji(false); setSlashDismissed(true)}
    }
    document.addEventListener('pointerdown', dismiss)
    return () => document.removeEventListener('pointerdown', dismiss)
  }, [])
  useEffect(() => {
    if (showMembers) document.getElementById(`${listId}-${activeMember}`)?.scrollIntoView({block: 'nearest'})
  }, [showMembers, activeMember, listId])

  useEffect(() => {
    if (!showMembers) return
    const controller = new AbortController()
    const generation = ++memberGeneration.current
    setMembersBusy(true); setMemberError(''); setMembers([]); setActiveMember(0); setHasMoreMembers(false)
    const timer = window.setTimeout(() => {
      messagesApi.members(token, contact.wxId, memberQuery, 0, false, controller.signal).then(page => {
        if (controller.signal.aborted || generation !== memberGeneration.current) return
        setMembers(page.members); setMemberOffset(page.offset); setHasMoreMembers(page.hasMore)
      }).catch(e => {
        if (!controller.signal.aborted) {setMemberError(messageError(e)); onAuthError(e)}
      }).finally(() => {if (!controller.signal.aborted && generation === memberGeneration.current) setMembersBusy(false)})
    }, 250)
    return () => {window.clearTimeout(timer); controller.abort(); memberGeneration.current++}
  }, [showMembers, token, contact.wxId, memberQuery, onAuthError])

  const moreMembers = async () => {
    if (membersBusy) return
    const generation = memberGeneration.current
    setMembersBusy(true)
    try {
      const page = await messagesApi.members(token, contact.wxId, memberQuery, memberOffset)
      if (!mounted.current || generation !== memberGeneration.current) return
      setMembers(rows => [...rows, ...page.members]); setMemberOffset(page.offset); setHasMoreMembers(page.hasMore)
    } catch (e) {if (generation === memberGeneration.current) {setMemberError(messageError(e)); onAuthError(e)}}
    finally {if (generation === memberGeneration.current) setMembersBusy(false)}
  }

  const updateMentionQuery = (value: string, start: number, end: number, tokens = inlineMentions) => {
    selection.current = {start, end}
    if (contact.kind !== 'group' || quote || hasFiles || composing.current || locked || !online || dismissedMention.current === `${value}:${start}`) return
    const target = mentionQuery(value, start, end, tokens)
    setMentionTarget(target); setShowMembers(Boolean(target))
    if (target) {
      setShowEmoji(false)
      if (target.query !== memberQuery) {setMembers([]); setHasMoreMembers(false); setMembersBusy(true)}
      setMemberQuery(target.query); setActiveMember(0)
    }
  }
  const changeBody = (value: string, start: number, end: number) => {
    const tokens = editMentions(body, value, inlineMentions)
    setBody(value); setInlineMentions(tokens); setSlashDismissed(false); setActiveSlash(0); updateMentionQuery(value, start, end, tokens)
  }
  const insertText = (text: string) => {
    const {start, end} = textarea.current ? {start: textarea.current.selectionStart, end: textarea.current.selectionEnd} : selection.current
    const value = body.slice(0, start) + text + body.slice(end)
    if (value.length > 4000) {setError(t('消息不能超过 4000 个字符。', 'Message cannot exceed 4,000 characters.')); return}
    const tokens = replaceMentionRange(inlineMentions, start, end, text.length)
    setBody(value); setInlineMentions(tokens); updateMentionQuery(value, start + text.length, start + text.length, tokens)
    requestAnimationFrame(() => {textarea.current?.focus(); textarea.current?.setSelectionRange(start + text.length, start + text.length)})
  }
  const canMentionAll = !memberQuery || ['所有人', 'all', 'everyone'].some(value => value.includes(memberQuery.toLocaleLowerCase()))
  const memberOptions: Pick<Member, 'wxId' | 'name' | 'displayName' | 'hasAvatar'>[] = [
    ...(canMentionAll ? [{wxId: 'notify@all', name: '所有人', displayName: t('所有人', 'All'), hasAvatar: false}] : []), ...members,
  ]
  const chooseMember = (member: Pick<Member, 'wxId' | 'name' | 'displayName'>) => {
    if (!mentionTarget || locked || !online || quote || hasFiles) return
    const ids = new Set([...selected.map(item => item.wxId), ...inlineMentions.map(item => item.wxId)].filter(id => id !== 'notify@all'))
    if (member.wxId !== 'notify@all' && !ids.has(member.wxId) && ids.size >= 20) {setMemberError(t('每条消息最多 @ 20 位成员。', 'At most 20 mentions per message.')); return}
    const result = insertMention(body, mentionTarget, member, inlineMentions)
    if (result.body.length > 4000) {setMemberError(t('消息不能超过 4000 个字符。', 'Message cannot exceed 4,000 characters.')); return}
    setBody(result.body); setInlineMentions(result.mentions); setShowMembers(false); setMentionTarget(null)
    selection.current = {start: result.caret, end: result.caret}
    requestAnimationFrame(() => {textarea.current?.focus(); textarea.current?.setSelectionRange(result.caret, result.caret)})
  }

  const closeSlashDock = useCallback(() => {
    slashAbortRef.current?.abort()
    slashAbortRef.current = null
    if (qrUrlRef.current) {URL.revokeObjectURL(qrUrlRef.current); qrUrlRef.current = ''}
    setSlashDock(null)
  }, [])

  const runAiReply = useCallback(async (
    prompt: string,
    limit?: number,
    options?: {mode?: AiRunMode; focusMessage?: ChatMessage | null},
  ) => {
    slashAbortRef.current?.abort()
    const controller = new AbortController()
    slashAbortRef.current = controller
    const requestedMode = options?.mode ?? 'auto'
    const focusMessage = options?.focusMessage ?? null
    const guessedMode: 'reply' | 'analyze' = requestedMode === 'analyze'
      ? 'analyze'
      : requestedMode === 'reply'
        ? 'reply'
        : (/总结|概括|提炼|分析|翻译|解释|图里|截图|文档|文件|什么意思|帮我看|summar|explain|translat|analy/i.test(prompt) ? 'analyze' : 'reply')
    const label = [
      '/ai',
      limit ? `-n ${limit}` : '',
      prompt.trim(),
    ].filter(Boolean).join(' ')
    setSlashDock({
      kind: 'ai-reply',
      command: label,
      loading: true,
      mode: guessedMode,
      prompt: prompt.trim(),
      limit,
      focusMessage,
      suggestions: [],
      rawText: '',
    })
    try {
      const res = await messagesApi.aiReply(token, contact.wxId, prompt.trim(), limit, controller.signal, {
        mode: requestedMode,
        focusMessageId: focusMessage?.id,
      })
      if (!mounted.current || controller.signal.aborted) return
      const resolvedMode: 'reply' | 'analyze' = res.mode === 'analyze' ? 'analyze' : 'reply'
      const list = (res.suggestions && res.suggestions.length ? res.suggestions : (res.suggestion ? [res.suggestion] : []))
        .map(s => s.trim())
        .filter(Boolean)
      setSlashDock({
        kind: 'ai-reply',
        command: label,
        loading: false,
        mode: resolvedMode,
        prompt: prompt.trim(),
        limit,
        focusMessage,
        suggestions: list,
        rawText: res.suggestion || '',
        model: res.model,
        contextLimit: res.contextLimit,
        historyCount: res.historyCount,
        supportsVision: res.supportsVision,
        visionUsed: res.visionUsed,
        imageCount: res.imageCount,
        docCount: res.docCount,
      })
    } catch (e) {
      if (controller.signal.aborted || !mounted.current) return
      onAuthError(e)
      const errorCode = e instanceof ApiError ? e.code : undefined
      setSlashDock({
        kind: 'ai-reply',
        command: label,
        loading: false,
        mode: guessedMode,
        prompt: prompt.trim(),
        limit,
        focusMessage,
        suggestions: [],
        rawText: '',
        error: messageError(e),
        errorCode,
      })
    } finally {
      if (slashAbortRef.current === controller) slashAbortRef.current = null
    }
  }, [token, contact.wxId, onAuthError])

  const lastMentionReqId = useRef(0)
  useEffect(() => {
    if (!mentionRequest || mentionRequest.id === lastMentionReqId.current) return
    lastMentionReqId.current = mentionRequest.id
    if (busy || pending || Boolean(draft.inFlight) || !online) return
    const member = mentionRequest.member
    const ids = new Set([...selected.map(item => item.wxId), ...inlineMentions.map(item => item.wxId)].filter(id => id !== 'notify@all'))
    if (member.wxId !== 'notify@all' && !ids.has(member.wxId) && ids.size >= 20) return
    const caret = Math.min(body.length, Math.max(0, selection.current.end ?? body.length))
    const result = insertMention(body, {start: caret, end: caret, query: ''}, member, inlineMentions)
    if (result.body.length > 4000) return
    setBody(result.body)
    setInlineMentions(result.mentions)
    setShowMembers(false)
    setMentionTarget(null)
    selection.current = {start: result.caret, end: result.caret}
    requestAnimationFrame(() => {
      textarea.current?.focus()
      textarea.current?.setSelectionRange(result.caret, result.caret)
    })
  }, [mentionRequest, busy, pending, draft.inFlight, online, body, selected, inlineMentions])

  const lastFocusAiId = useRef(0)
  useEffect(() => {
    if (!focusAiRequest || focusAiRequest.id === lastFocusAiId.current) return
    lastFocusAiId.current = focusAiRequest.id
    const target = focusAiRequest.message
    const isRichOrMedia = ['image', 'file', 'link', 'official_account', 'article', 'chat_histroy', 'video_account', 'video_channel'].includes(target.type)
    const defaultPrompt = target.type === 'image'
      ? t('请结合上下文分析这张图片的内容并提炼重点', 'Analyze this image in context and summarize the key points')
      : target.type === 'file'
        ? t('请总结这份文档的核心内容与要点', 'Summarize the core content and key points of this document')
        : isRichOrMedia
          ? t('请结合上下文简明概括这条消息的核心内容', 'Concisely summarize this message in context')
          : t('请针对这条重点消息，结合上下文给出 3 条自然可直接发送的回复建议', 'Give 3 natural, ready-to-send replies to this message based on context')
    void runAiReply(defaultPrompt, undefined, {
      mode: isRichOrMedia ? 'analyze' : 'reply',
      focusMessage: target,
    })
  }, [focusAiRequest, runAiReply, t])

  const executeSlashCommand = useCallback(async (parsed: ParsedSlashCommand) => {
    const {spec, arg} = parsed
    const cmdText = arg ? `/${spec.name} ${arg}` : `/${spec.name}`
    setShowEmoji(false); setShowMembers(false); setMentionTarget(null); setSlashDismissed(true)

    if (spec.groupOnly && contact.kind !== 'group') {
      setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: t('/{name} 仅支持在微信群聊中使用', '/{name} is only available in group chats', {name: spec.name})})
      return
    }
    if (spec.requiresOnline && !online) {
      setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: offlineReason || t('微信未连接，暂时无法执行此指令', 'WeChat is offline; cannot run this command')})
      return
    }

    slashAbortRef.current?.abort()
    const controller = new AbortController()
    slashAbortRef.current = controller

    switch (spec.name) {
      case 'help': {
        setSlashDock({kind: 'help', command: '/help'})
        return
      }
      case 'moments': {
        const wantAll = /^all$/i.test(arg.trim())
        setMomentsScope(wantAll ? 'all' : 'contact')
        setMomentsOpen(true)
        return
      }
      case 'status': {
        setSlashDock({kind: 'status', command: '/status', loading: true})
        try {
          const [wechat, telegram, ai] = await Promise.all([
            messagesApi.wechatAuthStatus(token, controller.signal).catch(() => null),
            messagesApi.telegramAuthStatus(token, controller.signal).catch(() => null),
            messagesApi.aiStatus(token, controller.signal).catch(() => null),
          ])
          if (!mounted.current || controller.signal.aborted) return
          setSlashDock({kind: 'status', command: '/status', loading: false, wechat, telegram, ai})
        } catch (e) {
          if (!mounted.current || controller.signal.aborted) return
          onAuthError(e)
          setSlashDock({kind: 'status', command: '/status', loading: false, error: messageError(e)})
        }
        return
      }
      case 'qrcode': {
        setSlashDock({kind: 'qrcode', command: '/qrcode', loading: true})
        try {
          const blob = await messagesApi.blob(token, '/api/wechat/qrcode', controller.signal)
          if (!mounted.current || controller.signal.aborted) return
          if (qrUrlRef.current) URL.revokeObjectURL(qrUrlRef.current)
          const url = URL.createObjectURL(blob)
          qrUrlRef.current = url
          setSlashDock({kind: 'qrcode', command: '/qrcode', loading: false, imageUrl: url})
        } catch (e) {
          if (!mounted.current || controller.signal.aborted) return
          onAuthError(e)
          setSlashDock({kind: 'qrcode', command: '/qrcode', loading: false, error: messageError(e)})
        }
        return
      }
      case 'ai': {
        const aiArg = parseAiCommandArgs(arg)
        if (aiArg.kind === 'help') {
          setSlashDock({
            kind: 'notice',
            command: '/ai help',
            tone: 'info',
            title: t('/ai 指令用法', '/ai Usage'),
            detail: t('/ai（默认建议） · /ai 委婉拒绝 · /ai -n 30 总结要点 · /ai status · /ai context 30', '/ai (suggestions) · /ai polite decline · /ai -n 30 summarize · /ai status · /ai context 30'),
          })
          return
        }
        if (aiArg.kind === 'error') {
          setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: aiArg.message})
          return
        }
        if (aiArg.kind === 'status') {
          setSlashDock({kind: 'status', command: '/ai status', loading: true})
          try {
            const [wechat, telegram, ai] = await Promise.all([
              messagesApi.wechatAuthStatus(token, controller.signal).catch(() => null),
              messagesApi.telegramAuthStatus(token, controller.signal).catch(() => null),
              messagesApi.aiStatus(token, controller.signal),
            ])
            if (!mounted.current || controller.signal.aborted) return
            setSlashDock({kind: 'status', command: '/ai status', loading: false, wechat, telegram, ai})
          } catch (e) {
            if (!mounted.current || controller.signal.aborted) return
            onAuthError(e)
            setSlashDock({kind: 'status', command: '/ai status', loading: false, error: messageError(e)})
          }
          return
        }
        if (aiArg.kind === 'context') {
          setSlashDock({kind: 'notice', command: cmdText, loading: true, tone: 'info', title: t('正在保存 AI 上下文条数为 {n}…', 'Saving AI context limit to {n}…', {n: aiArg.limit})})
          try {
            const res = await messagesApi.aiSetContext(token, aiArg.limit)
            if (!mounted.current) return
            setSlashDock({kind: 'notice', command: cmdText, tone: 'success', title: t('已保存 AI 默认上下文条数为 {n} 条', 'Saved default AI context limit: {n} messages', {n: res.contextLimit})})
          } catch (e) {
            if (!mounted.current) return
            onAuthError(e)
            setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: messageError(e)})
          }
          return
        }
        void runAiReply(aiArg.prompt, aiArg.limit)
        return
      }
      case 'remark': {
        if (!arg) {
          setSlashDock({kind: 'notice', command: '/remark', tone: 'error', title: t('用法：/remark <新备注>（传 - 可清空备注）', 'Usage: /remark <new-remark> (pass - to clear)')})
          return
        }
        const value = arg === '-' ? '' : arg
        setSlashDock({kind: 'notice', command: cmdText, loading: true, tone: 'info', title: t('正在更新备注…', 'Updating remark…')})
        try {
          await messagesApi.setRemark(token, contact.wxId, value)
          if (!mounted.current) return
          if (value) onContactRenamed?.(contact.wxId, value)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'success', title: value ? t('备注已更新为「{v}」', 'Remark updated to "{v}"', {v: value}) : t('备注已清空', 'Remark cleared')})
        } catch (e) {
          if (!mounted.current) return
          onAuthError(e)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: messageError(e)})
        }
        return
      }
      case 'nick': {
        if (!arg) {
          setSlashDock({kind: 'notice', command: '/nick', tone: 'error', title: t('用法：/nick <我在本群的昵称>', 'Usage: /nick <your-group-nickname>')})
          return
        }
        const value = arg === '-' ? '' : arg
        setSlashDock({kind: 'notice', command: cmdText, loading: true, tone: 'info', title: t('正在修改群内昵称…', 'Updating group nickname…')})
        try {
          await messagesApi.setGroupNickname(token, contact.wxId, value)
          if (!mounted.current) return
          setSlashDock({kind: 'notice', command: cmdText, tone: 'success', title: value ? t('我在本群的昵称已更新为「{v}」', 'Group nickname updated to "{v}"', {v: value}) : t('群内昵称已清空', 'Group nickname cleared')})
        } catch (e) {
          if (!mounted.current) return
          onAuthError(e)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: messageError(e)})
        }
        return
      }
      case 'rename': {
        if (!arg) {
          setSlashDock({kind: 'notice', command: '/rename', tone: 'error', title: t('用法：/rename <新群名称>', 'Usage: /rename <new-group-name>')})
          return
        }
        setSlashDock({kind: 'notice', command: cmdText, loading: true, tone: 'info', title: t('正在修改群名称…', 'Renaming group…')})
        try {
          const res = await messagesApi.renameGroup(token, contact.wxId, arg)
          if (!mounted.current) return
          onContactRenamed?.(contact.wxId, res.name)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'success', title: t('群名称已修改为「{name}」', 'Group renamed to "{name}"', {name: res.name})})
        } catch (e) {
          if (!mounted.current) return
          onAuthError(e)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: messageError(e)})
        }
        return
      }
      case 'announce': {
        if (!arg) {
          setSlashDock({kind: 'notice', command: '/announce', tone: 'error', title: t('用法：/announce <群公告内容>（传 - 可清空）', 'Usage: /announce <text> (pass - to clear)')})
          return
        }
        setSlashDock({kind: 'notice', command: cmdText, loading: true, tone: 'info', title: t('正在发布群公告…', 'Publishing group announcement…')})
        try {
          const res = await messagesApi.setGroupAnnouncement(token, contact.wxId, arg)
          if (!mounted.current) return
          setSlashDock({kind: 'notice', command: cmdText, tone: 'success', title: res.announcement ? t('群公告已发布', 'Announcement published') : t('群公告已清空', 'Announcement cleared'), detail: res.announcement || undefined})
        } catch (e) {
          if (!mounted.current) return
          onAuthError(e)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: messageError(e)})
        }
        return
      }
      case 'solitaire': {
        const parsedSol = parseSolitaireArgs(arg)
        if (!parsedSol) {
          setSlashDock({kind: 'notice', command: '/solitaire', tone: 'error', title: t('用法：/solitaire 标题 | 首条内容 [| 尾注]', 'Usage: /solitaire title | first entry [| footer]')})
          return
        }
        setSlashDock({kind: 'notice', command: cmdText, loading: true, tone: 'info', title: t('正在发起微信群接龙…', 'Starting group solitaire…')})
        try {
          const res = await messagesApi.createSolitaire(token, contact.wxId, parsedSol.title, parsedSol.first, parsedSol.tail)
          if (!mounted.current) return
          setSlashDock({
            kind: 'notice',
            command: cmdText,
            tone: res.outcome === 'joined' ? 'success' : 'info',
            title: res.outcome === 'joined' ? t('已发起接龙「{title}」', 'Started solitaire "{title}"', {title: res.title || parsedSol.title}) : t('已提交接龙请求，请在微信确认', 'Solitaire submitted; please check WeChat'),
          })
        } catch (e) {
          if (!mounted.current) return
          onAuthError(e)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: messageError(e)})
        }
        return
      }
      case 'location': {
        const loc = parseLocationArgs(arg)
        if (!loc) {
          setSlashDock({kind: 'notice', command: '/location', tone: 'error', title: t('用法：/location <纬度> <经度> [名称] [地址]', 'Usage: /location <lat> <lng> [name] [address]'), detail: t('例如：/location 22.5431 114.0579 市民中心 深圳市福田区', 'Example: /location 22.5431 114.0579 Civic Center Futian District')})
          return
        }
        setSlashDock({kind: 'notice', command: cmdText, loading: true, tone: 'info', title: t('正在发送位置卡片…', 'Sending location card…')})
        try {
          const res = await messagesApi.sendLocation(token, contact.wxId, loc.latitude, loc.longitude, loc.title, loc.address)
          if (!mounted.current) return
          if (res.message) onSent(res.message)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'success', title: t('位置已发送（{loc}）', 'Location sent ({loc})', {loc: loc.title || `${loc.latitude.toFixed(4)}, ${loc.longitude.toFixed(4)}`})})
        } catch (e) {
          if (!mounted.current) return
          onAuthError(e)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: messageError(e)})
        }
        return
      }
    }
  }, [contact.kind, contact.wxId, online, offlineReason, token, onAuthError, onContactRenamed, onSent, runAiReply, t])

  const chooseSlashCommand = useCallback((spec: SlashCommandSpec) => {
    setSlashDismissed(true)
    if (spec.instant) {
      setBody('')
      setInlineMentions([])
      void executeSlashCommand({spec, rawName: `/${spec.name}`, arg: ''})
      return
    }
    const next = `/${spec.name} `
    setBody(next)
    setInlineMentions([])
    selection.current = {start: next.length, end: next.length}
    requestAnimationFrame(() => {
      textarea.current?.focus()
      textarea.current?.setSelectionRange(next.length, next.length)
    })
  }, [executeSlashCommand])

  const sendDirectText = useCallback(async (text: string) => {
    const trimmed = text.trim()
    if (!trimmed || busyRef.current || draft.inFlight || !online) return
    busyRef.current = true; draft.inFlight = true; setBusy(true); setError('')
    const optimistic = createOptimisticTextMessage(contact.wxId, trimmed, null)
    onSending?.(optimistic)
    try {
      const row = await messagesApi.send(token, {
        wxId: contact.wxId,
        body: trimmed,
        requestId: createRequestId(),
      })
      onSent(row, optimistic.id)
      if (mounted.current) closeSlashDock()
    } catch (e) {
      onSendFailed?.(optimistic.id)
      onAuthError(e)
      if (mounted.current) setError(messageError(e))
    } finally {
      busyRef.current = false; draft.inFlight = false
      if (mounted.current) setBusy(false)
    }
  }, [draft, online, token, contact.wxId, onSending, onSent, onSendFailed, onAuthError, closeSlashDock])

  const bodyRef = useRef(body)
  bodyRef.current = body

  const submit = async () => {
    if (!busyRef.current && !draft.inFlight && !attempt.current && !hasFiles && !quote) {
      const slash = parseSlashCommand(body)
      if (slash) {
        textarea.current?.clear()
        setBody('')
        setInlineMentions([])
        selection.current = {start: 0, end: 0}
        void executeSlashCommand(slash)
        return
      }
    }
    if (busyRef.current || draft.inFlight || !online || (!attempt.current && !body.trim() && !hasFiles)) return
    busyRef.current = true; draft.inFlight = true; draft.error = ''; setBusy(true); setError('')
    setFocusAfterSend(false)
    const sentBody = body
    const sentQuote = quote
    const sentSelected = selected
    const sentAll = all
    const sentInlineMentions = inlineMentions
    const totalFiles = files.length
    const hasTextPart = Boolean(sentBody.trim())
    // For pure-text sends, clear the editor DOM and push an optimistic message synchronously
    // BEFORE awaiting the network request so the user sees it immediately and scrolls down.
    const optimisticTextSend = !attempt.current && totalFiles === 0 && hasTextPart
    const optimisticContent = optimisticTextSend
      ? composerMentions(sentBody, sentSelected, sentAll, sentInlineMentions)
      : null
    let optimisticTempId: number | undefined
    if (optimisticTextSend && optimisticContent) {
      const optimisticRow = createOptimisticTextMessage(contact.wxId, optimisticContent.body, sentQuote)
      optimisticTempId = optimisticRow.id
      onSending?.(optimisticRow)
      textarea.current?.clear()
      selection.current = {start: 0, end: 0}
      Object.assign(draft, {body: '', quote: null, selected: [], all: false, inlineMentions: []})
      setBody(''); setSelected([]); setAll(false); setInlineMentions([])
      setShowMembers(false); setMentionTarget(null); setShowEmoji(false); onClearQuote()
    }
    const setOneFile = (idx: number, next: FileUploadState) => {
      if (!mounted.current) return
      setFileProgress(prev => ({...prev, [idx]: next}))
    }
    let activeFileIdx = -1
    if (totalFiles > 0) {
      const initial: Record<number, FileUploadState> = {}
      const alreadyUploaded = Boolean(attempt.current)
      files.forEach((f, idx) => {
        initial[idx] = {
          phase: alreadyUploaded ? 'uploaded' : 'queued',
          loaded: alreadyUploaded ? f.size : 0,
          total: f.size,
          percent: alreadyUploaded ? 100 : 0,
        }
      })
      setFileProgress(initial)
      setSendSummary(alreadyUploaded ? t('准备重试发送…', 'Preparing retry…') : totalFiles > 1 ? t('准备上传 {n} 个文件…', 'Preparing {n} files…', {n: totalFiles}) : t('准备上传文件…', 'Preparing file…'))
    } else {
      setFileProgress({})
      setSendSummary('')
    }
    try {
      if (!attempt.current) {
        const id = createRequestId()
        const parts: SendMessage[] = []
        const content = optimisticContent || composerMentions(sentBody, sentSelected, sentAll, sentInlineMentions)
        if (hasTextPart) parts.push({wxId: contact.wxId, body: content.body, requestId: `${id}-text`,
          ...(sentQuote ? {replyToId: sentQuote.id} : {}),
          ...(content.mentions ? {mentions: content.mentions} : {}),
        })
        const sendAsVoice = files.length === 1 && isAudioFile(files[0]) && voice
        for (let idx = 0; idx < files.length; idx++) {
          activeFileIdx = idx
          const currentFile = files[idx]
          const fileTag = totalFiles > 1 ? ` (${idx + 1}/${totalFiles})` : ''
          setOneFile(idx, {phase: 'uploading', loaded: 0, total: currentFile.size, percent: 0})
          if (mounted.current) setSendSummary(t('上传中{tag} · 0%', 'Uploading{tag} · 0%', {tag: fileTag}))
          const attachment = await messagesApi.upload(token, currentFile, sendAsVoice, {
            onProgress: p => {
              const total = p.total ?? currentFile.size
              const finishedUpload = total > 0 && p.loaded >= total
              setOneFile(idx, {
                phase: finishedUpload ? 'processing' : 'uploading',
                loaded: p.loaded,
                total,
                percent: p.percent,
              })
              if (mounted.current) {
                setSendSummary(finishedUpload
                  ? t('服务端处理中{tag}…', 'Processing on server{tag}…', {tag: fileTag})
                  : t('上传中{tag} · {pct}%', 'Uploading{tag} · {pct}%', {tag: fileTag, pct: p.percent ?? 0}))
              }
            },
          })
          setOneFile(idx, {phase: 'uploaded', loaded: currentFile.size, total: currentFile.size, percent: 100})
          parts.push({
            wxId: contact.wxId,
            body: '',
            attachmentId: attachment.id,
            requestId: files.length === 1 ? `${id}-file` : `${id}-file-${idx}`,
          })
        }
        attempt.current = {parts, next: 0}
        draft.attempt = attempt.current
      }
      const current = attempt.current
      const textOffset = current.parts.some(p => !p.attachmentId) ? 1 : 0
      while (current.next < current.parts.length) {
        const part = current.parts[current.next]
        const fileIdx = part.attachmentId ? current.next - textOffset : -1
        activeFileIdx = fileIdx
        if (fileIdx >= 0 && fileIdx < totalFiles) {
          const f = files[fileIdx]
          const fileTag = totalFiles > 1 ? ` (${fileIdx + 1}/${totalFiles})` : ''
          setOneFile(fileIdx, {phase: 'sending', loaded: f.size, total: f.size, percent: 100})
          if (mounted.current) setSendSummary(t('正在发送到微信{tag}…', 'Sending to WeChat{tag}…', {tag: fileTag}))
        } else if (totalFiles > 0 && mounted.current) {
          setSendSummary(t('正在发送文字…', 'Sending text…'))
        }
        const row = await messagesApi.send(token, part)
        if (fileIdx >= 0 && fileIdx < totalFiles) {
          const f = files[fileIdx]
          setOneFile(fileIdx, {phase: 'done', loaded: f.size, total: f.size, percent: 100})
        }
        current.next++
        const replaceId = !part.attachmentId ? optimisticTempId : undefined
        if (replaceId !== undefined) optimisticTempId = undefined
        onSent(row, replaceId)
      }
      attempt.current = null
      if (optimisticTextSend) {
        Object.assign(draft, {files: [], voice: false, attempt: null, error: ''})
      } else {
        Object.assign(draft, {body: '', quote: null, files: [], voice: false, selected: [], all: false, inlineMentions: [], attempt: null, error: ''})
      }
      if (!mounted.current) return
      setFileProgress({}); setSendSummary('')
      if (slashDock?.kind === 'ai-reply') closeSlashDock()
      if (optimisticTextSend) {
        setPending(false)
      } else {
        textarea.current?.clear()
        selection.current = {start: 0, end: 0}
        setFocusAfterSend(true)
        setPending(false); setBody(''); setFiles([]); setVoice(false); setSelected([]); setAll(false); setInlineMentions([]); setShowMembers(false); setMentionTarget(null); setShowEmoji(false); onClearQuote()
      }
    } catch (e) {
      if (optimisticTempId !== undefined) {
        onSendFailed?.(optimisticTempId)
        optimisticTempId = undefined
      }
      const text = messageError(e)
      draft.error = text
      onAuthError(e)
      if (mounted.current) {
        if (optimisticTextSend && !bodyRef.current.trim()) {
          setBody(sentBody)
          setInlineMentions(sentInlineMentions)
          setSelected(sentSelected)
          setAll(sentAll)
          Object.assign(draft, {body: sentBody, inlineMentions: sentInlineMentions, selected: sentSelected, all: sentAll})
        }
        if (activeFileIdx >= 0 && activeFileIdx < totalFiles) {
          const f = files[activeFileIdx]
          setOneFile(activeFileIdx, {phase: 'error', loaded: 0, total: f.size, percent: null})
        }
        setError(text); setPending(Boolean(attempt.current)); setSendSummary('')
      }
    } finally {busyRef.current = false; draft.inFlight = false; if (mounted.current) {setBusy(false); setSendSummary('')}}
  }

  const [, update] = useState(0)
  useEffect(() => {
    // A send started before switching conversations can finish while this form is remounted.
    if (!draft.inFlight || busyRef.current) return
    const timer = window.setInterval(() => {
      if (draft.inFlight) return
      attempt.current = draft.attempt
      setPending(Boolean(draft.attempt)); setBody(draft.body || ''); setFiles(draft.files || [])
      setSelected(draft.selected || []); setAll(draft.all || false); setVoice(draft.voice || false)
      setInlineMentions(draft.inlineMentions || []); setError(draft.error || '')
      if (!draft.quote) onClearQuote()
      update(value => value + 1); window.clearInterval(timer)
    }, 200)
    return () => window.clearInterval(timer)
  }, [draft, onClearQuote])
  const locked = busy || pending || Boolean(draft.inFlight)
  useLayoutEffect(() => {
    if (locked || !focusAfterSend) return
    setFocusAfterSend(false)
    const editor = textarea.current, element = editor?.element
    if (!editor || !element?.isConnected || !element.getClientRects().length || document.visibilityState === 'hidden') return
    if (composing.current || editor.isComposing) return
    const active = document.activeElement
    if (active && active !== document.body && !composer.current?.contains(active)) return
    editor.focus()
    if (!element.textContent) editor.setSelectionRange(0, 0)
  }, [locked, focusAfterSend])
  useEffect(() => {
    if (locked || !online || quote || hasFiles) {setShowMembers(false); setMentionTarget(null)}
    if (locked) setShowEmoji(false)
  }, [locked, online, quote, hasFiles])
  const addFiles = useCallback((incoming: Iterable<File>) => {
    const candidates = Array.from(incoming).filter(Boolean)
    if (!candidates.length) return
    if (locked) return
    if (!online) {setError(offlineReason || t('微信未连接，暂时无法添加文件。', 'WeChat is offline; cannot attach files.')); return}
    if (quote || all || selected.length || inlineMentions.length) {setError(t('引用或 @ 消息仅支持文字，请先取消。', 'Quoted replies and mentions support text only. Clear them first.')); return}
    const valid: File[] = []
    let skippedSize = 0
    for (const candidate of candidates) {
      if (!candidate.size || candidate.size > MAX_FILE_BYTES) {
        skippedSize++
        continue
      }
      valid.push(candidate)
    }
    if (!valid.length) {
      setError(t('请选择 0～50 MB 的非空文件。', 'Please select non-empty files up to 50 MB.'))
      return
    }
    let truncated = false
    setFiles(prev => {
      const next = [...prev]
      for (const item of valid) {
        if (next.length >= MAX_FILES_PER_BATCH) {
          truncated = true
          break
        }
        next.push(item)
      }
      if (next.length !== 1 || !isAudioFile(next[0])) setVoice(false)
      return next
    })
    const notes: string[] = []
    if (skippedSize > 0) notes.push(t('已跳过 {n} 个空文件或超过 50 MB 的文件', 'Skipped {n} empty or >50 MB files', {n: skippedSize}))
    if (truncated) notes.push(t('单次最多添加 {max} 个文件', 'Up to {max} files per batch', {max: MAX_FILES_PER_BATCH}))
    setError(notes.length ? `${notes.join(t('；', '; '))}${t('。', '.')}` : '')
    requestAnimationFrame(() => textarea.current?.focus())
  }, [locked, online, offlineReason, quote, all, selected.length, inlineMentions.length, t])

  const lastDropId = useRef(0)
  useEffect(() => {
    if (!droppedBatch || droppedBatch.id === lastDropId.current) return
    lastDropId.current = droppedBatch.id
    addFiles(droppedBatch.files)
  }, [droppedBatch, addFiles])

  const slashOptions = useMemo(() => {
    if (locked || hasFiles || quote || slashDismissed) return null
    const matched = matchSlashCommands(body, contact.kind === 'group')
    return matched && matched.length > 0 ? matched : null
  }, [body, contact.kind, locked, hasFiles, quote, slashDismissed])
  const showSlashMenu = Boolean(slashOptions?.length)
  const parsedDraftSlash = useMemo(() => {
    if (hasFiles || quote || attempt.current) return null
    return parseSlashCommand(body)
  }, [body, hasFiles, quote])

  const canSendNow = !locked && online && (Boolean(body.trim()) || hasFiles)
  const attachDisabled = locked || !online || Boolean(quote) || all || selected.length > 0 || inlineMentions.length > 0
  const slashDisabled = locked || Boolean(quote) || hasFiles
  const mentionDisabled = locked || !online || Boolean(quote) || hasFiles

  const handleEditorKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.nativeEvent.isComposing || composing.current || e.keyCode === 229) return
    if (showSlashMenu && slashOptions) {
      if (e.key === 'Escape') {e.preventDefault(); setSlashDismissed(true); return}
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault()
        setActiveSlash(value => (value + (e.key === 'ArrowDown' ? 1 : slashOptions.length - 1)) % slashOptions.length)
        return
      }
      if (e.key === 'Tab') {
        e.preventDefault()
        const picked = slashOptions[activeSlash] || slashOptions[0]
        if (picked) chooseSlashCommand(picked)
        return
      }
      if (e.key === 'Enter' && !e.shiftKey) {
        e.preventDefault()
        const exact = parseSlashCommand(body)
        if (exact) {
          textarea.current?.clear()
          setBody(''); setInlineMentions([]); setSlashDismissed(true)
          void executeSlashCommand(exact)
        } else {
          const picked = slashOptions[activeSlash] || slashOptions[0]
          if (picked) chooseSlashCommand(picked)
        }
        return
      }
    }
    if (showMembers) {
      if (e.key === 'Escape') {e.preventDefault(); closeMembers(); return}
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {e.preventDefault(); setActiveMember(value => memberOptions.length ? (value + (e.key === 'ArrowDown' ? 1 : memberOptions.length - 1)) % memberOptions.length : 0); return}
      if (e.key === 'Enter' || e.key === 'Tab') {
        if (e.key === 'Tab' && !memberOptions[activeMember]) {closeMembers(); return}
        e.preventDefault(); if (memberOptions[activeMember]) chooseMember(memberOptions[activeMember]); return
      }
    }
    if (e.key === 'Escape' && showEmoji) {e.preventDefault(); setShowEmoji(false); return}
    if (e.key === 'Enter') {
      if (e.shiftKey || e.ctrlKey || e.metaKey || e.altKey) {
        e.preventDefault()
        insertText('\n')
        return
      }
      e.preventDefault()
      void submit()
    }
  }

  const triggerSlashMenu = () => {
    setShowEmoji(false); closeMembers()
    setBody('/'); setInlineMentions([]); setSlashDismissed(false); setActiveSlash(0)
    requestAnimationFrame(() => {textarea.current?.focus(); textarea.current?.setSelectionRange(1, 1)})
  }

  const editorNode = (
    <MessageEditor
      ref={textarea}
      value={body}
      disabled={pending || !online || (busy && hasFiles)}
      group={contact.kind === 'group'}
      expanded={showMembers}
      fullHeight={halfScreen}
      controls={showMembers ? listId : undefined}
      activeDescendant={showMembers && memberOptions[activeMember] ? `${listId}-${activeMember}` : undefined}
      onChange={changeBody}
      onSelect={updateMentionQuery}
      onCompositionStart={() => {composing.current = true; setShowMembers(false)}}
      onCompositionEnd={() => {composing.current = false}}
      onPaste={e => {if (e.clipboardData.files.length && !locked) {e.preventDefault(); addFiles(e.clipboardData.files)}}}
      onKeyDown={handleEditorKeyDown}
    />
  )

  const sendSticker = useCallback(async (sticker: CachedSticker) => {
    if (!online || busyRef.current) return
    busyRef.current = true
    setBusy(true)
    setError('')
    const tempId = OPTIMISTIC_ID_BASE + (++optimisticSeq)
    const optimistic: ChatMessage = {
      id: tempId,
      wxId: contact.wxId,
      body: '',
      direction: 'outgoing',
      type: 'emoji',
      status: 'sending',
      timestamp: Math.floor(Date.now() / 1000),
      attachmentId: sticker.attachmentId,
      telegramStatus: 'none',
    }
    setShowEmoji(false)
    onSending?.(optimistic)
    try {
      const row = await messagesApi.sendSticker(token, {
        wxId: contact.wxId,
        md5: sticker.md5,
        requestId: createRequestId(),
      })
      onSent(row, tempId)
      if (mounted.current) setFocusAfterSend(true)
    } catch (e) {
      onSendFailed?.(tempId)
      if (mounted.current) setError(messageError(e))
      onAuthError(e)
    } finally {
      busyRef.current = false
      if (mounted.current) setBusy(false)
    }
  }, [online, contact.wxId, token, onSending, onSent, onSendFailed, onAuthError])

  const emojiAlign: 'left' | 'right' = composerStyle === 'bar' && !halfScreen ? 'right' : 'left'

  return <div ref={composer} className="wx-composer-shell relative shrink-0 bg-background px-3 pb-[max(0.75rem,env(safe-area-inset-bottom))] pt-1.5 md:px-5 md:pb-4">
    <MomentsDialog
      open={momentsOpen}
      onOpenChange={setMomentsOpen}
      token={token}
      contact={contact}
      initialScope={momentsScope}
      onAuthError={onAuthError}
    />

    {/* Pluggable composer inner container (holds popovers & banners so everything aligns in both full and centered layouts) */}
    <div className="wx-composer-inner relative flex w-full flex-col gap-2">
      {emojiPresence.mounted && (
        <EmojiPicker
          token={token}
          online={online}
          align={emojiAlign}
          phase={emojiPresence.phase}
          onClose={() => {setShowEmoji(false); textarea.current?.focus()}}
          onPick={text => {insertText(text); setShowEmoji(false)}}
          onSendSticker={sendSticker}
        />
      )}
      {showSlashMenu && slashOptions && (
        <div data-phase="enter" style={{transformOrigin: 'left bottom'}} className="wx-sheet-up wx-popover-surface absolute bottom-full left-2 z-20 mb-2 flex max-h-72 w-96 max-w-[calc(100%-1rem)] flex-col overflow-hidden rounded-[12px] border border-border bg-popover text-popover-foreground shadow-lg md:left-3" aria-label={t('快捷指令候选', 'Slash command suggestions')}>
          <header className="flex items-center justify-between gap-2 border-b border-border px-3 py-2">
            <span className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
              <Terminal className="size-3.5 text-primary" /> {t('快捷指令（无需 Telegram）', 'Slash Commands (No Telegram needed)')}
            </span>
            <Button variant="ghost" size="icon" className="size-6 rounded-[6px]" aria-label={t('关闭指令菜单', 'Close command menu')} onClick={() => setSlashDismissed(true)}>
              <X className="size-3.5" />
            </Button>
          </header>
          <div role="listbox" aria-label={t('快捷指令', 'Slash commands')} className="wx-scroll min-h-0 overflow-y-auto overscroll-contain p-1.5">
            {slashOptions.map((cmd, index) => (
              <button
                key={cmd.name}
                type="button"
                role="option"
                aria-selected={activeSlash === index}
                onPointerDown={event => event.preventDefault()}
                onMouseEnter={() => setActiveSlash(index)}
                onClick={() => chooseSlashCommand(cmd)}
                className={`flex w-full items-start justify-between gap-2 rounded-[6px] px-2.5 py-2 text-left outline-none transition-colors ${activeSlash === index ? 'bg-primary/12 text-foreground' : 'hover:bg-accent/70'}`}
              >
                <span className="min-w-0 flex-1">
                  <span className="flex items-center gap-1.5">
                    <code className="text-xs font-semibold text-primary">/{cmd.name}</code>
                    <span className="truncate text-[11px] text-muted-foreground/80">{slashCommandSyntax(cmd).replace(`/${cmd.name}`, '').trim()}</span>
                  </span>
                  <span className="mt-0.5 block truncate text-[11px] text-muted-foreground">{slashCommandDescription(cmd)}</span>
                </span>
                {cmd.instant && (
                  <span className="shrink-0 rounded-[4px] bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">{t('直达', 'Instant')}</span>
                )}
              </button>
            ))}
          </div>
          <p className="border-t border-border px-3 py-1.5 text-[11px] text-muted-foreground">{t('↑ ↓ 选择 · Enter / Tab 确认 · Esc 关闭', '↑ ↓ Select · Enter / Tab Confirm · Esc Close')}</p>
        </div>
      )}
      {showMembers && <div data-phase="enter" style={{transformOrigin: 'left bottom'}} className="wx-sheet-up wx-popover-surface absolute bottom-full left-2 z-20 mb-2 flex max-h-72 w-80 max-w-[calc(100%-1rem)] flex-col overflow-hidden rounded-[12px] border border-border bg-popover text-popover-foreground shadow-lg md:left-3" aria-label={t('群成员候选', 'Group member suggestions')}>
        <header className="flex items-center gap-2 border-b border-border px-3 py-2"><span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">{memberQuery ? t('搜索“{q}”', 'Searching "{q}"', {q: memberQuery}) : t('选择要 @ 的成员', 'Select member to mention')}</span><Button variant="ghost" size="icon" className="size-7 rounded-[6px]" aria-label={t('关闭成员候选', 'Close member list')} onClick={closeMembers}><X className="size-3.5" /></Button></header>
        <div id={listId} role="listbox" aria-label={t('群成员', 'Group members')} aria-busy={membersBusy} className="wx-scroll min-h-0 overflow-y-auto overscroll-contain p-1.5">
          {memberOptions.map((member, index) => <button key={member.wxId} id={`${listId}-${index}`} type="button" role="option" aria-selected={activeMember === index}
            onPointerDown={event => event.preventDefault()} onMouseEnter={() => setActiveMember(index)} onClick={() => chooseMember(member)}
            className={`flex w-full items-center gap-2.5 rounded-[6px] px-2.5 py-1.5 text-left outline-none transition-colors ${activeMember === index ? 'bg-primary/12 text-foreground' : 'hover:bg-accent/70'}`}>
            {member.wxId === 'notify@all' ? <span className="flex size-7 shrink-0 items-center justify-center rounded-full bg-primary/12 text-primary"><AtSign className="size-3.5" /></span>
              : <ContactAvatar token={token} wxId={member.wxId} name={member.displayName || member.name} available={member.hasAvatar} roomId={contact.wxId} className="size-7 rounded-full" />}
            <span className="min-w-0"><span className="block truncate text-sm">{member.wxId === 'notify@all' ? t('所有人', 'Everyone') : (member.displayName || member.name || member.wxId)}</span><span className="block truncate text-[11px] text-muted-foreground">{member.wxId === 'notify@all' ? t('提醒群内所有成员', 'Notify all group members') : member.wxId}</span></span>
          </button>)}
          {membersBusy && <div role="status" className="flex items-center gap-2 px-3 py-3 text-xs text-muted-foreground"><Spinner />{t('搜索成员中…', 'Searching members…')}</div>}
          {memberError && <span role="alert" className="block p-3 text-sm text-destructive">{memberError}</span>}
          {!membersBusy && !memberError && !memberOptions.length && <span className="block p-3 text-sm text-muted-foreground">{t('未找到群成员。', 'No group members found.')}</span>}
          <InfiniteScrollSentinel hasMore={hasMoreMembers} loading={membersBusy} onLoadMore={() => void moreMembers()} rootMargin="120px 0px" />
        </div>
        <p className="border-t border-border px-3 py-1.5 text-[11px] text-muted-foreground">{t('↑ ↓ 选择 · Enter 确认 · Esc 关闭', '↑ ↓ Select · Enter Confirm · Esc Close')}</p>
      </div>}

      {slashDock && (
        <div className="wx-composer-meta">
          <SlashCommandDock
            state={slashDock}
            isGroup={contact.kind === 'group'}
            online={online}
            onClose={closeSlashDock}
            onFillInput={text => {
              setBody(text)
              setInlineMentions([])
              setSlashDismissed(true)
              selection.current = {start: text.length, end: text.length}
              requestAnimationFrame(() => {
                textarea.current?.focus()
                textarea.current?.setSelectionRange(text.length, text.length)
              })
            }}
            onDirectSend={text => void sendDirectText(text)}
            onRunAi={(prompt, limit, opts) => void runAiReply(prompt, limit, opts)}
            onRunCommandSpec={chooseSlashCommand}
            onOpenSettings={onOpenSettings}
          />
        </div>
      )}

      {!online && <div className="wx-composer-meta"><Alert><AlertDescription>{offlineReason || t('微信未连接，暂时无法发送。', 'WeChat is offline. Unable to send right now.')}</AlertDescription></Alert></div>}

      {quotePresence.mounted && displayQuote && (
        <div className="wx-composer-meta wx-collapse" data-open={Boolean(quote) ? 'true' : 'false'}>
          <div className="wx-collapse-inner">
            <div className="flex min-w-0 max-w-full items-center justify-between gap-2 rounded-[10px] border border-border bg-[var(--cf-message-bg)] py-1.5 pl-3 pr-1.5 text-xs text-muted-foreground">
              <span className="min-w-0 truncate border-l-2 border-primary/60 pl-2">
                <span className="font-medium text-foreground/85">{displayQuote.senderDisplayName || displayQuote.senderName || t('引用', 'Quote')}{t('：', ': ')}</span>
                {displayQuote.body || `[${displayQuote.type}]`}
              </span>
              <Button variant="ghost" size="icon" className="size-6 shrink-0 rounded-full hover:bg-background" aria-label={t('取消引用', 'Clear quote')} disabled={locked} onClick={onClearQuote}><X className="size-3.5" /></Button>
            </div>
          </div>
        </div>
      )}

      {(all || selected.length > 0) && <div className="wx-composer-meta flex flex-wrap gap-1.5">
        {all ? <Button size="sm" variant="secondary" className="h-6 rounded-full px-2.5 text-xs" disabled={locked} onClick={() => setAll(false)}>{t('@所有人', '@Everyone')} <X className="size-3" /></Button>
          : selected.map(member => <Button key={member.wxId} size="sm" variant="secondary" className="h-6 rounded-full px-2.5 text-xs" disabled={locked} onClick={() => setSelected(rows => rows.filter(row => row.wxId !== member.wxId))}>@{member.displayName || member.name} <X className="size-3" /></Button>)}
      </div>}
      {hasFiles && <div className="wx-composer-meta flex flex-col gap-2">
        <div className="flex max-h-48 flex-col gap-1.5 overflow-y-auto pr-0.5">
          {files.map((item, idx) => {
            const st = fileProgress[idx]
            const attState = st
              ? (st.phase === 'error' ? 'error' : st.phase === 'done' ? 'done' : st.phase === 'uploading' ? 'uploading' : 'processing')
              : (busy ? 'uploading' : 'idle')
            return (
              <Attachment key={`${item.name}-${item.size}-${item.lastModified}-${idx}`} state={attState} className="w-full">
                <AttachmentMedia><DraftFileThumb file={item} /></AttachmentMedia>
                <AttachmentContent>
                  <AttachmentTitle>{item.name}</AttachmentTitle>
                  <AttachmentDescription className="tabular-nums">
                    {st ? fileUploadLabel(st) : formatTransferSize(item.size)}
                  </AttachmentDescription>
                  {st && st.phase !== 'error' && (
                    <Progress
                      className="mt-1.5"
                      value={st.phase === 'done' ? 100 : st.phase === 'queued' ? 0 : st.phase === 'uploaded' ? 100 : st.phase === 'uploading' ? st.percent : null}
                      indeterminate={st.phase === 'processing' || st.phase === 'sending'}
                      barClassName={st.phase === 'done' ? 'bg-success' : st.phase === 'uploaded' ? 'bg-primary/50' : undefined}
                      label={`${item.name} ${fileUploadLabel(st)}`}
                    />
                  )}
                </AttachmentContent>
                <AttachmentActions>
                  {st?.phase === 'done' ? (
                    <span className="inline-flex size-8 items-center justify-center text-success" aria-label={t('已发送', 'Sent')}><CheckCircle2 className="size-4" /></span>
                  ) : (
                    <Button variant="ghost" size="icon" aria-label={t('移除附件 {name}', 'Remove {name}', {name: item.name})} disabled={locked} onClick={() => {setFileProgress({}); setFiles(prev => {const next = prev.filter((_, i) => i !== idx); if (next.length !== 1 || !isAudioFile(next[0])) setVoice(false); return next})}}><X /></Button>
                  )}
                </AttachmentActions>
              </Attachment>
            )
          })}
        </div>
        {(files.length > 1 || (files.length === 1 && isAudioFile(files[0]))) && (
          <div className="flex flex-wrap items-center justify-between gap-2">
            {files.length === 1 && isAudioFile(files[0]) ? (
              <Field orientation="horizontal"><Switch id="send-as-voice" checked={voice} disabled={locked} onCheckedChange={setVoice} /><FieldLabel htmlFor="send-as-voice">{t('作为语音发送', 'Send as voice')}</FieldLabel></Field>
            ) : (
              <span className="text-xs text-muted-foreground">{t('已选择 {n} 个附件（最多 {max} 个）', '{n} attachments selected (max {max})', {n: files.length, max: MAX_FILES_PER_BATCH})}</span>
            )}
            {files.length > 1 && (
              <Button variant="ghost" size="sm" className="h-7 rounded-[6px] px-2 text-xs text-muted-foreground hover:text-foreground" disabled={locked} onClick={() => {setFileProgress({}); setFiles([]); setVoice(false)}}>
                {t('清空附件', 'Clear all')}
              </Button>
            )}
          </div>
        )}
      </div>}
      {error && <div className="wx-composer-meta"><Alert variant="destructive"><AlertDescription>{error}{pending && t(' 重试会使用同一请求，不会重新提交已受理的部分。', ' Retrying reuses the same request ID and will not duplicate accepted parts.')}</AlertDescription></Alert></div>}
      {pending && <div className="wx-composer-meta"><Button variant="outline" size="sm" className="self-start rounded-[6px]" disabled={busy} onClick={() => {void appConfirm({title: t('放弃重试', 'Abandon Retry'), description: t('部分消息可能已发送。放弃后再次发送可能重复，仍要放弃？', 'Some parts may already be sent. Abandoning and resending may cause duplicates. Abandon anyway?'), confirmText: t('确认放弃', 'Abandon'), variant: 'destructive'}).then(ok => {if (ok) {attempt.current = null; draft.attempt = null; setFileProgress({}); setPending(false); setError('')}})}}>{t('放弃重试', 'Abandon Retry')}</Button></div>}

      {parsedDraftSlash && !showSlashMenu && (
        <div className="wx-composer-meta wx-pop-in flex items-center justify-between gap-2 rounded-[6px] border border-primary/25 bg-primary/8 px-2.5 py-1 text-[11px] text-muted-foreground">
          <span className="min-w-0 truncate">
            <code className="mr-1.5 font-semibold text-primary">/{parsedDraftSlash.spec.name}</code>
            <span>{slashCommandSyntax(parsedDraftSlash.spec)}</span>
          </span>
          <span className="shrink-0 text-[10px] text-primary">{t('按 Enter 执行指令', 'Press Enter to run')}</span>
        </div>
      )}
      {((busy && sendSummary) || body.length > 3600) && (
        <div className="wx-composer-meta flex items-center justify-between gap-2 px-1">
          {busy && sendSummary ? (
            <span role="status" className="inline-flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground tabular-nums">
              <Spinner className="size-3 shrink-0" />
              <span className="truncate">{sendSummary}</span>
            </span>
          ) : <span />}
          {body.length > 3600 && <span className="shrink-0 text-xs tabular-nums text-muted-foreground">{body.length}/4000</span>}
        </div>
      )}

      <input ref={input} type="file" multiple className="hidden" aria-label={t('选择附件', 'Choose attachments')} onChange={e => {if (e.target.files?.length) addFiles(e.target.files); e.target.value = ''}} />

      {halfScreen ? (
        <div className="flex h-[46dvh] min-h-[240px] max-h-[520px] w-full flex-col overflow-hidden rounded-[20px] border border-foreground/20 bg-card transition-[border-color,box-shadow] focus-within:border-[var(--info)] focus-within:ring-2 focus-within:ring-[var(--info)]/25">
          <div className="flex min-h-0 flex-1 flex-col">
            {editorNode}
          </div>

          <div className="flex shrink-0 items-center justify-between gap-2 px-2 py-1.5">
            <div className="flex items-center gap-0.5">
              <Button variant="ghost" size="icon" className={cn('size-8 rounded-full text-foreground/80 hover:bg-muted hover:text-foreground', showEmoji && 'bg-primary/12 text-primary')} aria-label={t('微信表情', 'WeChat emoji')} title={t('微信表情', 'WeChat emoji')} aria-expanded={showEmoji} disabled={locked} onClick={() => {setShowEmoji(value => !value); closeMembers()}}>
                <Smile className="size-[18px]" />
              </Button>
              <Button variant="ghost" size="icon" className="size-8 rounded-full text-foreground/80 hover:bg-muted hover:text-foreground" aria-label={t('附件', 'Attach files')} title={t('发送文件或图片（支持拖拽/多选）', 'Attach files or images (drag & drop / multi-select)')} disabled={attachDisabled} onClick={() => input.current?.click()}>
                <Paperclip className="size-[17px]" />
              </Button>
              {contact.kind === 'group' && (
                <Button variant="ghost" size="icon" className="size-8 rounded-full text-foreground/80 hover:bg-muted hover:text-foreground" aria-label={t('提及群成员', 'Mention group member')} title={t('@ 群成员', '@ Mention')} disabled={mentionDisabled} onClick={() => {setShowEmoji(false); insertText('@')}}>
                  <AtSign className="size-[17px]" />
                </Button>
              )}
              <Button variant="ghost" size="icon" className="size-8 rounded-full text-foreground/80 hover:bg-muted hover:text-foreground" aria-label={t('快捷指令', 'Slash commands')} title={t('快捷指令（输入 / 也可呼出）', 'Slash commands (or type /)')} disabled={slashDisabled} onClick={triggerSlashMenu}>
                <Terminal className="size-[16px]" />
              </Button>
              <Button variant="ghost" size="icon" className="size-8 rounded-full text-foreground/80 hover:bg-muted hover:text-primary" aria-label={t('AI 回复建议', 'AI reply suggestions')} title={t('AI 回复建议（等同 /ai）', 'AI reply suggestions (/ai)')} disabled={locked} onClick={() => {setShowEmoji(false); closeMembers(); void runAiReply('', undefined)}}>
                <Sparkles className="size-[16px]" />
              </Button>
            </div>
            <div className="flex items-center gap-1">
              {busy && <Spinner className="mx-1.5 size-3.5 text-muted-foreground" />}
              <Button type="button" variant="ghost" size="icon" className="size-8 rounded-full text-foreground/80 hover:bg-muted hover:text-foreground" aria-label={t('收起输入框', 'Collapse editor')} title={t('收起', 'Collapse')} onClick={() => {setHalfScreen(false); requestAnimationFrame(() => textarea.current?.focus())}}>
                <Minimize2 className="size-[16px]" />
              </Button>
              <Button type="button" size="sm" className="h-8 rounded-full px-3.5 text-xs font-medium" disabled={!canSendNow} onClick={() => void submit()}>
                {t('发送', 'Send')}
              </Button>
            </div>
          </div>
        </div>
      ) : composerStyle === 'panel' ? (
        /* Desktop Multi-line Panel Composer (classic WeChat Desktop style: top toolbar, roomy textarea, bottom-right Send) */
        <div className="wx-composer-panel flex w-full flex-col bg-[var(--cf-composer-bg,var(--cf-bg-elevated))] px-3 pt-1.5 pb-[max(0.65rem,env(safe-area-inset-bottom))] md:px-4 md:pb-3">
          <div className="flex items-center justify-between gap-1 pb-1">
            <div className="flex items-center gap-0.5">
              <Button variant="ghost" size="icon" className={cn('size-8 rounded-[6px] text-muted-foreground hover:bg-muted hover:text-foreground', showEmoji && 'bg-primary/12 text-primary')} aria-label={t('微信表情', 'Emoji')} title={t('表情', 'Emoji')} aria-expanded={showEmoji} disabled={locked} onClick={() => {setShowEmoji(value => !value); closeMembers()}}>
                <Smile className="size-[18px]" />
              </Button>
              <Button variant="ghost" size="icon" className="size-8 rounded-[6px] text-muted-foreground hover:bg-muted hover:text-foreground" aria-label={t('附件', 'Attach files')} title={t('发送文件或图片', 'Send files or images')} disabled={attachDisabled} onClick={() => input.current?.click()}>
                <Paperclip className="size-[17px]" />
              </Button>
              {contact.kind === 'group' && (
                <Button variant="ghost" size="icon" className="size-8 rounded-[6px] text-muted-foreground hover:bg-muted hover:text-foreground" aria-label={t('提及群成员', 'Mention member')} title={t('@ 群成员', '@ Mention')} disabled={mentionDisabled} onClick={() => {setShowEmoji(false); insertText('@')}}>
                  <AtSign className="size-[17px]" />
                </Button>
              )}
              <Button variant="ghost" size="icon" className="size-8 rounded-[6px] text-muted-foreground hover:bg-muted hover:text-foreground" aria-label={t('快捷指令', 'Slash commands')} title={t('快捷指令（输入 / 呼出）', 'Slash commands (/)')} disabled={slashDisabled} onClick={triggerSlashMenu}>
                <Terminal className="size-[16px]" />
              </Button>
              <Button variant="ghost" size="icon" className="size-8 rounded-[6px] text-muted-foreground hover:bg-muted hover:text-primary" aria-label={t('AI 回复建议', 'AI reply suggestions')} title={t('AI 回复建议（/ai）', 'AI reply suggestions (/ai)')} disabled={locked} onClick={() => {setShowEmoji(false); closeMembers(); void runAiReply('', undefined)}}>
                <Sparkles className="size-[16px]" />
              </Button>
            </div>
            <Button variant="ghost" size="icon" className="size-7 rounded-[6px] text-muted-foreground hover:bg-muted hover:text-foreground" aria-label={t('放大为半屏编辑', 'Expand editor')} title={t('半屏编辑', 'Expand editor')} disabled={locked} onClick={() => {setHalfScreen(true); requestAnimationFrame(() => textarea.current?.focus())}}>
              <Maximize2 className="size-[15px]" />
            </Button>
          </div>
          <div className="min-w-0 flex-1 px-0.5">
            {editorNode}
          </div>
          <div className="flex items-center justify-between gap-2 pt-1.5">
            <span className="hidden text-[11px] text-muted-foreground/75 select-none md:inline">
              {t('Enter 发送 · Shift+Enter 换行', 'Enter to send · Shift+Enter for newline')}
            </span>
            <div className="ml-auto flex items-center gap-2">
              {busy && <Spinner className="size-3.5 text-muted-foreground" />}
              <Button
                type="button"
                size="sm"
                disabled={!canSendNow}
                onClick={() => void submit()}
                className={cn(
                  'h-8 rounded-[4px] px-5 text-[13px] font-medium transition-colors',
                  canSendNow
                    ? 'bg-primary text-primary-foreground hover:bg-primary/90'
                    : 'bg-muted text-muted-foreground hover:bg-muted',
                )}
              >
                {t('发送', 'Send')}
              </Button>
            </div>
          </div>
        </div>
      ) : composerStyle === 'bar' ? (
        /* Flush Classic IM Bottom Bar (Telegram Desktop style: left paperclip, borderless input, right emoji/AI + circular send) */
        <div className="wx-composer-bar flex w-full items-end gap-1.5 bg-[var(--cf-composer-bg,var(--cf-bg-elevated))] px-2.5 py-2 pb-[max(0.5rem,env(safe-area-inset-bottom))] md:px-4">
          <Button variant="ghost" size="icon" className="size-9 shrink-0 rounded-full text-muted-foreground hover:bg-muted hover:text-foreground" aria-label={t('附件', 'Attach files')} title={t('发送文件或图片（支持拖拽/多选）', 'Attach files or images')} disabled={attachDisabled} onClick={() => input.current?.click()}>
            <Paperclip className="size-[19px]" />
          </Button>
          <div className="min-w-0 flex-1 py-0.5">
            {editorNode}
          </div>
          <div className="flex shrink-0 items-center gap-0.5">
            {busy && <Spinner className="mx-1 size-3.5 text-muted-foreground" />}
            <Button variant="ghost" size="icon" className={cn('size-9 rounded-full text-muted-foreground hover:bg-muted hover:text-foreground', showEmoji && 'bg-primary/12 text-primary')} aria-label={t('微信表情', 'Emoji')} title={t('表情（输入 / 呼出指令）', 'Emoji (type / for commands)')} aria-expanded={showEmoji} disabled={locked} onClick={() => {setShowEmoji(value => !value); closeMembers()}}>
              <Smile className="size-[19px]" />
            </Button>
            <Button variant="ghost" size="icon" className="size-9 rounded-full text-muted-foreground hover:bg-muted hover:text-primary" aria-label={t('AI 回复建议', 'AI reply suggestions')} title={t('AI 回复建议（/ai）', 'AI reply suggestions (/ai)')} disabled={locked} onClick={() => {setShowEmoji(false); closeMembers(); void runAiReply('', undefined)}}>
              <Sparkles className="size-[17px]" />
            </Button>
            <Button variant="ghost" size="icon" className="hidden size-8 rounded-full text-muted-foreground hover:bg-muted hover:text-foreground sm:inline-flex" aria-label={t('放大为半屏编辑', 'Expand editor')} title={t('半屏编辑', 'Expand editor')} disabled={locked} onClick={() => {setHalfScreen(true); requestAnimationFrame(() => textarea.current?.focus())}}>
              <Maximize2 className="size-[15px]" />
            </Button>
            <Button
              type="button"
              size="icon"
              aria-label={t('发送消息', 'Send message')}
              title={t('发送 (Enter)', 'Send (Enter)')}
              disabled={!canSendNow}
              onClick={() => void submit()}
              className={cn(
                'ml-0.5 size-9 shrink-0 rounded-full transition-all',
                canSendNow
                  ? 'bg-primary text-primary-foreground shadow-xs hover:bg-primary/90'
                  : 'bg-transparent text-muted-foreground/50 hover:bg-transparent',
              )}
            >
              <SendHorizontal className="size-[18px]" />
            </Button>
          </div>
        </div>
      ) : composerStyle === 'card' ? (
        /* Elevated Card Composer (detached rounded card with editor on top & action footer below) */
        <div className="wx-composer-card flex w-full flex-col rounded-[14px] border border-border bg-card px-2.5 pt-2 pb-1.5 shadow-[0_2px_12px_rgb(0_0_0_/_5%)] transition-[border-color,box-shadow] focus-within:border-primary/45 focus-within:ring-2 focus-within:ring-primary/15">
          <div className="min-w-0 px-0.5">
            {editorNode}
          </div>
          <div className="mt-1.5 flex items-center justify-between gap-2 border-t border-border/55 pt-1.5">
            <div className="flex items-center gap-0.5">
              <Button variant="ghost" size="icon" className={cn('size-7 rounded-md text-muted-foreground hover:bg-muted hover:text-foreground', showEmoji && 'bg-primary/12 text-primary')} aria-label={t('微信表情', 'Emoji')} title={t('表情', 'Emoji')} aria-expanded={showEmoji} disabled={locked} onClick={() => {setShowEmoji(value => !value); closeMembers()}}>
                <Smile className="size-[16px]" />
              </Button>
              <Button variant="ghost" size="icon" className="size-7 rounded-md text-muted-foreground hover:bg-muted hover:text-foreground" aria-label={t('附件', 'Attach files')} title={t('附件', 'Attach files')} disabled={attachDisabled} onClick={() => input.current?.click()}>
                <Paperclip className="size-[15px]" />
              </Button>
              {contact.kind === 'group' && (
                <Button variant="ghost" size="icon" className="size-7 rounded-md text-muted-foreground hover:bg-muted hover:text-foreground" aria-label={t('提及群成员', 'Mention')} title={t('@ 群成员', '@ Mention')} disabled={mentionDisabled} onClick={() => {setShowEmoji(false); insertText('@')}}>
                  <AtSign className="size-[15px]" />
                </Button>
              )}
              <Button variant="ghost" size="icon" className="size-7 rounded-md text-muted-foreground hover:bg-muted hover:text-foreground" aria-label={t('快捷指令', 'Slash commands')} title={t('快捷指令', 'Slash commands')} disabled={slashDisabled} onClick={triggerSlashMenu}>
                <Terminal className="size-[15px]" />
              </Button>
              <Button variant="ghost" size="icon" className="size-7 rounded-md text-muted-foreground hover:bg-muted hover:text-primary" aria-label={t('AI 回复建议', 'AI reply suggestions')} title={t('AI 回复建议', 'AI reply suggestions')} disabled={locked} onClick={() => {setShowEmoji(false); closeMembers(); void runAiReply('', undefined)}}>
                <Sparkles className="size-[15px]" />
              </Button>
              <Button variant="ghost" size="icon" className="size-7 rounded-md text-muted-foreground hover:bg-muted hover:text-foreground" aria-label={t('放大为半屏编辑', 'Expand editor')} title={t('半屏编辑', 'Expand editor')} disabled={locked} onClick={() => {setHalfScreen(true); requestAnimationFrame(() => textarea.current?.focus())}}>
                <Maximize2 className="size-[14px]" />
              </Button>
            </div>
            <div className="flex items-center gap-2">
              {busy && <Spinner className="size-3.5 text-muted-foreground" />}
              <Button
                type="button"
                size="sm"
                disabled={!canSendNow}
                onClick={() => void submit()}
                className="h-7 gap-1 rounded-[8px] px-3 text-xs font-medium"
              >
                <SendHorizontal className="size-3.5" />
                {t('发送', 'Send')}
              </Button>
            </div>
          </div>
        </div>
      ) : (
        /* Floating Single-Row Pill Capsule (default clean composer) */
        <div className="flex items-end">
          <div className="wx-composer-capsule flex min-h-[44px] min-w-0 flex-1 items-center gap-1 rounded-[22px] border border-foreground/20 bg-card py-[5px] pl-[5px] pr-1.5 transition-[border-color,box-shadow] focus-within:border-[var(--info)] focus-within:ring-2 focus-within:ring-[var(--info)]/25">
            <Button
              variant="ghost"
              size="icon"
              className={cn('size-8 shrink-0 self-end rounded-full text-foreground/80 hover:bg-muted hover:text-foreground', showEmoji && 'bg-primary/12 text-primary')}
              aria-label={t('微信表情', 'WeChat emoji')}
              title={t('微信表情（输入 / 可呼出快捷指令）', 'WeChat emoji (type / for commands)')}
              aria-expanded={showEmoji}
              disabled={locked}
              onClick={() => {setShowEmoji(value => !value); closeMembers()}}
            >
              <Smile className="size-[18px]" />
            </Button>

            <div className="flex min-h-[32px] min-w-0 flex-1 items-center">
              {editorNode}
            </div>

            <div className="flex shrink-0 items-center gap-0.5 self-end pr-0.5">
              {busy && <Spinner className="mx-1.5 size-3.5 text-muted-foreground" />}
              <Button variant="ghost" size="icon" className="size-8 rounded-full text-foreground/80 hover:bg-muted hover:text-foreground" aria-label={t('附件', 'Attach files')} title={t('发送文件或图片（支持拖拽/多选）', 'Attach files or images (drag & drop / multi-select)')} disabled={attachDisabled} onClick={() => input.current?.click()}>
                <Paperclip className="size-[17px]" />
              </Button>
              <Button
                variant="ghost"
                size="icon"
                className="size-8 rounded-full text-foreground/80 hover:bg-muted hover:text-primary"
                aria-label={t('AI 回复建议', 'AI reply suggestions')}
                title={t('AI 回复建议（等同 /ai）', 'AI reply suggestions (/ai)')}
                disabled={locked}
                onClick={() => {setShowEmoji(false); closeMembers(); void runAiReply('', undefined)}}
              >
                <Sparkles className="size-[16px]" />
              </Button>
              <Button
                variant="ghost"
                size="icon"
                className="size-8 rounded-full text-foreground/80 hover:bg-muted hover:text-foreground"
                aria-label={t('放大为半屏编辑', 'Expand to half-screen editor')}
                title={t('半屏编辑', 'Expand to half-screen editor')}
                disabled={locked}
                onClick={() => {setHalfScreen(true); requestAnimationFrame(() => textarea.current?.focus())}}
              >
                <Maximize2 className="size-[16px]" />
              </Button>
              {canSendNow && (
                <Button
                  type="button"
                  size="icon"
                  aria-label={t('发送消息', 'Send message')}
                  title={t('发送 (Enter)', 'Send (Enter)')}
                  onClick={() => void submit()}
                  className="ml-0.5 size-8 shrink-0 rounded-full bg-primary text-primary-foreground hover:bg-primary/90"
                >
                  <SendHorizontal className="size-[15px]" />
                </Button>
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  </div>
}
