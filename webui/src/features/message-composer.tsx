import {useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState} from 'react'
import {createRequestId} from '@/lib/request-id'
import {AtSign, CheckCircle2, Paperclip, Send, Smile, Sparkles, Terminal, X} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Switch} from '@/components/ui/switch'
import {Spinner} from '@/components/ui/spinner'
import {Progress, formatTransferProgress, formatTransferSize} from '@/components/ui/progress'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Field, FieldGroup, FieldLabel} from '@/components/ui/field'
import {Attachment, AttachmentMedia, AttachmentContent, AttachmentTitle, AttachmentDescription, AttachmentActions} from '@/components/ui/attachment'
import {ApiError} from '@/lib/api'
import {messagesApi, messageError, type ChatMessage, type Contact, type Member, type SendMessage} from '@/lib/messages-api'
import {
  matchSlashCommands,
  parseAiCommandArgs,
  parseLocationArgs,
  parseSlashCommand,
  parseSolitaireArgs,
  type ParsedSlashCommand,
  type SlashCommandSpec,
} from '@/lib/slash-commands'
import {ContactAvatar} from './message-content'
import {EmojiPicker} from './emoji-picker'
import {MessageEditor, type MessageEditorHandle} from './message-editor'
import {MomentsDialog} from './moments-dialog'
import {SlashCommandDock, type AiRunMode, type SlashDockState} from './slash-command-dock'
import {composerMentions, editMentions, insertMention, mentionQuery, replaceMentionRange, type InlineMention, type MentionQuery} from '@/lib/composer-mentions'

const MAX_FILES_PER_BATCH = 9
const MAX_FILE_BYTES = 50 * 1024 * 1024

type FileUploadPhase = 'queued' | 'uploading' | 'processing' | 'uploaded' | 'sending' | 'done' | 'error'
interface FileUploadState {
  phase: FileUploadPhase
  loaded: number
  total: number
  percent: number | null
}

function fileUploadLabel(state: FileUploadState): string {
  switch (state.phase) {
    case 'queued': return '等待上传…'
    case 'uploading': return `上传中 ${formatTransferProgress(state.loaded, state.total, state.percent)}`
    case 'processing': return '上传完成，服务端处理中…'
    case 'uploaded': return '已上传，等待发送到微信…'
    case 'sending': return '正在发送到微信…'
    case 'done': return '已发送'
    case 'error': return '发送失败'
  }
}

function DraftFileThumb({file}: {file: File}) {
  const isImage = file.type.startsWith('image/')
  const url = useMemo(() => (isImage ? URL.createObjectURL(file) : ''), [file, isImage])
  useEffect(() => {
    if (!url) return
    return () => URL.revokeObjectURL(url)
  }, [url])
  if (url) {
    return <img src={url} alt={file.name} className="size-10 shrink-0 rounded-lg object-cover" />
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

export function MessageComposer({token, contact, online, quote, draft, droppedBatch, focusAiRequest, onClearQuote, onSent, onAuthError, onOpenInfo, onOpenSettings, onContactRenamed, offlineReason}: {
  token: string; contact: Contact; online: boolean; quote: ChatMessage | null; draft: ComposerDraft; droppedBatch?: {id: number; files: File[]} | null; focusAiRequest?: {id: number; message: ChatMessage} | null; offlineReason?:string
  onClearQuote: () => void; onSent: (row: ChatMessage) => void; onAuthError: (error: unknown) => void
  onOpenInfo?: () => void; onOpenSettings?: () => void; onContactRenamed?: (wxId: string, newName: string) => void
}) {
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
  const listId = useId()
  const input = useRef<HTMLInputElement>(null)
  const textarea = useRef<MessageEditorHandle>(null)
  const resizeInput = () => {
    const field=textarea.current?.element
    if(!field || composing.current || textarea.current?.isComposing)return
    const desktop = (window.innerWidth || 0) >= 768
    const minHeight = desktop ? 72 : 44
    field.style.height=`${minHeight}px`
    const maximum=Math.min(desktop ? 180 : 150,Math.max(minHeight,(window.visualViewport?.height || window.innerHeight)*0.26))
    field.style.height=`${Math.min(maximum,Math.max(minHeight,field.scrollHeight+2))}px`
  }
  useLayoutEffect(resizeInput,[body])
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
    if (value.length > 4000) {setError('消息不能超过 4000 个字符。'); return}
    const tokens = replaceMentionRange(inlineMentions, start, end, text.length)
    setBody(value); setInlineMentions(tokens); updateMentionQuery(value, start + text.length, start + text.length, tokens)
    requestAnimationFrame(() => {textarea.current?.focus(); textarea.current?.setSelectionRange(start + text.length, start + text.length)})
  }
  const canMentionAll = !memberQuery || ['所有人', 'all', 'everyone'].some(value => value.includes(memberQuery.toLocaleLowerCase()))
  const memberOptions: Pick<Member, 'wxId' | 'name' | 'displayName' | 'hasAvatar'>[] = [
    ...(canMentionAll ? [{wxId: 'notify@all', name: '所有人', displayName: '所有人', hasAvatar: false}] : []), ...members,
  ]
  const chooseMember = (member: Pick<Member, 'wxId' | 'name' | 'displayName'>) => {
    if (!mentionTarget || locked || !online || quote || hasFiles) return
    const ids = new Set([...selected.map(item => item.wxId), ...inlineMentions.map(item => item.wxId)].filter(id => id !== 'notify@all'))
    if (member.wxId !== 'notify@all' && !ids.has(member.wxId) && ids.size >= 20) {setMemberError('每条消息最多 @ 20 位成员。'); return}
    const result = insertMention(body, mentionTarget, member, inlineMentions)
    if (result.body.length > 4000) {setMemberError('消息不能超过 4000 个字符。'); return}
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

  const lastFocusAiId = useRef(0)
  useEffect(() => {
    if (!focusAiRequest || focusAiRequest.id === lastFocusAiId.current) return
    lastFocusAiId.current = focusAiRequest.id
    const target = focusAiRequest.message
    const isRichOrMedia = ['image', 'file', 'link', 'official_account', 'article', 'chat_histroy', 'video_account', 'video_channel'].includes(target.type)
    const defaultPrompt = target.type === 'image'
      ? '请结合上下文分析这张图片的内容并提炼重点'
      : target.type === 'file'
        ? '请总结这份文档的核心内容与要点'
        : isRichOrMedia
          ? '请结合上下文简明概括这条消息的核心内容'
          : '请针对这条重点消息，结合上下文给出 3 条自然可直接发送的回复建议'
    void runAiReply(defaultPrompt, undefined, {
      mode: isRichOrMedia ? 'analyze' : 'reply',
      focusMessage: target,
    })
  }, [focusAiRequest, runAiReply])

  const executeSlashCommand = useCallback(async (parsed: ParsedSlashCommand) => {
    const {spec, arg} = parsed
    const cmdText = arg ? `/${spec.name} ${arg}` : `/${spec.name}`
    setShowEmoji(false); setShowMembers(false); setMentionTarget(null); setSlashDismissed(true)

    if (spec.groupOnly && contact.kind !== 'group') {
      setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: `/${spec.name} 仅支持在微信群聊中使用`})
      return
    }
    if (spec.requiresOnline && !online) {
      setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: offlineReason || '微信未连接，暂时无法执行此指令'})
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
      case 'info': {
        onOpenInfo?.()
        setSlashDock({kind: 'notice', command: '/info', tone: 'info', title: '已打开当前会话信息抽屉'})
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
            title: '/ai 指令用法',
            detail: '/ai（默认建议） · /ai 委婉拒绝 · /ai -n 30 总结要点 · /ai status · /ai context 30',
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
          setSlashDock({kind: 'notice', command: cmdText, loading: true, tone: 'info', title: `正在保存 AI 上下文条数为 ${aiArg.limit}…`})
          try {
            const res = await messagesApi.aiSetContext(token, aiArg.limit)
            if (!mounted.current) return
            setSlashDock({kind: 'notice', command: cmdText, tone: 'success', title: `已保存 AI 默认上下文条数为 ${res.contextLimit} 条`})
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
          setSlashDock({kind: 'notice', command: '/remark', tone: 'error', title: '用法：/remark <新备注>（传 - 可清空备注）'})
          return
        }
        const value = arg === '-' ? '' : arg
        setSlashDock({kind: 'notice', command: cmdText, loading: true, tone: 'info', title: '正在更新备注…'})
        try {
          await messagesApi.setRemark(token, contact.wxId, value)
          if (!mounted.current) return
          if (value) onContactRenamed?.(contact.wxId, value)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'success', title: value ? `备注已更新为「${value}」` : '备注已清空'})
        } catch (e) {
          if (!mounted.current) return
          onAuthError(e)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: messageError(e)})
        }
        return
      }
      case 'nick': {
        if (!arg) {
          setSlashDock({kind: 'notice', command: '/nick', tone: 'error', title: '用法：/nick <我在本群的昵称>'})
          return
        }
        const value = arg === '-' ? '' : arg
        setSlashDock({kind: 'notice', command: cmdText, loading: true, tone: 'info', title: '正在修改群内昵称…'})
        try {
          await messagesApi.setGroupNickname(token, contact.wxId, value)
          if (!mounted.current) return
          setSlashDock({kind: 'notice', command: cmdText, tone: 'success', title: value ? `我在本群的昵称已更新为「${value}」` : '群内昵称已清空'})
        } catch (e) {
          if (!mounted.current) return
          onAuthError(e)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: messageError(e)})
        }
        return
      }
      case 'rename': {
        if (!arg) {
          setSlashDock({kind: 'notice', command: '/rename', tone: 'error', title: '用法：/rename <新群名称>'})
          return
        }
        setSlashDock({kind: 'notice', command: cmdText, loading: true, tone: 'info', title: '正在修改群名称…'})
        try {
          const res = await messagesApi.renameGroup(token, contact.wxId, arg)
          if (!mounted.current) return
          onContactRenamed?.(contact.wxId, res.name)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'success', title: `群名称已修改为「${res.name}」`})
        } catch (e) {
          if (!mounted.current) return
          onAuthError(e)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: messageError(e)})
        }
        return
      }
      case 'announce': {
        if (!arg) {
          setSlashDock({kind: 'notice', command: '/announce', tone: 'error', title: '用法：/announce <群公告内容>（传 - 可清空）'})
          return
        }
        setSlashDock({kind: 'notice', command: cmdText, loading: true, tone: 'info', title: '正在发布群公告…'})
        try {
          const res = await messagesApi.setGroupAnnouncement(token, contact.wxId, arg)
          if (!mounted.current) return
          setSlashDock({kind: 'notice', command: cmdText, tone: 'success', title: res.announcement ? '群公告已发布' : '群公告已清空', detail: res.announcement || undefined})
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
          setSlashDock({kind: 'notice', command: '/solitaire', tone: 'error', title: '用法：/solitaire 标题 | 首条内容 [| 尾注]'})
          return
        }
        setSlashDock({kind: 'notice', command: cmdText, loading: true, tone: 'info', title: '正在发起微信群接龙…'})
        try {
          const res = await messagesApi.createSolitaire(token, contact.wxId, parsedSol.title, parsedSol.first, parsedSol.tail)
          if (!mounted.current) return
          setSlashDock({
            kind: 'notice',
            command: cmdText,
            tone: res.outcome === 'joined' ? 'success' : 'info',
            title: res.outcome === 'joined' ? `已发起接龙「${res.title || parsedSol.title}」` : '已提交接龙请求，请在微信确认',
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
          setSlashDock({kind: 'notice', command: '/location', tone: 'error', title: '用法：/location <纬度> <经度> [名称] [地址]', detail: '例如：/location 22.5431 114.0579 市民中心 深圳市福田区'})
          return
        }
        setSlashDock({kind: 'notice', command: cmdText, loading: true, tone: 'info', title: '正在发送位置卡片…'})
        try {
          const res = await messagesApi.sendLocation(token, contact.wxId, loc.latitude, loc.longitude, loc.title, loc.address)
          if (!mounted.current) return
          if (res.message) onSent(res.message)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'success', title: `位置已发送（${loc.title || `${loc.latitude.toFixed(4)}, ${loc.longitude.toFixed(4)}`}）`})
        } catch (e) {
          if (!mounted.current) return
          onAuthError(e)
          setSlashDock({kind: 'notice', command: cmdText, tone: 'error', title: messageError(e)})
        }
        return
      }
    }
  }, [contact.kind, contact.wxId, online, offlineReason, token, onOpenInfo, onAuthError, onContactRenamed, onSent, runAiReply])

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
    try {
      const row = await messagesApi.send(token, {
        wxId: contact.wxId,
        body: trimmed,
        requestId: createRequestId(),
      })
      onSent(row)
      if (mounted.current) closeSlashDock()
    } catch (e) {
      onAuthError(e)
      if (mounted.current) setError(messageError(e))
    } finally {
      busyRef.current = false; draft.inFlight = false
      if (mounted.current) setBusy(false)
    }
  }, [draft, online, token, contact.wxId, onSent, onAuthError, closeSlashDock])

  const submit = async () => {
    if (!busyRef.current && !draft.inFlight && !attempt.current && !hasFiles && !quote) {
      const slash = parseSlashCommand(body)
      if (slash) {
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
    const totalFiles = files.length
    const hasTextPart = Boolean(body.trim())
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
      setSendSummary(alreadyUploaded ? '准备重试发送…' : totalFiles > 1 ? `准备上传 ${totalFiles} 个文件…` : '准备上传文件…')
    } else {
      setFileProgress({})
      setSendSummary('正在发送…')
    }
    try {
      if (!attempt.current) {
        const id = createRequestId()
        const parts: SendMessage[] = []
        const content = composerMentions(body, selected, all, inlineMentions)
        if (hasTextPart) parts.push({wxId: contact.wxId, body: content.body, requestId: `${id}-text`,
          ...(quote ? {replyToId: quote.id} : {}),
          ...(content.mentions ? {mentions: content.mentions} : {}),
        })
        const sendAsVoice = files.length === 1 && voice
        for (let idx = 0; idx < files.length; idx++) {
          activeFileIdx = idx
          const currentFile = files[idx]
          const fileTag = totalFiles > 1 ? ` (${idx + 1}/${totalFiles})` : ''
          setOneFile(idx, {phase: 'uploading', loaded: 0, total: currentFile.size, percent: 0})
          if (mounted.current) setSendSummary(`上传中${fileTag} · 0%`)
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
                  ? `服务端处理中${fileTag}…`
                  : `上传中${fileTag} · ${p.percent ?? 0}%`)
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
          if (mounted.current) setSendSummary(`正在发送到微信${fileTag}…`)
        } else if (mounted.current) {
          setSendSummary('正在发送文字…')
        }
        const row = await messagesApi.send(token, part)
        if (fileIdx >= 0 && fileIdx < totalFiles) {
          const f = files[fileIdx]
          setOneFile(fileIdx, {phase: 'done', loaded: f.size, total: f.size, percent: 100})
        }
        current.next++
        onSent(row)
      }
      attempt.current = null
      Object.assign(draft, {body: '', quote: null, files: [], voice: false, selected: [], all: false, inlineMentions: [], attempt: null, error: ''})
      if (!mounted.current) return
      selection.current = {start: 0, end: 0}
      setFocusAfterSend(true)
      setFileProgress({}); setSendSummary('')
      if (slashDock?.kind === 'ai-reply') closeSlashDock()
      setPending(false); setBody(''); setFiles([]); setVoice(false); setSelected([]); setAll(false); setInlineMentions([]); setShowMembers(false); setMentionTarget(null); setShowEmoji(false); onClearQuote()
    } catch (e) {
      const text = messageError(e)
      draft.error = text
      onAuthError(e)
      if (mounted.current) {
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
    if (!online) {setError(offlineReason || '微信未连接，暂时无法添加文件。'); return}
    if (quote || all || selected.length || inlineMentions.length) {setError('引用或 @ 消息仅支持文字，请先取消。'); return}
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
      setError('请选择 0～50 MB 的非空文件。')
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
      if (next.length !== 1) setVoice(false)
      return next
    })
    const notes: string[] = []
    if (skippedSize > 0) notes.push(`已跳过 ${skippedSize} 个空文件或超过 50 MB 的文件`)
    if (truncated) notes.push(`单次最多添加 ${MAX_FILES_PER_BATCH} 个文件`)
    setError(notes.length ? `${notes.join('；')}。` : '')
  }, [locked, online, offlineReason, quote, all, selected.length, inlineMentions.length])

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
  const canSend = parsedDraftSlash
    ? !(busy || Boolean(draft.inFlight) || (parsedDraftSlash.spec.requiresOnline && !online))
    : !(busy || Boolean(draft.inFlight) || !online || (!pending && !body.trim() && !hasFiles))

  return <div ref={composer} className="relative shrink-0 px-3 pb-[max(0.75rem,env(safe-area-inset-bottom))] pt-2 md:px-4 md:pb-4">
    <MomentsDialog
      open={momentsOpen}
      onOpenChange={setMomentsOpen}
      token={token}
      contact={contact}
      initialScope={momentsScope}
      onAuthError={onAuthError}
    />
    {slashDock && (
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
    )}
    {showEmoji && <EmojiPicker onClose={() => {setShowEmoji(false); textarea.current?.focus()}} onPick={text => {insertText(text); setShowEmoji(false)}} />}
    {showSlashMenu && slashOptions && (
      <div className="absolute bottom-full left-3 z-20 mb-2 flex max-h-72 w-96 max-w-[calc(100%-1.5rem)] flex-col overflow-hidden rounded-2xl border border-border/80 bg-popover text-popover-foreground shadow-xl md:left-4" aria-label="快捷指令候选">
        <header className="flex items-center justify-between gap-2 border-b border-border/75 px-3 py-2">
          <span className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
            <Terminal className="size-3.5 text-primary" /> 快捷指令（无需 Telegram）
          </span>
          <Button variant="ghost" size="icon" className="size-6 rounded-lg" aria-label="关闭指令菜单" onClick={() => setSlashDismissed(true)}>
            <X className="size-3.5" />
          </Button>
        </header>
        <div role="listbox" aria-label="快捷指令" className="wx-scroll min-h-0 overflow-y-auto overscroll-contain p-1.5">
          {slashOptions.map((cmd, index) => (
            <button
              key={cmd.name}
              type="button"
              role="option"
              aria-selected={activeSlash === index}
              onPointerDown={event => event.preventDefault()}
              onMouseEnter={() => setActiveSlash(index)}
              onClick={() => chooseSlashCommand(cmd)}
              className={`flex w-full items-start justify-between gap-2 rounded-xl px-2.5 py-2 text-left outline-none transition-colors ${activeSlash === index ? 'bg-primary/15 text-foreground ring-1 ring-primary/25' : 'hover:bg-accent/60'}`}
            >
              <span className="min-w-0 flex-1">
                <span className="flex items-center gap-1.5">
                  <code className="text-xs font-semibold text-primary">/{cmd.name}</code>
                  <span className="truncate text-[11px] text-muted-foreground/80">{cmd.syntax.replace(`/${cmd.name}`, '').trim()}</span>
                </span>
                <span className="mt-0.5 block truncate text-[11px] text-muted-foreground">{cmd.description}</span>
              </span>
              {cmd.instant && (
                <span className="shrink-0 rounded-md bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">直达</span>
              )}
            </button>
          ))}
        </div>
        <p className="border-t border-border/75 px-3 py-1.5 text-[11px] text-muted-foreground">↑ ↓ 选择 · Enter / Tab 确认 · Esc 关闭</p>
      </div>
    )}
    {showMembers && <div className="absolute bottom-full left-3 z-20 mb-2 flex max-h-72 w-80 max-w-[calc(100%-1.5rem)] flex-col overflow-hidden rounded-2xl border border-border/80 bg-popover text-popover-foreground shadow-xl md:left-4" aria-label="群成员候选">
      <header className="flex items-center gap-2 border-b border-border/75 px-3 py-2"><span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">{memberQuery ? `搜索“${memberQuery}”` : '选择要 @ 的成员'}</span><Button variant="ghost" size="icon" className="size-7 rounded-lg" aria-label="关闭成员候选" onClick={closeMembers}><X className="size-3.5" /></Button></header>
      <div id={listId} role="listbox" aria-label="群成员" aria-busy={membersBusy} className="wx-scroll min-h-0 overflow-y-auto overscroll-contain p-1.5">
        {memberOptions.map((member, index) => <button key={member.wxId} id={`${listId}-${index}`} type="button" role="option" aria-selected={activeMember === index}
          onPointerDown={event => event.preventDefault()} onMouseEnter={() => setActiveMember(index)} onClick={() => chooseMember(member)}
          className={`flex w-full items-center gap-2.5 rounded-xl px-2.5 py-1.5 text-left outline-none transition-colors ${activeMember === index ? 'bg-primary/15 text-foreground ring-1 ring-primary/25' : 'hover:bg-accent/60'}`}>
          {member.wxId === 'notify@all' ? <span className="flex size-8 shrink-0 items-center justify-center rounded-xl bg-primary/15 text-primary"><AtSign className="size-4" /></span>
            : <ContactAvatar token={token} wxId={member.wxId} name={member.displayName || member.name} available={member.hasAvatar} roomId={contact.wxId} className="size-8 rounded-xl" />}
          <span className="min-w-0"><span className="block truncate text-sm">{member.displayName || member.name || member.wxId}</span><span className="block truncate text-[11px] text-muted-foreground">{member.wxId === 'notify@all' ? '提醒群内所有成员' : member.wxId}</span></span>
        </button>)}
        {membersBusy && <div role="status" className="flex items-center gap-2 px-3 py-3 text-xs text-muted-foreground"><Spinner />搜索成员中…</div>}
        {memberError && <span role="alert" className="block p-3 text-sm text-destructive">{memberError}</span>}
        {!membersBusy && !memberError && !memberOptions.length && <span className="block p-3 text-sm text-muted-foreground">未找到群成员。</span>}
        {hasMoreMembers && <Button variant="ghost" size="sm" disabled={membersBusy} onPointerDown={event => event.preventDefault()} onClick={moreMembers}>更多成员</Button>}
      </div>
      <p className="border-t border-border/75 px-3 py-1.5 text-[11px] text-muted-foreground">↑ ↓ 选择 · Enter 确认 · Esc 关闭</p>
    </div>}

    {/* Floating rounded-2xl composer dock per docs/webui-design-spec.md */}
    <div className="flex flex-col gap-2 rounded-2xl border border-border/80 bg-card/90 px-3 py-2.5 shadow-xs backdrop-blur-sm md:px-4 md:py-3">
      {!online && <Alert><AlertDescription>{offlineReason || '微信未连接，暂时无法发送。'}</AlertDescription></Alert>}

      {/* Top lightweight toolbar + closable quote preview */}
      <div className="flex flex-wrap items-center gap-1">
        <input ref={input} type="file" multiple className="hidden" aria-label="选择附件" onChange={e => {if (e.target.files?.length) addFiles(e.target.files); e.target.value = ''}} />
        <Button variant="ghost" size="icon" className="size-8 rounded-xl text-muted-foreground hover:bg-accent hover:text-foreground" aria-label="微信表情" title="微信表情" aria-expanded={showEmoji} disabled={locked} onClick={() => {setShowEmoji(value => !value); closeMembers()}}><Smile className="size-[18px]" /></Button>
        <Button variant="ghost" size="icon" className="size-8 rounded-xl text-muted-foreground hover:bg-accent hover:text-foreground" aria-label="附件" title="发送文件或图片（支持拖拽/多选）" disabled={locked || !online || Boolean(quote) || all || selected.length > 0 || inlineMentions.length > 0} onClick={() => input.current?.click()}><Paperclip className="size-[18px]" /></Button>
        {contact.kind === 'group' && (
          <Button variant="ghost" size="icon" className="size-8 rounded-xl text-muted-foreground hover:bg-accent hover:text-foreground" aria-label="提及群成员" title="@ 群成员" disabled={locked || !online || Boolean(quote) || hasFiles} onClick={() => {setShowEmoji(false); insertText('@')}}><AtSign className="size-[18px]" /></Button>
        )}
        <Button
          variant="ghost"
          size="icon"
          className="size-8 rounded-xl text-muted-foreground hover:bg-accent hover:text-foreground"
          aria-label="快捷指令"
          title="快捷指令（输入 / 也可呼出）"
          disabled={locked || Boolean(quote) || hasFiles}
          onClick={() => {
            setShowEmoji(false); closeMembers()
            setBody('/'); setInlineMentions([]); setSlashDismissed(false); setActiveSlash(0)
            requestAnimationFrame(() => {textarea.current?.focus(); textarea.current?.setSelectionRange(1, 1)})
          }}
        >
          <Terminal className="size-[17px]" />
        </Button>
        <Button
          variant="ghost"
          size="sm"
          className="h-8 gap-1 rounded-xl px-2 text-xs text-muted-foreground hover:bg-primary/12 hover:text-primary"
          aria-label="AI 回复建议"
          title="根据当前聊天记录生成 AI 回复建议（等同 /ai）"
          disabled={locked}
          onClick={() => {setShowEmoji(false); closeMembers(); void runAiReply('', undefined)}}
        >
          <Sparkles className="size-3.5" />
          <span className="hidden sm:inline">AI</span>
        </Button>
        {quote && (
          <div className="ml-1 flex min-w-0 max-w-full flex-1 items-center justify-between gap-2 rounded-xl border border-border/70 bg-background/45 py-1 pl-2.5 pr-1 text-xs text-muted-foreground">
            <span className="min-w-0 truncate border-l-2 border-primary/60 pl-2">
              <span className="font-medium text-foreground/85">{quote.senderDisplayName || quote.senderName || '引用'}：</span>
              {quote.body || `[${quote.type}]`}
            </span>
            <Button variant="ghost" size="icon" className="size-6 shrink-0 rounded-lg hover:bg-accent" aria-label="取消引用" disabled={locked} onClick={onClearQuote}><X className="size-3.5" /></Button>
          </div>
        )}
      </div>

      {(all || selected.length > 0) && <div className="flex flex-wrap gap-1.5">
        {all ? <Button size="sm" variant="secondary" className="h-6 rounded-lg px-2 text-xs" disabled={locked} onClick={() => setAll(false)}>@所有人 <X className="size-3" /></Button>
          : selected.map(member => <Button key={member.wxId} size="sm" variant="secondary" className="h-6 rounded-lg px-2 text-xs" disabled={locked} onClick={() => setSelected(rows => rows.filter(row => row.wxId !== member.wxId))}>@{member.displayName || member.name} <X className="size-3" /></Button>)}
      </div>}
      {hasFiles && <div className="flex flex-col gap-2">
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
                    <span className="inline-flex size-8 items-center justify-center text-success" aria-label="已发送"><CheckCircle2 className="size-4" /></span>
                  ) : (
                    <Button variant="ghost" size="icon" aria-label={`移除附件 ${item.name}`} disabled={locked} onClick={() => {setFileProgress({}); setFiles(prev => {const next = prev.filter((_, i) => i !== idx); if (next.length !== 1) setVoice(false); return next})}}><X /></Button>
                  )}
                </AttachmentActions>
              </Attachment>
            )
          })}
        </div>
        <div className="flex flex-wrap items-center justify-between gap-2">
          {files.length === 1 ? (
            <Field orientation="horizontal"><Switch id="send-as-voice" checked={voice} disabled={locked} onCheckedChange={setVoice} /><FieldLabel htmlFor="send-as-voice">作为语音发送</FieldLabel></Field>
          ) : (
            <span className="text-xs text-muted-foreground">已选择 {files.length} 个附件（最多 {MAX_FILES_PER_BATCH} 个）</span>
          )}
          {files.length > 1 && (
            <Button variant="ghost" size="sm" className="h-7 rounded-lg px-2 text-xs text-muted-foreground hover:text-foreground" disabled={locked} onClick={() => {setFileProgress({}); setFiles([]); setVoice(false)}}>
              清空附件
            </Button>
          )}
        </div>
      </div>}
      {error && <Alert variant="destructive"><AlertDescription>{error}{pending && ' 重试会使用同一请求，不会重新提交已受理的部分。'}</AlertDescription></Alert>}
      {pending && <Button variant="outline" size="sm" className="self-start rounded-xl" disabled={busy} onClick={() => {if (window.confirm('部分消息可能已发送。放弃后再次发送可能重复，仍要放弃？')) {attempt.current = null; draft.attempt = null; setFileProgress({}); setPending(false); setError('')}}}>放弃重试</Button>}

      {parsedDraftSlash && !showSlashMenu && (
        <div className="flex items-center justify-between gap-2 rounded-xl border border-primary/25 bg-primary/8 px-2.5 py-1 text-[11px] text-muted-foreground">
          <span className="min-w-0 truncate">
            <code className="mr-1.5 font-semibold text-primary">/{parsedDraftSlash.spec.name}</code>
            <span>{parsedDraftSlash.spec.syntax}</span>
          </span>
          <span className="shrink-0 text-[10px] text-primary">按 Enter 执行指令</span>
        </div>
      )}
      <FieldGroup className="min-w-0 gap-1"><Field>
        <FieldLabel htmlFor="message-body" className="sr-only">消息内容</FieldLabel>
        <MessageEditor ref={textarea} value={body} disabled={locked} group={contact.kind === 'group'} expanded={showMembers}
          controls={showMembers ? listId : undefined} activeDescendant={showMembers && memberOptions[activeMember] ? `${listId}-${activeMember}` : undefined}
          onChange={changeBody}
          onSelect={updateMentionQuery}
          onCompositionStart={() => {composing.current = true; setShowMembers(false)}}
          onCompositionEnd={() => {composing.current = false}}
          onPaste={e => {if (e.clipboardData.files.length && !locked) {e.preventDefault(); addFiles(e.clipboardData.files)}}}
          onKeyDown={e => {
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
          }} />
      </Field></FieldGroup>

      {/* Bottom row: hint + rounded-xl send button */}
      <div className="flex items-center justify-between gap-2 pt-0.5">
        <div className="flex min-w-0 flex-1 items-center gap-2">
          {busy && sendSummary ? (
            <span role="status" className="inline-flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground tabular-nums">
              <Spinner className="size-3 shrink-0" />
              <span className="truncate">{sendSummary}</span>
            </span>
          ) : (
            <span className="hidden text-[11px] text-muted-foreground md:inline">Enter 发送 · 输入 / 呼出指令 · 支持拖拽或粘贴文件</span>
          )}
          {body.length > 3600 && <span className="shrink-0 text-xs tabular-nums text-muted-foreground">{body.length}/4000</span>}
        </div>
        <Button
          size="sm"
          variant={canSend ? 'default' : 'secondary'}
          className="h-8 shrink-0 rounded-xl px-4 text-xs font-medium"
          aria-label={parsedDraftSlash ? `执行 ${parsedDraftSlash.rawName}` : pending ? '重试请求' : '发送'}
          disabled={!canSend}
          onClick={submit}
        >
          {busy ? <Spinner className="size-3.5" /> : parsedDraftSlash ? (
            <span className="inline-flex items-center gap-1.5">
              {parsedDraftSlash.spec.name === 'ai' ? <Sparkles className="size-3.5" /> : <Terminal className="size-3.5" />}
              <span className="hidden md:inline">执行</span>
            </span>
          ) : (
            <span className="inline-flex items-center gap-1.5">
              <Send className="size-3.5" />
              <span className="hidden md:inline">{pending ? '重试' : '发送'}</span>
            </span>
          )}
        </Button>
      </div>
    </div>
  </div>
}
