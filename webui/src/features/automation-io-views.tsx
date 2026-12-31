import {useEffect, useMemo, useState} from 'react'
import {copyTextToClipboard} from '@/lib/context-menu'
import {
  ArrowRight,
  Check,
  ChevronDown,
  Copy,
  Eye,
  EyeOff,
  KeyRound,
  Play,
  Plus,
  RotateCcw,
  Send,
  Terminal,
  Trash2,
  Webhook,
} from 'lucide-react'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Badge} from '@/components/ui/badge'
import {Button} from '@/components/ui/button'
import {Collapsible, CollapsibleContent, CollapsibleTrigger} from '@/components/ui/collapsible'
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import {Input} from '@/components/ui/input'
import {Spinner} from '@/components/ui/spinner'
import {Textarea} from '@/components/ui/textarea'
import {request} from '@/lib/api'
import {useI18n} from '@/lib/i18n'
import type {
  AutomationAction,
  AutomationEvent,
  AutomationRule,
  AutomationScope,
} from '@/lib/automation-contracts'
import {
  analyzeScriptIo,
  buildStructuredWebhookEvent,
  buildWebhookSnippet,
  defaultFieldsForContract,
  genericSampleValue,
  kvToObject,
  maskSecretValue,
  objectToKv,
  parseDryRunResult,
  type DryRunResult,
  type KvEntry,
  type WebhookAuthMode,
  type WebhookRequestMode,
} from '@/lib/automation-io'

type ScopeLabelFn = (scope: AutomationScope, allScopes: AutomationScope[]) => string

export function StructuredKvEditor({
  entries,
  onChange,
  allowRawJson = false,
  rawMode = false,
  onRawModeChange,
  rawText = '',
  onRawTextChange,
  suggestedKeys = [],
  keyPlaceholder,
  valuePlaceholder,
  emptyText,
}: {
  entries: KvEntry[]
  onChange: (next: KvEntry[]) => void
  allowRawJson?: boolean
  rawMode?: boolean
  onRawModeChange?: (raw: boolean) => void
  rawText?: string
  onRawTextChange?: (next: string) => void
  suggestedKeys?: string[]
  keyPlaceholder?: string
  valuePlaceholder?: string
  emptyText?: string
}) {
  const {t} = useI18n()
  const existingKeys = useMemo(() => new Set(entries.map(e => e.key.trim()).filter(Boolean)), [entries])
  const unaddedSuggestions = useMemo(
    () => suggestedKeys.filter(k => !existingKeys.has(k)),
    [suggestedKeys, existingKeys],
  )

  const addRow = (key = '', value = '') => {
    onChange([...entries, {id: `row-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`, key, value}])
  }

  const updateRow = (id: string, patch: Partial<KvEntry>) => {
    onChange(entries.map(row => (row.id === id ? {...row, ...patch} : row)))
  }

  const removeRow = (id: string) => {
    onChange(entries.filter(row => row.id !== id))
  }

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        {unaddedSuggestions.length > 0 && !rawMode ? (
          <div className="flex flex-wrap items-center gap-1">
            <span className="text-[11px] text-muted-foreground">{t('快捷添加：', 'Quick add:')}</span>
            {unaddedSuggestions.slice(0, 6).map(k => (
              <button
                key={k}
                type="button"
                onClick={() => addRow(k, genericSampleValue(k))}
                className="cursor-pointer rounded-md border border-dashed border-border/80 bg-background/70 px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground transition-colors hover:border-primary/50 hover:text-foreground"
              >
                + {k}
              </button>
            ))}
          </div>
        ) : <span />}

        {allowRawJson && onRawModeChange && (
          <div className="inline-flex rounded-lg border border-border/70 bg-muted/40 p-0.5 text-[11px]">
            <button
              type="button"
              onClick={() => {
                if (rawMode && rawText) {
                  try {
                    const parsed = JSON.parse(rawText)
                    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
                      onChange(objectToKv(parsed as Record<string, unknown>))
                    }
                  } catch {
                    // keep existing kv entries if JSON is malformed
                  }
                }
                onRawModeChange(false)
              }}
              className={`cursor-pointer rounded-md px-2 py-0.5 transition-colors ${
                !rawMode ? 'bg-background font-medium text-foreground shadow-2xs' : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              {t('表单', 'Form')}
            </button>
            <button
              type="button"
              onClick={() => {
                if (!rawMode && onRawTextChange) {
                  onRawTextChange(JSON.stringify(kvToObject(entries, false), null, 2))
                }
                onRawModeChange(true)
              }}
              className={`cursor-pointer rounded-md px-2 py-0.5 transition-colors ${
                rawMode ? 'bg-background font-medium text-foreground shadow-2xs' : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              JSON
            </button>
          </div>
        )}
      </div>

      {rawMode && onRawTextChange ? (
        <Textarea
          spellCheck={false}
          className="min-h-24 font-mono text-xs"
          value={rawText}
          onChange={e => onRawTextChange(e.target.value)}
          placeholder='{"text": "Hello from Webhook"}'
        />
      ) : (
        <div className="flex flex-col gap-1.5">
          {entries.length === 0 ? (
            <div className="rounded-lg border border-dashed border-border/70 px-3 py-2 text-center text-xs text-muted-foreground">
              {emptyText || t('暂无字段，点击下方添加', 'No fields yet; click below to add')}
            </div>
          ) : (
            entries.map(row => (
              <div key={row.id} className="flex items-center gap-1.5">
                <Input
                  value={row.key}
                  onChange={e => updateRow(row.id, {key: e.target.value})}
                  placeholder={keyPlaceholder || t('字段名', 'Key')}
                  className="h-8 w-36 shrink-0 font-mono text-xs sm:w-44"
                  spellCheck={false}
                />
                <Input
                  value={row.value}
                  onChange={e => updateRow(row.id, {value: e.target.value})}
                  placeholder={valuePlaceholder || t('示例值', 'Value')}
                  className="h-8 min-w-0 flex-1 font-mono text-xs"
                  spellCheck={false}
                />
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  className="size-8 shrink-0 rounded-lg text-muted-foreground hover:text-destructive"
                  aria-label={t('删除字段', 'Remove field')}
                  onClick={() => removeRow(row.id)}
                >
                  <Trash2 className="size-3.5" />
                </Button>
              </div>
            ))
          )}
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="h-7 self-start rounded-lg px-2.5 text-xs"
            onClick={() => addRow()}
          >
            <Plus data-icon="inline-start" className="size-3" />
            {t('添加字段', 'Add Field')}
          </Button>
        </div>
      )}
    </div>
  )
}

export function ScriptIoContractBadges({
  source,
  trigger,
}: {
  source: string
  trigger: AutomationRule['trigger']
}) {
  const {t} = useI18n()
  const contract = useMemo(() => analyzeScriptIo(source, trigger), [source, trigger])
  const primaryInputs = contract.inputs.filter(f => !f.isAlias)
  const aliasInputs = contract.inputs.filter(f => f.isAlias)

  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5 rounded-xl border border-border/60 bg-background/60 px-3 py-2 text-[11px]">
      {trigger === 'webhook.received' && (
        <div className="flex flex-wrap items-center gap-1">
          <span className="font-medium text-muted-foreground">{t('识别入参：', 'Inputs:')}</span>
          {primaryInputs.length > 0 ? (
            primaryInputs.map(f => (
              <Badge key={f.name} variant="secondary" className="h-5 gap-1 px-1.5 font-mono text-[10px]">
                {f.name}
                <span className="text-muted-foreground">
                  {f.sources.length === 2 ? 'body/query' : f.sources[0]}
                </span>
              </Badge>
            ))
          ) : (
            <Badge variant="outline" className="h-5 px-1.5 font-mono text-[10px]">
              text
            </Badge>
          )}
          {aliasInputs.length > 0 && (
            <span className="text-[10px] text-muted-foreground">
              ({t('兼容：', 'aliases: ')}{aliasInputs.map(f => f.name).join(', ')})
            </span>
          )}
          {contract.acceptsPlainText && (
            <Badge variant="outline" className="h-5 px-1.5 text-[10px]">
              {t('支持纯文本', 'text/plain')}
            </Badge>
          )}
        </div>
      )}

      <div className="flex flex-wrap items-center gap-1">
        <span className="font-medium text-muted-foreground">{t('出参动作：', 'Outputs:')}</span>
        {contract.actions.length > 0 ? (
          contract.actions.map(act => (
            <Badge key={act} variant="outline" className="h-5 px-1.5 text-[10px]">
              {actionKindLabel(act, t)}
            </Badge>
          ))
        ) : (
          <span className="text-muted-foreground">{t('无发送动作', 'No actions')}</span>
        )}
        {trigger === 'webhook.received' && contract.returnKeys.length > 0 && (
          <Badge variant="secondary" className="h-5 px-1.5 font-mono text-[10px]">
            JSON {'{'}{contract.returnKeys.slice(0, 5).join(', ')}{contract.returnKeys.length > 5 ? ', …' : ''}{'}'}
          </Badge>
        )}
      </div>
    </div>
  )
}

function actionKindLabel(
  kind: string,
  t: (zh: string, en: string, vars?: Record<string, string | number>) => string,
): string {
  switch (kind) {
    case 'send':
      return t('发送消息', 'Send Message')
    case 'reply':
      return t('回复会话', 'Reply')
    case 'solitaire.join':
      return t('加入接龙', 'Join Solitaire')
    case 'solitaire.create':
      return t('发起接龙', 'Create Solitaire')
    case 'webhook.post':
      return t('外部 Webhook', 'Outbound Webhook')
    case 'state':
      return t('持久化状态', 'State')
    default:
      return kind
  }
}

export function RuleIoSummaryStrip({
  rule,
  scriptSource,
  scopes,
  scopeLabel,
}: {
  rule: AutomationRule
  scriptSource: string
  scopes: AutomationScope[]
  scopeLabel: ScopeLabelFn
}) {
  const {t} = useI18n()
  const contract = useMemo(() => analyzeScriptIo(scriptSource, rule.trigger), [scriptSource, rule.trigger])
  const isWebhook = rule.trigger === 'webhook.received'
  const primaryInputs = contract.inputs.filter(f => !f.isAlias)
  const targetNames = rule.targets.map(s => scopeLabel(s, scopes))
  const listenNames = rule.scopes.map(s => scopeLabel(s, scopes))

  return (
    <div className="flex flex-wrap items-center gap-x-2 gap-y-1.5 rounded-xl border border-border/55 bg-muted/25 px-3 py-2 text-[11px]">
      {/* Input side */}
      <div className="flex flex-wrap items-center gap-1">
        <span className="text-muted-foreground">{t('入参', 'In')}</span>
        {isWebhook ? (
          <>
            {primaryInputs.length > 0 ? (
              primaryInputs.slice(0, 4).map(f => (
                <Badge key={f.name} variant="secondary" className="h-5 gap-1 px-1.5 font-mono text-[10px]">
                  {f.name}
                  <span className="opacity-65">{f.sources.length === 2 ? 'B/Q' : f.sources[0] === 'body' ? 'Body' : 'Query'}</span>
                </Badge>
              ))
            ) : (
              <Badge variant="secondary" className="h-5 px-1.5 font-mono text-[10px]">
                text
              </Badge>
            )}
            {contract.acceptsPlainText && (
              <Badge variant="outline" className="h-5 px-1.5 text-[10px]">
                text/plain
              </Badge>
            )}
          </>
        ) : (
          <>
            {listenNames.length > 0 ? (
              <Badge variant="secondary" className="h-5 max-w-44 truncate px-1.5 text-[10px]">
                {listenNames[0]}{listenNames.length > 1 ? ` +${listenNames.length - 1}` : ''}
              </Badge>
            ) : (
              <Badge variant="outline" className="h-5 px-1.5 text-[10px]">{t('未选会话', 'No chat')}</Badge>
            )}
            {rule.keyword && (
              <Badge variant="outline" className="h-5 px-1.5 font-mono text-[10px]">
                {t('含「{kw}」', '"{kw}"', {kw: rule.keyword})}
              </Badge>
            )}
          </>
        )}
      </div>

      <ArrowRight className="size-3 shrink-0 text-muted-foreground/70" />

      {/* Output side */}
      <div className="flex flex-wrap items-center gap-1">
        <span className="text-muted-foreground">{t('出参', 'Out')}</span>
        {contract.actions.includes('send') && targetNames.length > 0 && (
          <Badge variant="outline" className="h-5 max-w-48 truncate px-1.5 text-[10px]">
            {t('发往', 'Send →')} {targetNames[0]}{targetNames.length > 1 ? ` +${targetNames.length - 1}` : ''}
          </Badge>
        )}
        {contract.actions.filter(a => !(a === 'send' && targetNames.length > 0) && a !== 'state').map(act => (
          <Badge key={act} variant="outline" className="h-5 px-1.5 text-[10px]">
            {actionKindLabel(act, t)}
          </Badge>
        ))}
        {isWebhook && contract.returnKeys.length > 0 && (
          <Badge variant="secondary" className="h-5 px-1.5 font-mono text-[10px]">
            {'{'}{contract.returnKeys.slice(0, 4).join(', ')}{contract.returnKeys.length > 4 ? ', …' : ''}{'}'}
          </Badge>
        )}
        {contract.actions.length === 0 && (!isWebhook || contract.returnKeys.length === 0) && (
          <span className="text-muted-foreground">{t('自定义逻辑', 'Custom')}</span>
        )}
      </div>
    </div>
  )
}

function ActionPreviewItem({
  action,
  scopes,
  scopeLabel,
}: {
  action: AutomationAction
  scopes: AutomationScope[]
  scopeLabel: ScopeLabelFn
}) {
  const {t} = useI18n()
  if (action.kind === 'send' || action.kind === 'reply') {
    const dest = action.kind === 'send' && action.target
      ? scopeLabel(action.target, scopes)
      : t('当前触发会话', 'Current Chat')
    return (
      <div className="flex flex-col gap-1 rounded-xl border border-primary/20 bg-primary/5 px-3 py-2">
        <div className="flex items-center gap-1.5 text-[11px] font-medium text-primary">
          <Send className="size-3 shrink-0" />
          <span>{action.kind === 'send' ? t('发送消息', 'Send Message') : t('回复消息', 'Reply')}</span>
          <span className="text-muted-foreground">→</span>
          <span className="truncate text-foreground">{dest}</span>
        </div>
        <p className="whitespace-pre-wrap break-words rounded-lg bg-background/85 px-2.5 py-1.5 text-xs text-foreground">
          {action.text || ''}
        </p>
      </div>
    )
  }

  if (action.kind === 'webhook.post') {
    return (
      <div className="flex flex-col gap-1 rounded-xl border border-border/75 bg-background/75 px-3 py-2">
        <div className="flex items-center gap-1.5 text-[11px] font-medium">
          <Webhook className="size-3 shrink-0 text-primary" />
          <span>POST</span>
          <code className="truncate font-mono text-[11px] text-muted-foreground">{action.url}</code>
        </div>
        {action.body !== undefined && (
          <pre className="wx-scroll max-h-28 overflow-auto rounded-lg bg-muted/45 p-2 font-mono text-[11px]">
            {typeof action.body === 'string' ? action.body : JSON.stringify(action.body, null, 2)}
          </pre>
        )}
      </div>
    )
  }

  return (
    <div className="flex flex-col gap-1 rounded-xl border border-border/75 bg-background/75 px-3 py-2 text-xs">
      <div className="flex items-center gap-1.5 font-medium">
        <Badge variant="secondary" className="h-5 px-1.5 text-[10px]">
          {actionKindLabel(action.kind, t)}
        </Badge>
        {action.title && <span className="truncate">{action.title}</span>}
      </div>
      {action.entry && <p className="text-muted-foreground">{t('报名内容：', 'Entry: ')}{action.entry}</p>}
    </div>
  )
}

export function StructuredRunResultCard({
  result,
  scopes,
  scopeLabel,
  event,
  statusLabelOverride,
}: {
  result: DryRunResult
  scopes: AutomationScope[]
  scopeLabel: ScopeLabelFn
  event?: AutomationEvent
  statusLabelOverride?: string
}) {
  const {t} = useI18n()
  const [rawOpen, setRawOpen] = useState(false)
  const [copiedResp, setCopiedResp] = useState(false)

  const statusMeta = useMemo(() => {
    if (statusLabelOverride) {
      const isBad = statusLabelOverride === 'failed' || statusLabelOverride === 'unknown'
      const textMap: Record<string, string> = {
        success: t('执行成功', 'Success'),
        preview: t('预览完成', 'Preview'),
        skipped: t('已跳过', 'Skipped'),
        failed: t('执行失败', 'Failed'),
        unknown: t('状态未知', 'Unknown'),
      }
      return {
        label: textMap[statusLabelOverride] || statusLabelOverride,
        variant: (isBad ? 'destructive' : statusLabelOverride === 'skipped' ? 'outline' : 'secondary') as 'destructive' | 'outline' | 'secondary' | 'default',
      }
    }
    if (result.error || !result.ok) {
      return {label: t('执行出错', 'Error'), variant: 'destructive' as const}
    }
    if (!result.matched) {
      return {label: t('未命中触发条件', 'Not Matched'), variant: 'outline' as const}
    }
    return {label: t('模拟成功（未真实发送）', 'Dry-Run OK · No Real Send'), variant: 'default' as const}
  }, [result.error, result.ok, result.matched, statusLabelOverride, t])

  const hasResponse = result.response !== undefined && result.response !== null
  const formattedResponse = useMemo(
    () => (hasResponse ? JSON.stringify(result.response, null, 2) : ''),
    [hasResponse, result.response],
  )

  return (
    <div className="flex flex-col gap-2.5 rounded-xl border border-border/75 bg-card/80 p-3 text-xs">
      {/* Header status row */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1.5">
          <Badge variant={statusMeta.variant} className="h-5 px-2 text-[11px]">
            {statusMeta.label}
          </Badge>
          <span className="text-[11px] text-muted-foreground">
            {t('{n} 个动作', '{n} action(s)', {n: result.actions.length})}
          </span>
        </div>
        <Collapsible open={rawOpen} onOpenChange={setRawOpen}>
          <CollapsibleTrigger asChild>
            <Button type="button" variant="ghost" size="sm" className="h-6 rounded-md px-2 text-[11px] text-muted-foreground">
              {t('原始 JSON', 'Raw JSON')}
              <ChevronDown data-icon="inline-end" className={`size-3 transition-transform ${rawOpen ? 'rotate-180' : ''}`} />
            </Button>
          </CollapsibleTrigger>
        </Collapsible>
      </div>

      {/* Error */}
      {result.error && (
        <Alert variant="destructive" className="py-2">
          <AlertDescription className="font-mono text-xs">{result.error}</AlertDescription>
        </Alert>
      )}

      {/* Optional input summary (used in Run History) */}
      {event && (
        <div className="flex flex-col gap-1 rounded-lg bg-muted/35 px-2.5 py-2">
          <span className="text-[11px] font-medium text-muted-foreground">{t('触发入参', 'Trigger Input')}</span>
          {event.webhook ? (
            <div className="flex flex-col gap-1 font-mono text-[11px]">
              <div className="flex flex-wrap items-center gap-1.5">
                <Badge variant="outline" className="h-4 px-1.5 text-[10px]">{event.webhook.method}</Badge>
                {Object.keys(event.webhook.query || {}).length > 0 && (
                  <span className="text-muted-foreground">
                    query: {JSON.stringify(event.webhook.query)}
                  </span>
                )}
              </div>
              {event.webhook.rawBody && (
                <pre className="wx-scroll max-h-24 overflow-auto whitespace-pre-wrap break-all rounded bg-background/70 px-2 py-1 text-[11px]">
                  {typeof event.webhook.body === 'string'
                    ? event.webhook.body
                    : JSON.stringify(event.webhook.body, null, 2)}
                </pre>
              )}
            </div>
          ) : (
            <div className="flex flex-wrap items-center gap-1.5 text-xs">
              <Badge variant="outline" className="h-4 px-1.5 text-[10px]">{event.sender?.name || event.sender?.id}</Badge>
              <span className="break-words text-foreground">{event.text}</span>
            </div>
          )}
        </div>
      )}

      {/* Actions preview */}
      <div className="flex flex-col gap-1.5">
        <span className="text-[11px] font-medium text-muted-foreground">
          {result.dryRun ? t('拟执行动作', 'Simulated Actions') : t('已执行动作', 'Executed Actions')}
        </span>
        {result.actions.length === 0 ? (
          <p className="rounded-lg border border-dashed border-border/70 px-2.5 py-2 text-[11px] text-muted-foreground">
            {t('本次未产生对外发送动作。', 'No outgoing actions were produced.')}
          </p>
        ) : (
          <div className="flex flex-col gap-1.5">
            {result.actions.map((act, idx) => (
              <ActionPreviewItem key={idx} action={act} scopes={scopes} scopeLabel={scopeLabel} />
            ))}
          </div>
        )}
      </div>

      {/* HTTP JSON Response */}
      {hasResponse && (
        <div className="flex flex-col gap-1">
          <div className="flex items-center justify-between gap-2">
            <span className="text-[11px] font-medium text-muted-foreground">{t('HTTP 返回值 (return)', 'HTTP JSON Response')}</span>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-5 rounded px-1.5 text-[10px]"
              onClick={() => {
                void copyTextToClipboard(formattedResponse, '').then(ok => {
                  if (!ok) return
                  setCopiedResp(true)
                  window.setTimeout(() => setCopiedResp(false), 1800)
                })
              }}
            >
              {copiedResp ? <Check data-icon="inline-start" className="size-3" /> : <Copy data-icon="inline-start" className="size-3" />}
              {t('复制', 'Copy')}
            </Button>
          </div>
          <pre className="wx-scroll max-h-36 overflow-auto rounded-lg border border-border/60 bg-muted/40 p-2.5 font-mono text-[11px] leading-relaxed">
            {formattedResponse}
          </pre>
        </div>
      )}

      {/* Console logs */}
      {result.logs.length > 0 && (
        <div className="flex flex-col gap-1">
          <span className="text-[11px] font-medium text-muted-foreground">{t('运行日志', 'Logs')}</span>
          <div className="flex flex-col gap-0.5 rounded-lg bg-muted/35 px-2.5 py-1.5 font-mono text-[11px] text-muted-foreground">
            {result.logs.map((line, i) => (
              <div key={i} className="break-words">{line}</div>
            ))}
          </div>
        </div>
      )}

      {/* Raw JSON collapsible */}
      {rawOpen && (
        <Textarea
          aria-label={t('原始 JSON', 'Raw JSON')}
          readOnly
          className="min-h-32 font-mono text-[11px]"
          value={JSON.stringify(result.raw, null, 2)}
        />
      )}
    </div>
  )
}

export function WebhookPlaygroundDialog({
  open,
  onOpenChange,
  rule,
  scriptSource,
  scopes,
  scopeLabel,
  token,
  busy,
  onRotateSecret,
  onCopyNotice,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  rule: AutomationRule | null
  scriptSource: string
  scopes: AutomationScope[]
  scopeLabel: ScopeLabelFn
  token: string
  busy: boolean
  onRotateSecret: (ruleId: string) => void
  onCopyNotice: (msg: string) => void
}) {
  const {t} = useI18n()
  const contract = useMemo(() => analyzeScriptIo(scriptSource, 'webhook.received'), [scriptSource])

  const [reqMode, setReqMode] = useState<WebhookRequestMode>('json')
  const [authMode, setAuthMode] = useState<WebhookAuthMode>('bearer')
  const [fields, setFields] = useState<KvEntry[]>([])
  const [rawJsonMode, setRawJsonMode] = useState(false)
  const [rawJsonText, setRawJsonText] = useState('{}')
  const [plainText, setPlainText] = useState('Hello from Webhook')
  const [showSecret, setShowSecret] = useState(false)
  const [copiedKey, setCopiedKey] = useState('')
  const [testing, setTesting] = useState(false)
  const [testError, setTestError] = useState('')
  const [dryRunResult, setDryRunResult] = useState<DryRunResult | null>(null)

  const resetToInferred = () => {
    const hasBody = contract.inputs.some(f => !f.isAlias && f.sources.includes('body'))
    const hasQueryOnly = !hasBody && contract.inputs.some(f => !f.isAlias && f.sources.includes('query'))
    const initialMode: WebhookRequestMode = hasQueryOnly ? 'query' : 'json'
    const initFields = defaultFieldsForContract(contract, initialMode)
    setReqMode(initialMode)
    setFields(initFields)
    setRawJsonMode(false)
    setRawJsonText(JSON.stringify(kvToObject(initFields, false), null, 2))
    setPlainText(initFields[0]?.value || 'Hello from Webhook')
    setTestError('')
    setDryRunResult(null)
  }

  useEffect(() => {
    if (open && rule) {
      resetToInferred()
      setAuthMode('bearer')
      setShowSecret(false)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, rule?.id, scriptSource])

  const baseUrl = useMemo(() => {
    if (!rule?.webhook) return ''
    const origin = typeof window === 'undefined' ? '' : window.location.origin
    return `${origin}/api/webhooks/${rule.webhook.id}`
  }, [rule])

  const secret = rule?.webhook?.secret || ''

  const snippetDisplay = useMemo(
    () =>
      buildWebhookSnippet({
        baseUrl,
        secret,
        mode: reqMode,
        authMode,
        fields,
        plainText,
        rawJson: reqMode === 'json' && rawJsonMode ? rawJsonText : undefined,
        maskSecret: !showSecret,
      }),
    [baseUrl, secret, reqMode, authMode, fields, plainText, rawJsonMode, rawJsonText, showSecret],
  )

  const snippetCopy = useMemo(
    () =>
      buildWebhookSnippet({
        baseUrl,
        secret,
        mode: reqMode,
        authMode,
        fields,
        plainText,
        rawJson: reqMode === 'json' && rawJsonMode ? rawJsonText : undefined,
        maskSecret: false,
      }),
    [baseUrl, secret, reqMode, authMode, fields, plainText, rawJsonMode, rawJsonText],
  )

  const copyValue = (key: string, value: string, label: string) => {
    void copyTextToClipboard(value, '').then(ok => {
      if (!ok) return
      setCopiedKey(key)
      onCopyNotice(label)
      window.setTimeout(() => setCopiedKey(prev => (prev === key ? '' : prev)), 1800)
    })
  }

  const runDryTest = async () => {
    if (!rule || testing) return
    setTesting(true)
    setTestError('')
    try {
      if (reqMode === 'json' && rawJsonMode) {
        try {
          JSON.parse(rawJsonText.trim() || '{}')
        } catch {
          throw new Error(t('JSON 请求体格式有误', 'Invalid JSON request body'))
        }
      }
      const ev = buildStructuredWebhookEvent({
        webhookId: rule.webhook?.id || 'test',
        method: snippetCopy.method,
        query: snippetCopy.query,
        body: snippetCopy.body,
        rawBody: snippetCopy.rawBody,
        headers: snippetCopy.headers,
      })
      const raw = await request('/api/automation/test', token, {
        method: 'POST',
        body: JSON.stringify({
          id: rule.id,
          source: scriptSource,
          event: ev,
          rule: {
            name: rule.name,
            scriptId: rule.scriptId,
            enabled: true,
            mode: 'preview',
            scopes: [],
            targets: rule.targets,
            permissions: rule.permissions,
            trigger: rule.trigger,
            keyword: rule.keyword,
            senders: rule.senders,
            params: rule.params || {},
            cooldownSeconds: rule.cooldownSeconds,
            maxActionsPerDay: rule.maxActionsPerDay,
          },
        }),
      })
      setDryRunResult(parseDryRunResult(raw))
    } catch (e) {
      setTestError(e instanceof Error ? e.message : t('模拟测试失败', 'Dry-run test failed'))
    } finally {
      setTesting(false)
    }
  }

  if (!rule || !rule.webhook) return null

  const suggestedKeys = contract.inputs.map(f => f.name)

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="wx-scroll max-h-[90dvh] overflow-y-auto rounded-2xl sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Webhook className="size-4 text-primary" />
            <span className="truncate">{rule.name}</span>
          </DialogTitle>
          <DialogDescription>
            {t(
              '填写结构化入参，实时生成准确的 curl 调用命令，并可先模拟运行查看出参与拟发送消息。',
              'Edit structured inputs to generate an exact curl command and dry-run the handler before live calls.',
            )}
          </DialogDescription>
        </DialogHeader>

        <div className="flex flex-col gap-4">
          {/* 1. Endpoint & Auth */}
          <div className="flex flex-col gap-2.5 rounded-xl border border-border/70 bg-muted/25 p-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-xs font-semibold">{t('1. 接口地址与鉴权', '1. Endpoint & Auth')}</span>
              <div className="inline-flex rounded-lg border border-border/70 bg-background/70 p-0.5 text-[11px]">
                {([
                  ['bearer', 'Bearer'],
                  ['header', 'X-Webhook-Secret'],
                  ['query', '?secret='],
                ] as const).map(([mode, label]) => (
                  <button
                    key={mode}
                    type="button"
                    onClick={() => setAuthMode(mode)}
                    className={`cursor-pointer rounded-md px-2 py-0.5 transition-colors ${
                      authMode === mode
                        ? 'bg-primary text-primary-foreground font-medium'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>

            <div className="flex items-center gap-1.5 rounded-lg border border-border/60 bg-background/80 px-2.5 py-1.5">
              <Badge variant="outline" className="h-5 shrink-0 px-1.5 font-mono text-[10px]">
                {snippetDisplay.method}
              </Badge>
              <code className="min-w-0 flex-1 truncate font-mono text-[11px]">{baseUrl}</code>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-6 shrink-0 rounded-md px-2 text-[11px]"
                onClick={() => copyValue('ep-url', snippetCopy.url, t('已复制请求 URL', 'Request URL copied'))}
              >
                {copiedKey === 'ep-url' ? <Check data-icon="inline-start" className="size-3" /> : <Copy data-icon="inline-start" className="size-3" />}
                URL
              </Button>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border/60 bg-background/80 px-2.5 py-1.5 text-[11px]">
              <div className="flex min-w-0 flex-1 items-center gap-1.5">
                <span className="shrink-0 text-muted-foreground">{t('密钥', 'Secret')}</span>
                <code className="truncate font-mono text-[11px]">
                  {showSecret ? secret : maskSecretValue(secret)}
                </code>
              </div>
              <div className="flex shrink-0 items-center gap-1">
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  className="size-6 rounded-md"
                  aria-label={showSecret ? t('隐藏密钥', 'Hide secret') : t('显示密钥', 'Show secret')}
                  onClick={() => setShowSecret(v => !v)}
                >
                  {showSecret ? <EyeOff className="size-3" /> : <Eye className="size-3" />}
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-6 rounded-md px-2 text-[11px]"
                  onClick={() => copyValue('ep-secret', secret, t('已复制 Webhook 密钥', 'Webhook secret copied'))}
                >
                  {copiedKey === 'ep-secret' ? <Check data-icon="inline-start" className="size-3" /> : <Copy data-icon="inline-start" className="size-3" />}
                  {t('复制', 'Copy')}
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-6 rounded-md px-2 text-[11px] text-muted-foreground hover:text-foreground"
                  disabled={busy}
                  onClick={() => onRotateSecret(rule.id)}
                >
                  <KeyRound data-icon="inline-start" className="size-3" />
                  {t('轮换', 'Rotate')}
                </Button>
              </div>
            </div>
          </div>

          {/* 2. Structured Inputs */}
          <div className="flex flex-col gap-2.5 rounded-xl border border-border/70 bg-muted/25 p-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-xs font-semibold">{t('2. 结构化入参', '2. Structured Input')}</span>
              <div className="flex items-center gap-1.5">
                <div className="inline-flex rounded-lg border border-border/70 bg-background/70 p-0.5 text-[11px]">
                  {([
                    ['json', 'JSON POST'],
                    ['query', 'GET Query'],
                    ['text', t('纯文本 POST', 'Text POST')],
                  ] as const).map(([mode, label]) => (
                    <button
                      key={mode}
                      type="button"
                      onClick={() => setReqMode(mode)}
                      className={`cursor-pointer rounded-md px-2 py-0.5 transition-colors ${
                        reqMode === mode
                          ? 'bg-primary text-primary-foreground font-medium'
                          : 'text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      {label}
                    </button>
                  ))}
                </div>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  className="size-6 rounded-md text-muted-foreground"
                  title={t('恢复推荐入参', 'Reset to inferred fields')}
                  aria-label={t('恢复推荐入参', 'Reset to inferred fields')}
                  onClick={resetToInferred}
                >
                  <RotateCcw className="size-3" />
                </Button>
              </div>
            </div>

            <ScriptIoContractBadges source={scriptSource} trigger={rule.trigger} />

            {reqMode === 'text' ? (
              <Textarea
                className="min-h-20 font-mono text-xs"
                value={plainText}
                onChange={e => setPlainText(e.target.value)}
                placeholder={t('输入要 POST 的纯文本内容…', 'Enter plain-text request body…')}
              />
            ) : (
              <StructuredKvEditor
                entries={fields}
                onChange={setFields}
                allowRawJson={reqMode === 'json'}
                rawMode={reqMode === 'json' && rawJsonMode}
                onRawModeChange={setRawJsonMode}
                rawText={rawJsonText}
                onRawTextChange={setRawJsonText}
                suggestedKeys={suggestedKeys}
                keyPlaceholder={reqMode === 'query' ? t('Query 参数名', 'Query param') : t('JSON 字段名', 'JSON field')}
                valuePlaceholder={t('参数值', 'Value')}
              />
            )}
          </div>

          {/* 3. Live Synchronized curl Command */}
          <div className="flex flex-col gap-2 rounded-xl border border-border/70 bg-muted/25 p-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="flex items-center gap-1.5 text-xs font-semibold">
                <Terminal className="size-3.5 text-primary" />
                {t('3. 实时调用命令（随上方入参同步更新）', '3. Live curl Command (Synced with Inputs)')}
              </span>
              <Button
                type="button"
                size="sm"
                className="h-7 rounded-lg px-2.5 text-xs"
                onClick={() => copyValue('pg-curl', snippetCopy.curl, t('已复制 curl 命令（含完整密钥）', 'curl command copied'))}
              >
                {copiedKey === 'pg-curl' ? <Check data-icon="inline-start" className="size-3.5" /> : <Copy data-icon="inline-start" className="size-3.5" />}
                {t('复制 curl', 'Copy curl')}
              </Button>
            </div>
            <pre className="wx-scroll max-h-40 overflow-auto whitespace-pre-wrap break-all rounded-lg border border-border/60 bg-background/85 p-2.5 font-mono text-[11px] leading-relaxed">
              {snippetDisplay.curl}
            </pre>
          </div>

          {/* 4. Dry-Run & Structured Output */}
          <div className="flex flex-col gap-2.5 rounded-xl border border-border/70 bg-muted/25 p-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-col gap-0.5">
                <span className="text-xs font-semibold">{t('4. 模拟运行与结构化出参', '4. Dry-Run & Structured Output')}</span>
                <span className="text-[11px] text-muted-foreground">
                  {t('在沙箱内试跑当前入参，预览将发出的消息和返回 JSON，不会真实发送。', 'Runs your handler in the sandbox with these inputs—no real messages are sent.')}
                </span>
              </div>
              <Button
                type="button"
                variant="secondary"
                size="sm"
                className="h-8 shrink-0 rounded-lg px-3 text-xs"
                disabled={testing}
                onClick={() => void runDryTest()}
              >
                {testing ? <Spinner className="size-3.5" /> : <Play data-icon="inline-start" className="size-3.5" />}
                {t('模拟运行', 'Run Dry-Run')}
              </Button>
            </div>

            {testError && (
              <Alert variant="destructive" className="py-2">
                <AlertDescription className="text-xs">{testError}</AlertDescription>
              </Alert>
            )}

            {dryRunResult && (
              <StructuredRunResultCard
                result={dryRunResult}
                scopes={scopes}
                scopeLabel={scopeLabel}
              />
            )}
          </div>
        </div>

        <DialogFooter>
          <DialogClose asChild>
            <Button variant="outline">{t('关闭', 'Close')}</Button>
          </DialogClose>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
