import {useEffect, useState} from 'react'
import {copyTextToClipboard} from '@/lib/context-menu'
import {
  Activity,
  AlertCircle,
  Check,
  CheckCircle2,
  Copy,
  Download,
  FileText,
  HelpCircle,
  QrCode,
  RefreshCw,
  Send,
  Settings,
  Terminal,
  X,
} from 'lucide-react'
import {CfAiSparkle as Sparkles} from '@/components/campfire-icons'
import {Button} from '@/components/ui/button'
import {Badge} from '@/components/ui/badge'
import {Input} from '@/components/ui/input'
import {Spinner} from '@/components/ui/spinner'
import {SLASH_COMMANDS, slashCommandDescription, type SlashCommandSpec} from '@/lib/slash-commands'
import type {AiStatusResult, ChatMessage, TelegramAuthStatus, WechatAuthStatus} from '@/lib/messages-api'
import {tr, useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

export type AiRunMode = 'auto' | 'reply' | 'analyze'

export type SlashDockState =
  | {
      kind: 'ai-reply'
      command: string
      loading: boolean
      mode: 'reply' | 'analyze'
      prompt: string
      limit?: number
      focusMessage?: ChatMessage | null
      suggestions: string[]
      rawText: string
      model?: string
      contextLimit?: number
      historyCount?: number
      supportsVision?: boolean
      visionUsed?: boolean
      imageCount?: number
      docCount?: number
      error?: string
      errorCode?: string
    }
  | {
      kind: 'status'
      command: string
      loading: boolean
      wechat?: WechatAuthStatus | null
      telegram?: TelegramAuthStatus | null
      ai?: AiStatusResult | null
      error?: string
    }
  | {
      kind: 'qrcode'
      command: string
      loading: boolean
      imageUrl?: string
      error?: string
    }
  | {
      kind: 'help'
      command: string
    }
  | {
      kind: 'notice'
      command: string
      loading?: boolean
      tone: 'success' | 'error' | 'info'
      title: string
      detail?: string
    }

const AI_PRESETS: {label: string; enLabel: string; prompt: string; enPrompt: string; mode: AiRunMode}[] = [
  {label: '回复建议', enLabel: 'Reply Ideas', prompt: '', enPrompt: '', mode: 'reply'},
  {label: '总结聊天', enLabel: 'Summarize', prompt: '请简明总结这段聊天记录的核心结论和待办事项', enPrompt: 'Summarize the key takeaways and action items from this conversation concisely.', mode: 'analyze'},
  {label: '分析图/文档', enLabel: 'Analyze Media', prompt: '请分析聊天中的图片或文档内容，提炼关键信息', enPrompt: 'Analyze the images or documents in this chat and extract the key information.', mode: 'analyze'},
  {label: '委婉拒绝', enLabel: 'Polite Decline', prompt: '委婉礼貌地拒绝，不伤和气', enPrompt: 'Politely and tactfully decline while keeping a friendly tone.', mode: 'reply'},
  {label: '翻译', enLabel: 'Translate', prompt: '请将最近关键消息翻译成自然通顺的中文（若是中文则翻译成英文）', enPrompt: 'Translate the recent key messages into natural English (or Chinese if already in English).', mode: 'analyze'},
]

function describeFocusMessage(msg: ChatMessage): string {
  const who = msg.direction === 'outgoing' ? tr('我', 'Me') : (msg.senderDisplayName || msg.senderName || tr('对方', 'Peer'))
  const body = msg.body?.trim()
  const typeLabel: Record<string, string> = {
    image: tr('[图片]', '[Image]'),
    file: msg.details?.title ? tr('[文件: {title}]', '[File: {title}]', {title: msg.details.title}) : tr('[文件]', '[File]'),
    voice: tr('[语音]', '[Voice]'),
    video: tr('[视频]', '[Video]'),
    link: msg.details?.title ? tr('[链接: {title}]', '[Link: {title}]', {title: msg.details.title}) : tr('[链接]', '[Link]'),
    chat_histroy: tr('[合并转发记录]', '[Chat History]'),
  }
  const snippet = body || typeLabel[msg.type] || `[${msg.type}]`
  return `${who}${tr('：', ': ')}${snippet}`
}

export function SlashCommandDock({
  state,
  isGroup,
  online,
  onClose,
  onFillInput,
  onDirectSend,
  onRunAi,
  onRunCommandSpec,
  onOpenSettings,
}: {
  state: SlashDockState
  isGroup: boolean
  online: boolean
  onClose: () => void
  onFillInput: (text: string) => void
  onDirectSend: (text: string) => void
  onRunAi: (prompt: string, limit?: number, options?: {mode?: AiRunMode; focusMessage?: ChatMessage | null}) => void
  onRunCommandSpec: (spec: SlashCommandSpec) => void
  onOpenSettings?: () => void
}) {
  const {isEn, t} = useI18n()
  const [copiedIdx, setCopiedIdx] = useState<number | null>(null)
  const [refineInput, setRefineInput] = useState('')

  useEffect(() => {
    setCopiedIdx(null)
    if (state.kind === 'ai-reply' && !state.loading) {
      setRefineInput(state.prompt || '')
    }
  }, [state])

  const copyText = (text: string, idx: number) => {
    void copyTextToClipboard(text, '').then(ok => {
      if (!ok) return
      setCopiedIdx(idx)
      window.setTimeout(() => setCopiedIdx(prev => prev === idx ? null : prev), 1800)
    })
  }

  const headerIcon = state.kind === 'ai-reply'
    ? <Sparkles className="size-3.5 text-primary" />
    : state.kind === 'status'
      ? <Activity className="size-3.5 text-primary" />
      : state.kind === 'qrcode'
        ? <QrCode className="size-3.5 text-primary" />
        : state.kind === 'help'
          ? <HelpCircle className="size-3.5 text-primary" />
          : state.tone === 'error'
            ? <AlertCircle className="size-3.5 text-destructive" />
            : state.tone === 'success'
              ? <CheckCircle2 className="size-3.5 text-success" />
              : <Terminal className="size-3.5 text-primary" />

  return (
    <div
      role="region"
      aria-label={t('快捷指令结果', 'Slash command result')}
      className="wx-pop-in wx-popover-surface mx-auto mb-2 flex w-full max-w-4xl flex-col overflow-hidden rounded-[12px] border border-border bg-popover shadow-md"
    >
      {/* Header bar */}
      <div className="flex items-center justify-between gap-2 border-b border-border bg-sidebar px-3 py-2">
        <div className="flex min-w-0 items-center gap-2">
          <span className="flex size-6 shrink-0 items-center justify-center rounded-[6px] bg-primary/12">
            {headerIcon}
          </span>
          <code className="truncate rounded-[4px] bg-background px-1.5 py-0.5 text-xs font-medium text-foreground">
            {state.command}
          </code>
          <span className="hidden text-[11px] text-muted-foreground sm:inline">{t('仅自己可见', 'Only visible to you')}</span>
          {state.kind === 'ai-reply' && state.model && !state.loading && (
            <Badge variant="secondary" className="hidden h-5 px-1.5 text-[10px] font-normal md:inline-flex">
              {[
                state.model,
                state.historyCount !== undefined ? t('{n} 条上下文', '{n} msgs', {n: state.historyCount}) : '',
                state.imageCount ? t('{n} 张图', '{n} img', {n: state.imageCount}) : '',
                state.docCount ? t('{n} 份文档', '{n} doc', {n: state.docCount}) : '',
                state.supportsVision === false ? t('纯文本模式', 'Text only') : '',
              ].filter(Boolean).join(' · ')}
            </Badge>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {state.kind === 'ai-reply' && !state.loading && (
            <>
              <div className="hidden items-center gap-0.5 rounded-lg border border-border/70 bg-background/60 p-0.5 sm:flex">
                {[10, 20, 50].map(n => (
                  <button
                    key={n}
                    type="button"
                    onClick={() => onRunAi(state.prompt, n, {mode: state.mode, focusMessage: state.focusMessage})}
                    className={cn(
                      'rounded-md px-1.5 py-0.5 text-[10px] tabular-nums transition-colors',
                      (state.limit || state.contextLimit) === n
                        ? 'bg-primary text-primary-foreground'
                        : 'text-muted-foreground hover:bg-muted hover:text-foreground',
                    )}
                    title={t('读取最近 {n} 条聊天记录重新生成', 'Regenerate with last {n} messages', {n})}
                  >
                    {t('{n}条', '{n}', {n})}
                  </button>
                ))}
              </div>
              <Button
                type="button"
                variant="ghost"
                size="icon"
                className="size-6 rounded-lg"
                title={t('重新生成', 'Regenerate')}
                aria-label={t('重新生成 AI 结果', 'Regenerate AI result')}
                onClick={() => onRunAi(state.prompt, state.limit, {mode: state.mode, focusMessage: state.focusMessage})}
              >
                <RefreshCw className="size-3.5" />
              </Button>
            </>
          )}
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="size-6 rounded-lg"
            aria-label={t('关闭指令结果', 'Close command panel')}
            onClick={onClose}
          >
            <X className="size-3.5" />
          </Button>
        </div>
      </div>

      {/* Body */}
      <div className="wx-scroll max-h-80 overflow-y-auto p-3">
        {state.kind === 'ai-reply' && (
          <div className="flex flex-col gap-2.5">
            {/* Quick presets + optional focused message pill */}
            <div className="flex flex-wrap items-center gap-1.5">
              {AI_PRESETS.map(preset => {
                const presetPrompt = isEn ? preset.enPrompt : preset.prompt
                return (
                <button
                  key={preset.label}
                  type="button"
                  disabled={state.loading}
                  onClick={() => onRunAi(presetPrompt, state.limit, {mode: preset.mode, focusMessage: state.focusMessage})}
                  className={cn(
                    'rounded-[6px] border px-2 py-0.5 text-[11px] transition-colors disabled:opacity-50',
                    state.prompt === presetPrompt && state.mode === preset.mode
                      ? 'border-primary/45 bg-primary/12 font-medium text-primary'
                      : 'border-border bg-background text-muted-foreground hover:border-primary/35 hover:text-foreground',
                  )}
                >
                  {isEn ? preset.enLabel : preset.label}
                </button>
                )
              })}
            </div>

            {state.focusMessage && (
              <div className="flex items-center justify-between gap-2 rounded-xl border border-primary/25 bg-primary/8 px-2.5 py-1.5 text-xs">
                <span className="inline-flex min-w-0 items-center gap-1.5 text-foreground/90">
                  <FileText className="size-3.5 shrink-0 text-primary" />
                  <span className="truncate">{t('重点消息：', 'Focused: ')}{describeFocusMessage(state.focusMessage)}</span>
                </span>
                <button
                  type="button"
                  disabled={state.loading}
                  onClick={() => onRunAi(state.prompt, state.limit, {mode: state.mode, focusMessage: null})}
                  className="shrink-0 rounded-md px-1.5 py-0.5 text-[11px] text-muted-foreground hover:bg-background/70 hover:text-foreground"
                >
                  {t('取消锁定', 'Clear focus')}
                </button>
              </div>
            )}

            {state.loading ? (
              <div className="flex items-center gap-2 py-4 text-xs text-muted-foreground">
                <Spinner className="size-4" />
                <span>
                  {state.mode === 'analyze'
                    ? t('正在读取聊天上下文、图片与文档进行分析…', 'Analyzing chat history, images, and documents…')
                    : t('正在结合聊天风格生成 3 条自然回复建议…', 'Generating 3 natural reply suggestions…')}
                </span>
              </div>
            ) : state.error ? (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-destructive/30 bg-destructive/10 px-3 py-2.5 text-xs text-destructive">
                <span>{state.error}</span>
                {state.errorCode === 'aiNotConfigured' && onOpenSettings && (
                  <Button type="button" variant="outline" size="sm" className="h-7 rounded-lg text-xs" onClick={onOpenSettings}>
                    <Settings className="size-3.5" /> {t('前往 AI 配置', 'Configure AI')}
                  </Button>
                )}
              </div>
            ) : state.mode === 'analyze' ? (
              <>
                <div className="flex flex-col gap-2 rounded-xl border border-border/75 bg-background/75 p-3">
                  <div className="whitespace-pre-wrap break-words text-[13px] leading-relaxed text-foreground">
                    {state.rawText || state.suggestions.join('\n') || t('AI 未返回文本内容。', 'AI returned no text.')}
                  </div>
                  <div className="flex flex-wrap items-center justify-end gap-1.5 border-t border-border/60 pt-2">
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="h-7 gap-1 rounded-lg px-2 text-xs text-muted-foreground hover:text-foreground"
                      onClick={() => copyText(state.rawText || state.suggestions.join('\n'), -1)}
                    >
                      {copiedIdx === -1 ? <Check className="size-3.5 text-success" /> : <Copy className="size-3.5" />}
                      {copiedIdx === -1 ? t('已复制', 'Copied') : t('复制全文', 'Copy All')}
                    </Button>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      className="h-7 gap-1 rounded-lg px-2.5 text-xs"
                      onClick={() => onFillInput(state.rawText || state.suggestions.join('\n'))}
                    >
                      {t('填入输入框', 'Insert into input')}
                    </Button>
                  </div>
                </div>

                {/* Follow-up question / refinement bar */}
                <form
                  className="flex items-center gap-1.5 pt-0.5"
                  onSubmit={e => {
                    e.preventDefault()
                    onRunAi(refineInput.trim(), state.limit, {mode: 'auto', focusMessage: state.focusMessage})
                  }}
                >
                  <Input
                    value={refineInput}
                    onChange={e => setRefineInput(e.target.value)}
                    placeholder={t('继续追问或换个要求（如：提取待办、帮我草拟回复）…', 'Ask a follow-up or adjust prompt (e.g. list tasks, draft a reply)…')}
                    className="h-8 flex-1 rounded-xl bg-background/70 text-xs"
                  />
                  <Button type="submit" size="sm" variant="outline" className="h-8 shrink-0 rounded-xl px-2.5 text-xs">
                    <Sparkles className="size-3.5" /> {t('提问', 'Ask')}
                  </Button>
                </form>
              </>
            ) : (
              <>
                <div className="flex flex-col gap-1.5">
                  {(state.suggestions.length ? state.suggestions : [state.rawText]).filter(Boolean).map((text, idx) => (
                    <div
                      key={`${idx}-${text.slice(0, 24)}`}
                      className="group flex items-start gap-2 rounded-xl border border-border/75 bg-background/70 p-2.5 transition-colors hover:border-primary/40 hover:bg-primary/5"
                    >
                      <button
                        type="button"
                        onClick={() => onFillInput(text)}
                        title={t('点击填入输入框', 'Click to insert into input')}
                        className="min-w-0 flex-1 text-left text-[13px] leading-relaxed text-foreground whitespace-pre-wrap break-words focus-visible:outline-none"
                      >
                        {text}
                      </button>
                      <div className="flex shrink-0 items-center gap-1 pt-0.5">
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="size-7 rounded-lg text-muted-foreground hover:text-foreground"
                          title={t('复制', 'Copy')}
                          aria-label={t('复制建议', 'Copy suggestion')}
                          onClick={() => copyText(text, idx)}
                        >
                          {copiedIdx === idx ? <Check className="size-3.5 text-success" /> : <Copy className="size-3.5" />}
                        </Button>
                        <Button
                          type="button"
                          variant="secondary"
                          size="sm"
                          className="h-7 gap-1 rounded-lg px-2 text-[11px]"
                          disabled={!online}
                          title={t('直接发送到微信', 'Send directly to WeChat')}
                          onClick={() => onDirectSend(text)}
                        >
                          <Send className="size-3" /> {t('发送', 'Send')}
                        </Button>
                      </div>
                    </div>
                  ))}
                </div>

                {/* Quick refinement bar */}
                <form
                  className="flex items-center gap-1.5 pt-0.5"
                  onSubmit={e => {
                    e.preventDefault()
                    onRunAi(refineInput.trim(), state.limit, {mode: 'auto', focusMessage: state.focusMessage})
                  }}
                >
                  <Input
                    value={refineInput}
                    onChange={e => setRefineInput(e.target.value)}
                    placeholder={t('补充要求（如：委婉拒绝、更正式、总结文档、分析截图）…', 'Add instructions (e.g. polite decline, more formal, summarize)…')}
                    className="h-8 flex-1 rounded-xl bg-background/70 text-xs"
                  />
                  <Button type="submit" size="sm" variant="outline" className="h-8 shrink-0 rounded-xl px-2.5 text-xs">
                    <Sparkles className="size-3.5" /> {t('重新生成', 'Regenerate')}
                  </Button>
                </form>
              </>
            )}
          </div>
        )}

        {state.kind === 'status' && (
          state.loading ? (
            <div className="flex items-center gap-2 py-3 text-xs text-muted-foreground">
              <Spinner className="size-4" /> {t('正在读取运行状态…', 'Checking runtime status…')}
            </div>
          ) : state.error ? (
            <p className="text-xs text-destructive">{state.error}</p>
          ) : (
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
              <div className="flex flex-col gap-1 rounded-xl border border-border/70 bg-background/60 p-2.5">
                <span className="text-[11px] text-muted-foreground">{t('微信会话', 'WeChat Session')}</span>
                <div className="flex items-center gap-1.5">
                  <Badge variant={state.wechat?.online ? 'secondary' : 'outline'} className="text-[11px]">
                    {state.wechat?.online ? t('在线', 'Online') : t('未登录', 'Offline')}
                  </Badge>
                  {state.wechat?.deviceType && (
                    <span className="text-xs text-muted-foreground">{state.wechat.deviceType}</span>
                  )}
                </div>
                {state.wechat?.online && (
                  <span className="truncate text-xs font-medium text-foreground">
                    {state.wechat.nickname || state.wechat.wxid}
                  </span>
                )}
              </div>

              <div className="flex flex-col gap-1 rounded-xl border border-border/70 bg-background/60 p-2.5">
                <span className="text-[11px] text-muted-foreground">{t('Telegram 桥接', 'Telegram Bridge')}</span>
                <Badge variant={state.telegram?.botConnected ? 'secondary' : 'outline'} className="w-fit text-[11px]">
                  {!state.telegram?.enabled
                    ? t('未启用（独立模式）', 'Disabled (Standalone)')
                    : state.telegram.botConnected
                      ? t('Bot 在线', 'Bot Online')
                      : t('后台重连中', 'Reconnecting')}
                </Badge>
                {state.telegram?.enabled && (
                  <span className="truncate text-xs text-muted-foreground">
                    {state.telegram.userAuthorized ? t('个人号已登录', 'User MTProto Signed In') : t('仅 Bot 模式', 'Bot Only')}
                  </span>
                )}
              </div>

              <div className="flex flex-col gap-1 rounded-xl border border-border/70 bg-background/60 p-2.5">
                <span className="text-[11px] text-muted-foreground">{t('AI 助手', 'AI Assistant')}</span>
                <div className="flex items-center gap-1.5">
                  <Badge variant={state.ai?.configured ? 'secondary' : 'outline'} className="text-[11px]">
                    {state.ai?.configured ? t('已配置', 'Configured') : t('未配置', 'Not Configured')}
                  </Badge>
                  {state.ai && (
                    <span className="text-[11px] tabular-nums text-muted-foreground">
                      {t('上下文 {n} 条', '{n} msgs context', {n: state.ai.contextLimit})}
                    </span>
                  )}
                </div>
                {state.ai?.configured && (
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="truncate text-xs font-medium text-foreground">{state.ai.model}</span>
                    {state.ai.supportsVision !== undefined && (
                      <Badge variant="outline" className="h-4 px-1 text-[10px] font-normal">
                        {state.ai.supportsVision ? t('多模态读图', 'Vision') : t('仅纯文本', 'Text Only')}
                      </Badge>
                    )}
                  </div>
                )}
              </div>
            </div>
          )
        )}

        {state.kind === 'qrcode' && (
          state.loading ? (
            <div className="flex items-center gap-2 py-4 text-xs text-muted-foreground">
              <Spinner className="size-4" /> {t('正在获取我的微信二维码名片…', 'Fetching WeChat QR code…')}
            </div>
          ) : state.error ? (
            <p className="text-xs text-destructive">{state.error}</p>
          ) : state.imageUrl ? (
            <div className="flex flex-col items-center gap-2.5 py-1">
              <div className="rounded-xl bg-white p-2 shadow-sm ring-1 ring-border/70">
                <img src={state.imageUrl} alt={t('我的微信二维码名片', 'My WeChat QR Code')} className="size-44 object-contain" />
              </div>
              <Button variant="outline" size="sm" asChild className="h-8 rounded-xl text-xs">
                <a href={state.imageUrl} download="wechat-qrcode.png">
                  <Download className="size-3.5" /> {t('下载二维码名片', 'Download QR Code')}
                </a>
              </Button>
            </div>
          ) : null
        )}

        {state.kind === 'help' && (
          <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
            {SLASH_COMMANDS.filter(cmd => !cmd.groupOnly || isGroup).map(cmd => (
              <button
                key={cmd.name}
                type="button"
                onClick={() => onRunCommandSpec(cmd)}
                className="flex flex-col gap-0.5 rounded-xl border border-border/70 bg-background/60 px-2.5 py-2 text-left transition-colors hover:border-primary/40 hover:bg-primary/5"
              >
                <div className="flex items-center justify-between gap-2">
                  <code className="text-xs font-semibold text-primary">/{cmd.name}</code>
                  {cmd.groupOnly && <Badge variant="outline" className="h-4 px-1 text-[10px]">{t('群聊', 'Group')}</Badge>}
                </div>
                <span className="text-[11px] text-muted-foreground">{slashCommandDescription(cmd)}</span>
              </button>
            ))}
          </div>
        )}

        {state.kind === 'notice' && (
          <div className="flex items-center gap-2 text-xs">
            {state.loading && <Spinner className="size-3.5 shrink-0" />}
            <div className="flex min-w-0 flex-col gap-0.5">
              <span className={cn('font-medium', state.tone === 'error' ? 'text-destructive' : 'text-foreground')}>
                {state.title}
              </span>
              {state.detail && <span className="text-muted-foreground">{state.detail}</span>}
            </div>
          </div>
        )}
      </div>
    </div>
  )
}
