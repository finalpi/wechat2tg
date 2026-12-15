import {useEffect, useState} from 'react'
import {
  Activity,
  AlertCircle,
  Check,
  CheckCircle2,
  Copy,
  Download,
  HelpCircle,
  QrCode,
  RefreshCw,
  Send,
  Settings,
  Sparkles,
  Terminal,
  X,
} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Badge} from '@/components/ui/badge'
import {Input} from '@/components/ui/input'
import {Spinner} from '@/components/ui/spinner'
import {SLASH_COMMANDS, type SlashCommandSpec} from '@/lib/slash-commands'
import type {AiStatusResult, TelegramAuthStatus, WechatAuthStatus} from '@/lib/messages-api'
import {cn} from '@/lib/utils'

export type SlashDockState =
  | {
      kind: 'ai-reply'
      command: string
      loading: boolean
      prompt: string
      limit?: number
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
  onRunAi: (prompt: string, limit?: number) => void
  onRunCommandSpec: (spec: SlashCommandSpec) => void
  onOpenSettings?: () => void
}) {
  const [copiedIdx, setCopiedIdx] = useState<number | null>(null)
  const [refineInput, setRefineInput] = useState('')

  useEffect(() => {
    setCopiedIdx(null)
    if (state.kind === 'ai-reply' && !state.loading) {
      setRefineInput(state.prompt || '')
    }
  }, [state])

  const copyText = (text: string, idx: number) => {
    void navigator.clipboard?.writeText(text).then(() => {
      setCopiedIdx(idx)
      window.setTimeout(() => setCopiedIdx(prev => prev === idx ? null : prev), 1800)
    }).catch(() => undefined)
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
      aria-label="快捷指令结果"
      className="mb-2 flex flex-col overflow-hidden rounded-2xl border border-border/80 bg-card/95 shadow-md ring-1 ring-primary/10 backdrop-blur-md"
    >
      {/* Header bar */}
      <div className="flex items-center justify-between gap-2 border-b border-border/70 bg-muted/35 px-3 py-2">
        <div className="flex min-w-0 items-center gap-2">
          <span className="flex size-6 shrink-0 items-center justify-center rounded-lg bg-primary/12">
            {headerIcon}
          </span>
          <code className="truncate rounded-md bg-background/70 px-1.5 py-0.5 text-xs font-medium text-foreground">
            {state.command}
          </code>
          <span className="hidden text-[11px] text-muted-foreground sm:inline">仅自己可见</span>
          {state.kind === 'ai-reply' && state.model && !state.loading && (
            <Badge variant="secondary" className="hidden h-5 px-1.5 text-[10px] font-normal md:inline-flex">
              {[
                state.model,
                state.historyCount !== undefined ? `${state.historyCount} 条上下文` : '',
                state.imageCount ? `${state.imageCount} 张图` : '',
                state.docCount ? `${state.docCount} 份文档` : '',
                state.supportsVision === false ? '纯文本模式' : '',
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
                    onClick={() => onRunAi(state.prompt, n)}
                    className={cn(
                      'rounded-md px-1.5 py-0.5 text-[10px] tabular-nums transition-colors',
                      (state.limit || state.contextLimit) === n
                        ? 'bg-primary text-primary-foreground'
                        : 'text-muted-foreground hover:bg-muted hover:text-foreground',
                    )}
                    title={`读取最近 ${n} 条聊天记录重新生成`}
                  >
                    {n}条
                  </button>
                ))}
              </div>
              <Button
                type="button"
                variant="ghost"
                size="icon"
                className="size-6 rounded-lg"
                title="换一批建议"
                aria-label="重新生成 AI 建议"
                onClick={() => onRunAi(state.prompt, state.limit)}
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
            aria-label="关闭指令结果"
            onClick={onClose}
          >
            <X className="size-3.5" />
          </Button>
        </div>
      </div>

      {/* Body */}
      <div className="wx-scroll max-h-72 overflow-y-auto p-3">
        {state.kind === 'ai-reply' && (
          <div className="flex flex-col gap-2.5">
            {state.loading ? (
              <div className="flex items-center gap-2 py-4 text-xs text-muted-foreground">
                <Spinner className="size-4" />
                <span>正在结合最近聊天记录生成回复建议…</span>
              </div>
            ) : state.error ? (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-destructive/30 bg-destructive/10 px-3 py-2.5 text-xs text-destructive">
                <span>{state.error}</span>
                {state.errorCode === 'aiNotConfigured' && onOpenSettings && (
                  <Button type="button" variant="outline" size="sm" className="h-7 rounded-lg text-xs" onClick={onOpenSettings}>
                    <Settings className="size-3.5" /> 前往 AI 配置
                  </Button>
                )}
              </div>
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
                        title="点击填入输入框"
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
                          title="复制"
                          aria-label="复制建议"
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
                          title="直接发送到微信"
                          onClick={() => onDirectSend(text)}
                        >
                          <Send className="size-3" /> 发送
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
                    onRunAi(refineInput.trim(), state.limit)
                  }}
                >
                  <Input
                    value={refineInput}
                    onChange={e => setRefineInput(e.target.value)}
                    placeholder="补充要求（如：委婉拒绝、更正式、用英语、总结要点）…"
                    className="h-8 flex-1 rounded-xl bg-background/70 text-xs"
                  />
                  <Button type="submit" size="sm" variant="outline" className="h-8 shrink-0 rounded-xl px-2.5 text-xs">
                    <Sparkles className="size-3.5" /> 重新生成
                  </Button>
                </form>
              </>
            )}
          </div>
        )}

        {state.kind === 'status' && (
          state.loading ? (
            <div className="flex items-center gap-2 py-3 text-xs text-muted-foreground">
              <Spinner className="size-4" /> 正在读取运行状态…
            </div>
          ) : state.error ? (
            <p className="text-xs text-destructive">{state.error}</p>
          ) : (
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
              <div className="flex flex-col gap-1 rounded-xl border border-border/70 bg-background/60 p-2.5">
                <span className="text-[11px] text-muted-foreground">微信会话</span>
                <div className="flex items-center gap-1.5">
                  <Badge variant={state.wechat?.online ? 'secondary' : 'outline'} className="text-[11px]">
                    {state.wechat?.online ? '在线' : '未登录'}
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
                <span className="text-[11px] text-muted-foreground">Telegram 桥接</span>
                <Badge variant={state.telegram?.botConnected ? 'secondary' : 'outline'} className="w-fit text-[11px]">
                  {!state.telegram?.enabled
                    ? '未启用（独立模式）'
                    : state.telegram.botConnected
                      ? 'Bot 在线'
                      : '后台重连中'}
                </Badge>
                {state.telegram?.enabled && (
                  <span className="truncate text-xs text-muted-foreground">
                    {state.telegram.userAuthorized ? '个人号已登录' : '仅 Bot 模式'}
                  </span>
                )}
              </div>

              <div className="flex flex-col gap-1 rounded-xl border border-border/70 bg-background/60 p-2.5">
                <span className="text-[11px] text-muted-foreground">AI 助手</span>
                <div className="flex items-center gap-1.5">
                  <Badge variant={state.ai?.configured ? 'secondary' : 'outline'} className="text-[11px]">
                    {state.ai?.configured ? '已配置' : '未配置'}
                  </Badge>
                  {state.ai && (
                    <span className="text-[11px] tabular-nums text-muted-foreground">
                      上下文 {state.ai.contextLimit} 条
                    </span>
                  )}
                </div>
                {state.ai?.configured && (
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="truncate text-xs font-medium text-foreground">{state.ai.model}</span>
                    {state.ai.supportsVision !== undefined && (
                      <Badge variant="outline" className="h-4 px-1 text-[10px] font-normal">
                        {state.ai.supportsVision ? '多模态读图' : '仅纯文本'}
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
              <Spinner className="size-4" /> 正在获取我的微信二维码名片…
            </div>
          ) : state.error ? (
            <p className="text-xs text-destructive">{state.error}</p>
          ) : state.imageUrl ? (
            <div className="flex flex-col items-center gap-2.5 py-1">
              <div className="rounded-xl bg-white p-2 shadow-sm ring-1 ring-border/70">
                <img src={state.imageUrl} alt="我的微信二维码名片" className="size-44 object-contain" />
              </div>
              <Button variant="outline" size="sm" asChild className="h-8 rounded-xl text-xs">
                <a href={state.imageUrl} download="wechat-qrcode.png">
                  <Download className="size-3.5" /> 下载二维码名片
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
                  {cmd.groupOnly && <Badge variant="outline" className="h-4 px-1 text-[10px]">群聊</Badge>}
                </div>
                <span className="text-[11px] text-muted-foreground">{cmd.description}</span>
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
