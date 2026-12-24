import {useEffect, useMemo, useRef, useState} from 'react'
import {
  Check,
  ChevronDown,
  Code2,
  Copy,
  KeyRound,
  MessageSquare,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  Send,
  Sparkles,
  Terminal,
  Trash2,
  Webhook,
} from 'lucide-react'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Badge} from '@/components/ui/badge'
import {Button} from '@/components/ui/button'
import {Card, CardContent, CardDescription, CardHeader, CardTitle} from '@/components/ui/card'
import {Collapsible, CollapsibleContent, CollapsibleTrigger} from '@/components/ui/collapsible'
import {Dialog, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle} from '@/components/ui/dialog'
import {Field, FieldDescription, FieldGroup, FieldLabel} from '@/components/ui/field'
import {Input} from '@/components/ui/input'
import {Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue} from '@/components/ui/select'
import {Spinner} from '@/components/ui/spinner'
import {Switch} from '@/components/ui/switch'
import {Tabs, TabsContent, TabsList, TabsTrigger} from '@/components/ui/tabs'
import {Textarea} from '@/components/ui/textarea'
import {request} from '@/lib/api'
import {tr, useI18n} from '@/lib/i18n'
import {appConfirm} from '@/lib/app-feedback'
import type {
  AutomationEvent,
  AutomationRule,
  AutomationRun,
  AutomationScope,
  AutomationScript,
  Permission,
  RuleInput,
} from '@/lib/automation-contracts'
import {
  analyzeScriptIo,
  buildSmartWebhookCurl,
  buildStructuredMessageEvent,
  buildStructuredWebhookEvent,
  buildWebhookSnippet,
  defaultFieldsForContract,
  kvToObject,
  objectToKv,
  parseDryRunResult,
  type DryRunResult,
  type KvEntry,
  type WebhookRequestMode,
} from '@/lib/automation-io'
import {
  RuleIoSummaryStrip,
  ScriptIoContractBadges,
  StructuredKvEditor,
  StructuredRunResultCard,
  WebhookPlaygroundDialog,
} from '@/features/automation-io-views'

interface Metadata {
  revision: string
  scripts: AutomationScript[]
  rules: AutomationRule[]
  runs: AutomationRun[]
  samples: AutomationEvent[]
  scopes: AutomationScope[]
  available: boolean
  prompt: string
  templates: {
    solitaire: string
    reply: string
    webhook: string
    outboundWebhook: string
  }
}

type TriggerKind = 'webhook.received' | 'message.received' | 'solitaire.received' | 'all'

const scopeKey = (s: AutomationScope) => JSON.stringify([s.source, s.accountId, s.groupId, s.topicId || ''])
const cleanScope = ({source, accountId, groupId, topicId}: AutomationScope): AutomationScope => ({
  source,
  accountId,
  groupId,
  ...(topicId ? {topicId} : {}),
})
const isCompleteScope = (s: AutomationScope) =>
  Boolean(s && ['wechat', 'telegram'].includes(s.source) && s.accountId?.trim() && s.groupId?.trim())

function scopeLabel(scope: AutomationScope, allScopes: AutomationScope[]) {
  const matched = allScopes.find(c => scopeKey(c) === scopeKey(scope))
  const name = matched?.name || scope.name || scope.groupId
  const prefix = scope.source === 'wechat' ? tr('微信', 'WeChat') : 'TG'
  const suffix = scope.topicId ? ` #${scope.topicId}` : ''
  return `${prefix} · ${name}${suffix}`
}

function getLatestSource(script?: AutomationScript): string {
  if (!script) return ''
  return script.versions[script.versions.length - 1]?.source || script.draft || ''
}

function inferPermissions(source: string, trigger: TriggerKind, hasTargets: boolean): Permission[] {
  const perms = new Set<Permission>()
  if (trigger === 'webhook.received' || hasTargets || /\bapi\.send(?:Text)?\s*\(/.test(source)) perms.add('send')
  if (trigger !== 'webhook.received' && /\bapi\.reply(?:Text)?\s*\(/.test(source)) perms.add('reply')
  if (/\bapi\.solitaire\.join\s*\(/.test(source)) perms.add('solitaire.join')
  if (/\bapi\.solitaire\.create\s*\(/.test(source)) perms.add('solitaire.create')
  if (/\bapi\.webhook\.post\s*\(/.test(source)) perms.add('webhook')
  if (/\bapi\.state\.(?:get|set)\s*\(/.test(source)) perms.add('state')
  return [...perms]
}

function parseJsonObject(raw: string): Record<string, unknown> | null {
  try {
    const parsed = JSON.parse(raw)
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : null
  } catch {
    return null
  }
}

function errorLabel(code: string): string {
  const map: Record<string, [string, string]> = {
    scopeRequired: ['请选择至少一个监听会话', 'Select at least one chat to monitor'],
    scopeIncomplete: ['所选会话信息不完整，请重新选择', 'Selected scope is incomplete; please re-select'],
    targetScopeIncomplete: ['目标会话信息不完整，请重新选择', 'Target scope is incomplete; please re-select'],
    scriptRequired: ['请填写函数代码或选择一个已有函数', 'Provide script code or select an existing function'],
    scriptSyntaxError: ['JavaScript 语法有误，请检查代码', 'JavaScript syntax error; please check the code'],
    scriptTooLarge: ['函数代码不能超过 20 KB', 'Script code cannot exceed 20 KB'],
    scopeUnavailable: ['所选会话当前不可用，请刷新列表后重试', 'Selected chat is unavailable; refresh and retry'],
    automationRuntimeUnavailable: ['微信与 Telegram 均未在线，无法启用执行', 'Both WeChat and Telegram are offline'],
    automationValidation: ['配置格式有误，请检查名称、参数或限额', 'Invalid configuration; check name, params, or limits'],
    conflict: ['配置已在其他页面更新，请刷新后重试', 'Configuration changed elsewhere; refresh and retry'],
    scriptInUse: ['该函数正被规则复用，请先取消绑定或删除对应规则', 'This function is still used by a rule'],
    aiNotConfigured: ['请先在「设置 → AI 与语音」配置 AI 接口', 'Configure AI in Settings → AI & Voice first'],
  }
  const pair = map[code]
  return pair ? tr(pair[0], pair[1]) : code
}

function buildWebhookUrl(webhookId: string) {
  const origin = typeof window === 'undefined' ? '' : window.location.origin
  return `${origin}/api/webhooks/${webhookId}`
}

function scopeBadgeText(item: AutomationScope): string {
  if (item.source === 'telegram') return 'TG'
  return item.kind === 'contact' ? tr('好友', 'DM') : tr('微信群', 'Group')
}

function triggerBadgeText(trigger: AutomationRule['trigger']): string {
  if (trigger === 'webhook.received') return 'Webhook'
  if (trigger === 'solitaire.received') return tr('接龙', 'Solitaire')
  return tr('消息', 'Message')
}

function ScopeSelector({
  label,
  hint,
  scopes,
  value,
  onChange,
  onlyWechatGroups = false,
}: {
  label: string
  hint?: string
  scopes: AutomationScope[]
  value: AutomationScope[]
  onChange: (next: AutomationScope[]) => void
  onlyWechatGroups?: boolean
}) {
  const {t} = useI18n()
  const [query, setQuery] = useState('')
  const eligible = useMemo(() => {
    const filtered = scopes.filter(s => {
      if (!isCompleteScope(s)) return false
      if (onlyWechatGroups && (s.source !== 'wechat' || s.kind === 'contact')) return false
      return true
    })
    const merged = new Map<string, AutomationScope>()
    for (const s of value) merged.set(scopeKey(s), s)
    for (const s of filtered) merged.set(scopeKey(s), s)
    return [...merged.values()]
  }, [scopes, value, onlyWechatGroups])

  const shown = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return eligible.slice(0, 60)
    return eligible
      .filter(s => `${s.name || ''} ${s.groupId} ${s.source}`.toLowerCase().includes(q))
      .slice(0, 60)
  }, [eligible, query])

  const toggle = (item: AutomationScope) => {
    const k = scopeKey(item)
    const exists = value.some(v => scopeKey(v) === k)
    onChange(exists ? value.filter(v => scopeKey(v) !== k) : [...value, cleanScope(item)])
  }

  return (
    <Field className="gap-2">
      <div className="flex items-center justify-between gap-2">
        <FieldLabel>{label}</FieldLabel>
        {value.length > 0 && (
          <span className="text-xs text-muted-foreground">
            {t('已选 {n} 个', '{n} selected', {n: value.length})}
          </span>
        )}
      </div>
      {hint && <FieldDescription>{hint}</FieldDescription>}
      {value.length > 0 && (
        <div className="flex flex-wrap gap-1.5">
          {value.map(item => (
            <Badge key={scopeKey(item)} variant="secondary" className="gap-1 pr-1">
              <span className="max-w-44 truncate">{scopeLabel(item, scopes)}</span>
              <button
                type="button"
                className="cursor-pointer rounded px-1 text-muted-foreground hover:text-foreground"
                aria-label={t('移除', 'Remove')}
                onClick={() => toggle(item)}
              >
                ×
              </button>
            </Badge>
          ))}
        </div>
      )}
      <Input
        value={query}
        onChange={e => setQuery(e.target.value)}
        placeholder={t('搜索群聊、好友或文件传输助手…', 'Search groups, contacts, or File Transfer…')}
      />
      <div className="wx-scroll flex max-h-44 flex-col gap-1 overflow-y-auto rounded-xl border border-border/70 bg-background/60 p-1.5">
        {shown.length === 0 ? (
          <p className="px-2 py-3 text-center text-xs text-muted-foreground">
            {t('没有匹配的会话', 'No matching chats')}
          </p>
        ) : (
          shown.map(item => {
            const checked = value.some(v => scopeKey(v) === scopeKey(item))
            return (
              <button
                key={scopeKey(item)}
                type="button"
                onClick={() => toggle(item)}
                className={`flex cursor-pointer items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition-colors active:scale-[0.99] ${
                  checked ? 'bg-primary/12 text-foreground' : 'text-muted-foreground hover:bg-muted/70 hover:text-foreground'
                }`}
              >
                <span className="flex min-w-0 items-center gap-1.5">
                  <Badge variant="outline" className="h-5 shrink-0 px-1.5 text-[10px]">
                    {scopeBadgeText(item)}
                  </Badge>
                  <span className="truncate font-medium text-foreground">
                    {item.name || item.groupId}
                    {item.topicId ? ` #${item.topicId}` : ''}
                  </span>
                </span>
                <span className={`size-4 shrink-0 rounded border flex items-center justify-center ${checked ? 'border-primary bg-primary text-primary-foreground' : 'border-border'}`}>
                  {checked && <Check className="size-3" />}
                </span>
              </button>
            )
          })
        )}
      </div>
    </Field>
  )
}

export function AutomationPanel({token}: {token: string}) {
  const {t, locale} = useI18n()
  const [meta, setMeta] = useState<Metadata | null>(null)
  const [tab, setTab] = useState('rules')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')
  const [copiedKey, setCopiedKey] = useState('')
  const [loadNonce, setLoadNonce] = useState(0)
  const busyRef = useRef(false)

  // Unified Rule Editor modal state (no draft/publish concept)
  const [editorOpen, setEditorOpen] = useState(false)
  const [editingRuleId, setEditingRuleId] = useState('')
  const [ruleName, setRuleName] = useState('')
  const [trigger, setTrigger] = useState<TriggerKind>('webhook.received')
  const [scopes, setScopes] = useState<AutomationScope[]>([])
  const [targets, setTargets] = useState<AutomationScope[]>([])
  const [fnMode, setFnMode] = useState<'inline' | 'reuse'>('inline')
  const [scriptId, setScriptId] = useState('')
  const [scriptSource, setScriptSource] = useState('')
  const [paramsText, setParamsText] = useState('{}')
  const [paramsKv, setParamsKv] = useState<KvEntry[]>([])
  const [paramsRawMode, setParamsRawMode] = useState(false)
  const [keyword, setKeyword] = useState('')
  const [cooldownSeconds, setCooldownSeconds] = useState(3)
  const [maxActionsPerDay, setMaxActionsPerDay] = useState(100)
  const [ruleEnabled, setRuleEnabled] = useState(true)
  const [aiRequirement, setAiRequirement] = useState('')
  const [aiBusy, setAiBusy] = useState(false)
  const [moreOpen, setMoreOpen] = useState(false)
  const [testOpen, setTestOpen] = useState(false)
  const [testRawMode, setTestRawMode] = useState(false)
  const [testInput, setTestInput] = useState('')
  const [testWhMode, setTestWhMode] = useState<WebhookRequestMode>('json')
  const [testWhFields, setTestWhFields] = useState<KvEntry[]>([])
  const [testWhPlainText, setTestWhPlainText] = useState('Hello from Webhook')
  const [testSenderName, setTestSenderName] = useState('')
  const [testMsgText, setTestMsgText] = useState('')
  const [testSolTitle, setTestSolTitle] = useState('')
  const [testResult, setTestResult] = useState<DryRunResult | null>(null)

  // Webhook Playground modal state (directly from a rule card)
  const [playgroundRuleId, setPlaygroundRuleId] = useState('')

  // Reusable Function Editor state (in Functions tab — save directly, no drafts)
  const [fnDialogOpen, setFnDialogOpen] = useState(false)
  const [editingFnId, setEditingFnId] = useState('')
  const [fnName, setFnName] = useState('')
  const [fnCode, setFnCode] = useState('')
  const [fnAiReq, setFnAiReq] = useState('')

  useEffect(() => {
    const controller = new AbortController()
    setError('')
    void request<Metadata>('/api/automation', token, {signal: controller.signal})
      .then(next => {
        if (!controller.signal.aborted) setMeta(next)
      })
      .catch(e => {
        if (!controller.signal.aborted) setError(e instanceof Error ? e.message : tr('加载失败', 'Failed to load'))
      })
    return () => controller.abort()
  }, [token, loadNonce])

  const flashNotice = (msg: string) => {
    setNotice(msg)
    window.setTimeout(() => setNotice(prev => (prev === msg ? '' : prev)), 3000)
  }

  const copyText = (key: string, text: string, label: string) => {
    void navigator.clipboard?.writeText(text).then(() => {
      setCopiedKey(key)
      flashNotice(label)
      window.setTimeout(() => setCopiedKey(prev => (prev === key ? '' : prev)), 2000)
    })
  }

  const runAction = async <T,>(fn: () => Promise<T>, okMsg = ''): Promise<T | undefined> => {
    if (busyRef.current) return undefined
    busyRef.current = true
    setBusy(true)
    setError('')
    try {
      const res = await fn()
      if (okMsg) flashNotice(okMsg)
      return res
    } catch (e) {
      const raw = e instanceof Error ? e.message : t('操作失败', 'Operation failed')
      setError(errorLabel(raw))
      return undefined
    } finally {
      busyRef.current = false
      setBusy(false)
    }
  }

  const mutate = async (body: Record<string, unknown>) => {
    if (!meta) throw new Error(t('请先加载配置', 'Configuration not loaded'))
    const next = await request<Metadata>('/api/automation', token, {
      method: 'POST',
      body: JSON.stringify({...body, revision: meta.revision}),
    })
    setMeta(next)
    return next
  }

  const syncParamsState = (obj: Record<string, unknown>) => {
    const hasComplex = Object.values(obj).some(v => typeof v !== 'string')
    setParamsText(JSON.stringify(obj, null, 2))
    setParamsKv(objectToKv(obj))
    setParamsRawMode(hasComplex)
  }

  const resetStructuredTestInputs = (nextTrigger: TriggerKind, code: string, kw = '') => {
    setTestResult(null)
    setTestRawMode(false)
    setTestInput('')
    if (nextTrigger === 'webhook.received') {
      const contract = analyzeScriptIo(code, nextTrigger)
      const hasBody = contract.inputs.some(f => !f.isAlias && f.sources.includes('body'))
      const hasQueryOnly = !hasBody && contract.inputs.some(f => !f.isAlias && f.sources.includes('query'))
      const mode: WebhookRequestMode = hasQueryOnly ? 'query' : 'json'
      const initFields = defaultFieldsForContract(contract, mode)
      setTestWhMode(mode)
      setTestWhFields(initFields)
      setTestWhPlainText(initFields[0]?.value || 'Hello from Webhook')
    } else if (nextTrigger === 'solitaire.received') {
      setTestSenderName(t('测试成员', 'Test Member'))
      setTestSolTitle(t('#接龙\n今日午餐', '#Group Note\nToday\'s Lunch'))
      setTestMsgText(t('#接龙\n今日午餐\n1. 张三\n2. 李四', '#Group Note\nToday\'s Lunch\n1. Alice\n2. Bob'))
    } else {
      setTestSenderName(t('测试成员', 'Test Member'))
      setTestSolTitle('')
      setTestMsgText(kw || t('帮助', 'help'))
    }
  }

  const openNewRule = (preset: 'webhook' | 'message' | 'solitaire' | 'outbound') => {
    if (!meta) return
    setEditingRuleId('')
    setError('')
    setMoreOpen(false)
    setTestOpen(false)
    setTestResult(null)
    setAiRequirement('')
    setRuleEnabled(true)
    setFnMode('inline')
    setScriptId('')
    setKeyword('')
    const defaultTarget = meta.scopes.find(s => s.source === 'wechat' && s.groupId === 'filehelper') || meta.scopes[0]
    const defaultGroup = meta.scopes.find(s => s.source === 'wechat' && s.kind !== 'contact') || meta.scopes[0]

    if (preset === 'webhook') {
      setTrigger('webhook.received')
      setRuleName(t('外部 Webhook 推送', 'External Webhook Push'))
      setScopes([])
      setTargets(defaultTarget ? [cleanScope(defaultTarget)] : [])
      setScriptSource(meta.templates.webhook)
      syncParamsState({prefix: ''})
      setCooldownSeconds(1)
      setMaxActionsPerDay(200)
      resetStructuredTestInputs('webhook.received', meta.templates.webhook)
    } else if (preset === 'solitaire') {
      setTrigger('solitaire.received')
      setRuleName(t('微信群自动接龙', 'Auto Solitaire'))
      setScopes(defaultGroup ? [cleanScope(defaultGroup)] : [])
      setTargets([])
      setScriptSource(meta.templates.solitaire)
      syncParamsState({keyword: t('午餐', 'Lunch'), entry: ''})
      setCooldownSeconds(10)
      setMaxActionsPerDay(20)
      resetStructuredTestInputs('solitaire.received', meta.templates.solitaire)
    } else if (preset === 'outbound') {
      setTrigger('message.received')
      setRuleName(t('消息推送到外部 Webhook', 'Forward Messages to Webhook'))
      setScopes(defaultGroup ? [cleanScope(defaultGroup)] : [])
      setTargets([])
      setScriptSource(meta.templates.outboundWebhook)
      syncParamsState({webhookUrl: 'http://10.0.0.1:8123/api/webhook/wechat', keyword: ''})
      setCooldownSeconds(3)
      setMaxActionsPerDay(200)
      resetStructuredTestInputs('message.received', meta.templates.outboundWebhook)
    } else {
      setTrigger('message.received')
      setRuleName(t('消息自动回复', 'Auto Reply'))
      setScopes(defaultGroup ? [cleanScope(defaultGroup)] : [])
      setTargets([])
      setScriptSource(meta.templates.reply)
      syncParamsState({keyword: t('帮助', 'help'), reply: t('收到，稍后处理。', 'Got it.')})
      setCooldownSeconds(10)
      setMaxActionsPerDay(50)
      resetStructuredTestInputs('message.received', meta.templates.reply)
    }
    setEditorOpen(true)
  }

  const openEditRule = (item: AutomationRule) => {
    if (!meta) return
    const linkedScript = meta.scripts.find(s => s.id === item.scriptId)
    const sharedCount = meta.rules.filter(r => r.scriptId === item.scriptId).length
    const latestCode = getLatestSource(linkedScript)
    setEditingRuleId(item.id)
    setRuleName(item.name)
    setTrigger(item.trigger)
    setScopes(item.scopes.map(cleanScope))
    setTargets(item.targets.map(cleanScope))
    setScriptId(item.scriptId)
    setScriptSource(latestCode)
    setFnMode(sharedCount > 1 ? 'reuse' : 'inline')
    syncParamsState(item.params || {})
    setKeyword(item.keyword || '')
    setCooldownSeconds(item.cooldownSeconds)
    setMaxActionsPerDay(item.maxActionsPerDay)
    setRuleEnabled(item.enabled)
    setMoreOpen(false)
    setTestOpen(false)
    resetStructuredTestInputs(item.trigger, latestCode, item.keyword || '')
    setAiRequirement('')
    setError('')
    setEditorOpen(true)
  }

  const resolveEditorParams = (): Record<string, unknown> | null => {
    if (paramsRawMode) return parseJsonObject(paramsText)
    return kvToObject(paramsKv, false)
  }

  const saveRule = () =>
    runAction(async () => {
      if (!meta) return
      const parsedParams = resolveEditorParams()
      if (!parsedParams) throw new Error(t('参数必须是合法的 JSON 对象', 'Parameters must be a valid JSON object'))
      const activeCode = fnMode === 'reuse'
        ? getLatestSource(meta.scripts.find(s => s.id === scriptId))
        : scriptSource
      if (!activeCode.trim()) throw new Error('scriptRequired')
      if (trigger !== 'webhook.received' && scopes.length === 0) throw new Error('scopeRequired')

      const permissions = inferPermissions(activeCode, trigger, targets.length > 0)
      let fallbackName = t('自动化规则', 'Automation Rule')
      if (trigger === 'webhook.received') fallbackName = t('Webhook 规则', 'Webhook Rule')
      else if (scopes[0]) fallbackName = scopeLabel(scopes[0], meta.scopes)
      const finalName = (ruleName.trim() || fallbackName).slice(0, 100)
      const resolvedScriptId = fnMode === 'reuse' || Boolean(editingRuleId) ? scriptId : ''

      const rulePayload: RuleInput = {
        name: finalName,
        scriptId: resolvedScriptId,
        enabled: ruleEnabled,
        mode: 'live',
        scopes: trigger === 'webhook.received' ? [] : scopes.map(cleanScope),
        targets: targets.map(cleanScope),
        permissions,
        trigger,
        keyword: keyword.trim(),
        senders: [],
        params: parsedParams,
        cooldownSeconds: Math.max(0, Math.min(86400, Number(cooldownSeconds) || 0)),
        maxActionsPerDay: Math.max(1, Math.min(500, Number(maxActionsPerDay) || 50)),
      }

      const payload: Record<string, unknown> = {
        operation: 'saveRule',
        ...(editingRuleId ? {id: editingRuleId} : {}),
        rule: rulePayload,
        confirmLive: true,
      }
      if (fnMode === 'inline') {
        payload.scriptSource = scriptSource
        payload.scriptName = finalName
      }
      await mutate(payload)
      setEditorOpen(false)
    }, t('已保存并生效', 'Saved and active'))

  const toggleRuleEnabled = (item: AutomationRule, enabled: boolean) =>
    runAction(async () => {
      const {id, version, failures, lastRun, daily, webhook, ...base} = item
      void version; void failures; void lastRun; void daily; void webhook
      await mutate({
        operation: 'saveRule',
        id,
        rule: {...base, enabled, mode: 'live'},
        confirmLive: enabled,
      })
    }, enabled ? t('已开启', 'Enabled') : t('已关闭', 'Disabled'))

  const deleteRule = async (id: string) => {
    const ok = await appConfirm({
      title: t('删除自动化规则', 'Delete Rule'),
      description: t('删除这条自动化规则后将无法恢复，确认删除？', 'Delete this automation rule?'),
      confirmText: t('确认删除', 'Delete'),
      variant: 'destructive',
    })
    if (!ok) return
    void runAction(async () => {
      await mutate({operation: 'deleteRule', id})
      if (editingRuleId === id) setEditorOpen(false)
    }, t('已删除', 'Deleted'))
  }

  const rotateSecret = async (id: string) => {
    const ok = await appConfirm({
      title: t('轮换 Webhook 密钥', 'Rotate Secret'),
      description: t('轮换密钥后旧密钥将立即失效，确认继续？', 'Rotating will immediately invalidate the old secret. Continue?'),
      confirmText: t('确认轮换', 'Rotate'),
      variant: 'destructive',
    })
    if (!ok) return
    void runAction(async () => {
      await mutate({operation: 'rotateWebhookSecret', id})
    }, t('Webhook 密钥已更新', 'Webhook secret rotated'))
  }

  const generateCodeWithAi = async (reqText: string, onCode: (code: string) => void) => {
    if (!reqText.trim() || aiBusy) return
    setAiBusy(true)
    setError('')
    try {
      const res = await request<{source: string}>('/api/automation/generate', token, {
        method: 'POST',
        body: JSON.stringify({requirement: reqText.trim()}),
      })
      onCode(res.source)
      flashNotice(t('AI 已生成函数代码', 'AI generated script'))
    } catch (e) {
      const raw = e instanceof Error ? e.message : t('生成失败', 'Generation failed')
      setError(errorLabel(raw))
    } finally {
      setAiBusy(false)
    }
  }

  const buildSampleEventForEditor = (): AutomationEvent => {
    if (trigger === 'webhook.received') {
      const snippet = buildWebhookSnippet({
        baseUrl: '/api/webhooks/test',
        secret: '',
        mode: testWhMode,
        authMode: 'bearer',
        fields: testWhFields,
        plainText: testWhPlainText,
      })
      return buildStructuredWebhookEvent({
        webhookId: 'test',
        method: snippet.method,
        query: snippet.query,
        body: snippet.body,
        rawBody: snippet.rawBody,
        headers: snippet.headers,
      })
    }
    const baseScope: AutomationScope = scopes[0] || meta?.scopes[0] || {
      source: 'wechat',
      accountId: 'sample',
      groupId: 'sample@chatroom',
    }
    return buildStructuredMessageEvent({
      trigger,
      scope: cleanScope(baseScope),
      senderName: testSenderName || t('测试成员', 'Test Member'),
      text: testMsgText || keyword || t('帮助', 'help'),
      solitaireTitle: testSolTitle,
    })
  }

  const runDryTest = () =>
    runAction(async () => {
      if (!meta) return
      const parsedParams = resolveEditorParams()
      if (!parsedParams) throw new Error(t('参数必须是合法 JSON 对象', 'Parameters must be a valid JSON object'))
      let evObj: unknown
      if (testRawMode) {
        try {
          evObj = JSON.parse(testInput || JSON.stringify(buildSampleEventForEditor(), null, 2))
        } catch {
          throw new Error(t('测试事件不是合法 JSON', 'Test event must be valid JSON'))
        }
      } else {
        evObj = buildSampleEventForEditor()
      }
      const code = fnMode === 'reuse' ? getLatestSource(meta.scripts.find(s => s.id === scriptId)) : scriptSource
      const permissions = inferPermissions(code, trigger, targets.length > 0)
      const res = await request('/api/automation/test', token, {
        method: 'POST',
        body: JSON.stringify({
          ...(editingRuleId ? {id: editingRuleId} : {}),
          source: code,
          event: evObj,
          rule: {
            name: ruleName || 'test',
            scriptId: scriptId || 'inline',
            enabled: true,
            mode: 'preview',
            scopes: trigger === 'webhook.received' ? [] : scopes.map(cleanScope),
            targets: targets.map(cleanScope),
            permissions,
            trigger,
            keyword,
            senders: [],
            params: parsedParams,
            cooldownSeconds,
            maxActionsPerDay,
          },
        }),
      })
      setTestResult(parseDryRunResult(res))
    })

  const openFunctionEditor = (fn?: AutomationScript) => {
    setEditingFnId(fn?.id || '')
    setFnName(fn?.name || '')
    setFnCode(fn ? getLatestSource(fn) : (meta?.templates.webhook || ''))
    setFnAiReq('')
    setError('')
    setFnDialogOpen(true)
  }

  const saveReusableFunction = () =>
    runAction(async () => {
      if (!fnName.trim() || !fnCode.trim()) throw new Error('scriptRequired')
      await mutate({
        operation: 'saveScript',
        autoPublish: true,
        script: {
          ...(editingFnId ? {id: editingFnId} : {}),
          name: fnName.trim(),
          source: fnCode,
        },
      })
      setFnDialogOpen(false)
    }, t('函数已保存并自动同步到关联规则', 'Function saved and synced to linked rules'))

  const deleteReusableFunction = async (id: string) => {
    const ok = await appConfirm({
      title: t('删除可复用函数', 'Delete Function'),
      description: t('删除这个可复用函数后将无法恢复，确认删除？', 'Delete this reusable function?'),
      confirmText: t('确认删除', 'Delete'),
      variant: 'destructive',
    })
    if (!ok) return
    void runAction(async () => {
      await mutate({operation: 'deleteScript', id})
    }, t('函数已删除', 'Function deleted'))
  }

  const activeEditorCode = useMemo(() => {
    if (fnMode === 'reuse') {
      return getLatestSource(meta?.scripts.find(s => s.id === scriptId))
    }
    return scriptSource
  }, [fnMode, meta?.scripts, scriptId, scriptSource])

  const editorContract = useMemo(
    () => analyzeScriptIo(activeEditorCode, trigger),
    [activeEditorCode, trigger],
  )

  const playgroundRule = useMemo(
    () => (playgroundRuleId ? meta?.rules.find(r => r.id === playgroundRuleId) || null : null),
    [meta?.rules, playgroundRuleId],
  )

  const playgroundScriptSource = useMemo(
    () => (playgroundRule ? getLatestSource(meta?.scripts.find(s => s.id === playgroundRule.scriptId)) : ''),
    [meta?.scripts, playgroundRule],
  )

  if (!meta) {
    return (
      <div className="flex flex-col gap-3">
        {error ? (
          <>
            <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>
            <Button variant="outline" className="self-start" onClick={() => setLoadNonce(v => v + 1)}>{t('重试', 'Retry')}</Button>
          </>
        ) : (
          <div className="flex items-center justify-center py-12"><Spinner /></div>
        )}
      </div>
    )
  }

  return (
    <Card className="rounded-2xl border-border/80 bg-card/90 shadow-xs">
      <CardHeader className="gap-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <CardTitle className="flex items-center gap-2 text-base">
              {t('自动化与 Webhook', 'Automations & Webhooks')}
            </CardTitle>
            <CardDescription className="mt-1">
              {t('一段代码搞定消息处理与外部 Webhook 调用，支持函数复用，保存即生效。', 'Handle messages and external webhooks with one JS function—reusable, no drafts, toggle on/off.')}
            </CardDescription>
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            <Button size="sm" disabled={busy} onClick={() => openNewRule('webhook')}>
              <Webhook data-icon="inline-start" className="size-3.5" />
              {t('新建 Webhook', 'New Webhook')}
            </Button>
            <Button variant="secondary" size="sm" disabled={busy} onClick={() => openNewRule('message')}>
              <Plus data-icon="inline-start" className="size-3.5" />
              {t('新建消息规则', 'New Chat Rule')}
            </Button>
            <Button variant="ghost" size="icon" className="size-8 rounded-xl" disabled={busy} aria-label={t('刷新', 'Refresh')} onClick={() => void runAction(async () => {
              const next = await request<Metadata>('/api/automation', token)
              setMeta(next)
            })}>
              <RefreshCw className={`size-4 ${busy ? 'animate-spin' : ''}`} />
            </Button>
          </div>
        </div>
      </CardHeader>

      <CardContent className="flex min-w-0 flex-col gap-4">
        {!meta.available && (
          <Alert>
            <AlertDescription>{t('当前未连接微信或 Telegram，登录后即可生效。', 'Sign in to WeChat or Telegram to activate live execution.')}</AlertDescription>
          </Alert>
        )}
        {error && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}
        {notice && <p role="status" className="text-xs font-medium text-primary">{notice}</p>}

        <Tabs value={tab} onValueChange={setTab}>
          <TabsList className="h-9">
            <TabsTrigger value="rules">
              {t('自动化', 'Rules')}
              {meta.rules.length > 0 && <Badge variant="secondary" className="ml-1.5 h-4 px-1.5 text-[10px]">{meta.rules.length}</Badge>}
            </TabsTrigger>
            <TabsTrigger value="scripts">
              {t('可复用函数', 'Functions')}
              {meta.scripts.length > 0 && <Badge variant="secondary" className="ml-1.5 h-4 px-1.5 text-[10px]">{meta.scripts.length}</Badge>}
            </TabsTrigger>
            <TabsTrigger value="runs">
              {t('运行记录', 'Runs')}
              {meta.runs.length > 0 && <Badge variant="secondary" className="ml-1.5 h-4 px-1.5 text-[10px]">{meta.runs.length}</Badge>}
            </TabsTrigger>
          </TabsList>

          {/* Tab 1: Rules & Inbound Webhooks */}
          <TabsContent value="rules" className="mt-4 flex flex-col gap-3">
            {meta.rules.length === 0 ? (
              <div className="grid gap-2.5 sm:grid-cols-3">
                <button
                  type="button"
                  onClick={() => openNewRule('webhook')}
                  className="flex cursor-pointer flex-col items-start gap-1.5 rounded-2xl border border-border/80 bg-background/60 p-4 text-left transition-all hover:border-primary/40 hover:bg-accent/50 active:scale-[0.99]"
                >
                  <Webhook className="size-5 text-primary" />
                  <span className="text-sm font-semibold">{t('外部调用 Webhook', 'Inbound Webhook')}</span>
                  <span className="text-xs text-muted-foreground">{t('外部脚本/监控/Home Assistant 发 POST，直接推送或用函数处理后发微信。', 'Receive HTTP POST from external tools and send to WeChat/TG.')}</span>
                </button>
                <button
                  type="button"
                  onClick={() => openNewRule('message')}
                  className="flex cursor-pointer flex-col items-start gap-1.5 rounded-2xl border border-border/80 bg-background/60 p-4 text-left transition-all hover:border-primary/40 hover:bg-accent/50 active:scale-[0.99]"
                >
                  <MessageSquare className="size-5 text-primary" />
                  <span className="text-sm font-semibold">{t('消息触发 / 转发', 'Message Trigger')}</span>
                  <span className="text-xs text-muted-foreground">{t('收到微信群或好友消息时自动回复，或回调外部 Webhook。', 'Auto-reply or forward incoming messages to an external webhook.')}</span>
                </button>
                <button
                  type="button"
                  onClick={() => openNewRule('solitaire')}
                  className="flex cursor-pointer flex-col items-start gap-1.5 rounded-2xl border border-border/80 bg-background/60 p-4 text-left transition-all hover:border-primary/40 hover:bg-accent/50 active:scale-[0.99]"
                >
                  <Send className="size-5 text-primary" />
                  <span className="text-sm font-semibold">{t('微信群自动接龙', 'Auto Solitaire')}</span>
                  <span className="text-xs text-muted-foreground">{t('匹配接龙标题并自动按位次报名，内置同轮防重复。', 'Auto-join matching WeChat solitaires with built-in dedup.')}</span>
                </button>
              </div>
            ) : (
              <div className="flex flex-col gap-2.5">
                {meta.rules.map(item => {
                  const isWebhook = item.trigger === 'webhook.received'
                  const linkedFn = meta.scripts.find(s => s.id === item.scriptId)
                  const linkedSource = getLatestSource(linkedFn)
                  const scopeNames = (isWebhook ? item.targets : item.scopes)
                    .map(s => scopeLabel(s, meta.scopes))
                    .join(t('、', ', '))
                  const whUrl = item.webhook ? buildWebhookUrl(item.webhook.id) : ''
                  const whCurl = item.webhook
                    ? buildSmartWebhookCurl(whUrl, item.webhook.secret, linkedSource)
                    : ''
                  return (
                    <div key={item.id} className="flex flex-col gap-2.5 rounded-2xl border border-border/75 bg-background/55 p-3.5 transition-colors hover:border-border">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex min-w-0 flex-1 flex-col gap-1">
                          <div className="flex flex-wrap items-center gap-1.5">
                            {isWebhook ? <Webhook className="size-3.5 shrink-0 text-primary" /> : <MessageSquare className="size-3.5 shrink-0 text-primary" />}
                            <span className="truncate text-sm font-semibold">{item.name}</span>
                            <Badge variant="outline" className="text-[10px]">
                              {triggerBadgeText(item.trigger)}
                            </Badge>
                            {item.failures > 0 && (
                              <Badge variant="destructive" className="text-[10px]">
                                {t('失败 {n} 次', '{n} failures', {n: item.failures})}
                              </Badge>
                            )}
                          </div>
                          <p className="truncate text-xs text-muted-foreground">
                            {isWebhook ? t('发送目标：', 'Targets: ') : t('监听：', 'Listening: ')}
                            {scopeNames || t('未指定', 'None')}
                            {linkedFn ? ` · ${t('函数：', 'Fn: ')}${linkedFn.name}` : ''}
                            {` · ${t('今日', 'Today')} ${item.daily?.count ?? 0}/${item.maxActionsPerDay}`}
                          </p>
                        </div>
                        <div className="flex shrink-0 items-center gap-2">
                          <Button variant="ghost" size="sm" className="h-7 rounded-lg px-2.5 text-xs" disabled={busy} onClick={() => openEditRule(item)}>
                            <Code2 data-icon="inline-start" className="size-3.5" />
                            {t('编辑', 'Edit')}
                          </Button>
                          <Button variant="ghost" size="icon" className="size-7 rounded-lg text-muted-foreground hover:text-destructive" disabled={busy} aria-label={t('删除', 'Delete')} onClick={() => deleteRule(item.id)}>
                            <Trash2 className="size-3.5" />
                          </Button>
                          <Switch
                            aria-label={t('开关 {name}', 'Toggle {name}', {name: item.name})}
                            disabled={busy}
                            checked={item.enabled}
                            onCheckedChange={checked => void toggleRuleEnabled(item, checked)}
                          />
                        </div>
                      </div>

                      <RuleIoSummaryStrip
                        rule={item}
                        scriptSource={linkedSource}
                        scopes={meta.scopes}
                        scopeLabel={scopeLabel}
                      />

                      {isWebhook && item.webhook && (
                        <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl bg-muted/55 px-3 py-2 text-xs">
                          <code className="min-w-0 flex-1 truncate font-mono text-[11px] text-foreground/90">
                            {whUrl}
                          </code>
                          <div className="flex shrink-0 items-center gap-1">
                            <Button
                              type="button"
                              variant="secondary"
                              size="sm"
                              className="h-6 rounded-lg px-2 text-[11px]"
                              onClick={() => setPlaygroundRuleId(item.id)}
                            >
                              <Terminal data-icon="inline-start" className="size-3" />
                              {t('调用与测试', 'Invoke & Test')}
                            </Button>
                            <Button
                              type="button"
                              variant="ghost"
                              size="sm"
                              className="h-6 rounded-lg px-2 text-[11px]"
                              onClick={() => copyText(`url-${item.id}`, whUrl, t('已复制 Webhook 地址', 'Webhook URL copied'))}
                            >
                              {copiedKey === `url-${item.id}` ? <Check data-icon="inline-start" className="size-3" /> : <Copy data-icon="inline-start" className="size-3" />}
                              URL
                            </Button>
                            <Button
                              type="button"
                              variant="ghost"
                              size="sm"
                              className="h-6 rounded-lg px-2 text-[11px]"
                              onClick={() => copyText(`curl-${item.id}`, whCurl, t('已复制匹配脚本入参的 curl 命令', 'Smart curl command copied'))}
                            >
                              {copiedKey === `curl-${item.id}` ? <Check data-icon="inline-start" className="size-3" /> : <Copy data-icon="inline-start" className="size-3" />}
                              curl
                            </Button>
                            <Button
                              type="button"
                              variant="ghost"
                              size="icon"
                              className="size-6 rounded-lg text-muted-foreground hover:text-foreground"
                              title={t('轮换密钥', 'Rotate secret')}
                              aria-label={t('轮换密钥', 'Rotate secret')}
                              disabled={busy}
                              onClick={() => rotateSecret(item.id)}
                            >
                              <KeyRound className="size-3" />
                            </Button>
                          </div>
                        </div>
                      )}
                    </div>
                  )
                })}
              </div>
            )}
          </TabsContent>

          {/* Tab 2: Reusable Functions (no drafts) */}
          <TabsContent value="scripts" className="mt-4 flex flex-col gap-3">
            <div className="flex items-center justify-between gap-2">
              <p className="text-xs text-muted-foreground">
                {t('把重复逻辑沉淀成函数，供多条规则或 Webhook 复用；保存后立即生效。', 'Keep shared logic here for multiple rules or webhooks; saving updates all linked rules immediately.')}
              </p>
              <Button variant="outline" size="sm" disabled={busy} onClick={() => openFunctionEditor()}>
                <Plus data-icon="inline-start" className="size-3.5" />
                {t('新建函数', 'New Function')}
              </Button>
            </div>
            {meta.scripts.length === 0 ? (
              <p className="rounded-xl border border-dashed border-border py-8 text-center text-xs text-muted-foreground">
                {t('暂无函数，新建规则时会自动创建，也可以直接在这里新建。', 'No functions yet. Creating a rule creates one automatically, or add one here.')}
              </p>
            ) : (
              <div className="flex flex-col gap-2">
                {meta.scripts.map(fn => {
                  const usedBy = meta.rules.filter(r => r.scriptId === fn.id)
                  return (
                    <div key={fn.id} className="flex items-center justify-between gap-3 rounded-xl border border-border/75 bg-background/55 px-3.5 py-2.5">
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-2">
                          <Code2 className="size-3.5 shrink-0 text-primary" />
                          <span className="truncate text-sm font-medium">{fn.name}</span>
                          <Badge variant="secondary" className="h-5 px-1.5 text-[10px]">
                            {t('{n} 条规则引用', '{n} rules', {n: usedBy.length})}
                          </Badge>
                        </div>
                      </div>
                      <div className="flex shrink-0 items-center gap-1">
                        <Button variant="ghost" size="sm" className="h-7 rounded-lg px-2.5 text-xs" disabled={busy} onClick={() => openFunctionEditor(fn)}>
                          {t('编辑', 'Edit')}
                        </Button>
                        <Button
                          variant="ghost"
                          size="icon"
                          className="size-7 rounded-lg text-muted-foreground hover:text-destructive"
                          disabled={busy || usedBy.length > 0}
                          title={usedBy.length > 0 ? t('仍有规则引用此函数', 'Still used by a rule') : t('删除', 'Delete')}
                          aria-label={t('删除', 'Delete')}
                          onClick={() => deleteReusableFunction(fn.id)}
                        >
                          <Trash2 className="size-3.5" />
                        </Button>
                      </div>
                    </div>
                  )
                })}
              </div>
            )}
          </TabsContent>

          {/* Tab 3: Run History */}
          <TabsContent value="runs" className="mt-4 flex flex-col gap-2.5">
            {meta.runs.length === 0 ? (
              <p className="rounded-xl border border-dashed border-border py-8 text-center text-xs text-muted-foreground">
                {t('暂无运行记录。触发消息或调用 Webhook 后会显示在这里。', 'No runs yet. Trigger a message rule or call a webhook to see logs here.')}
              </p>
            ) : (
              meta.runs.map(run => (
                <Collapsible key={run.id} className="rounded-xl border border-border/75 bg-background/55 px-3.5 py-2.5">
                  <div className="flex items-center justify-between gap-2">
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="truncate text-sm font-medium">{run.ruleName}</span>
                        <Badge variant={run.status === 'failed' || run.status === 'unknown' ? 'destructive' : 'secondary'} className="h-5 px-1.5 text-[10px]">
                          {run.status}
                        </Badge>
                        <span className="text-[11px] text-muted-foreground tabular-nums">
                          {new Date(run.time).toLocaleString(locale)}
                        </span>
                      </div>
                      <p className="mt-0.5 truncate text-xs text-muted-foreground">
                        {run.error || run.logs.join(' / ') || (run.actions.length ? t('执行了 {n} 个动作', '{n} action(s)', {n: run.actions.length}) : t('无动作', 'No actions'))}
                      </p>
                    </div>
                    <CollapsibleTrigger asChild>
                      <Button variant="ghost" size="sm" className="h-7 shrink-0 rounded-lg px-2 text-xs">
                        {t('详情', 'Details')}
                        <ChevronDown data-icon="inline-end" className="size-3.5" />
                      </Button>
                    </CollapsibleTrigger>
                  </div>
                  <CollapsibleContent className="pt-2.5">
                    <StructuredRunResultCard
                      result={{
                        ok: run.status !== 'failed' && run.status !== 'unknown',
                        matched: run.status !== 'skipped',
                        mode: run.mode,
                        dryRun: run.mode === 'preview',
                        actions: run.actions,
                        logs: run.logs,
                        error: run.error,
                        raw: {event: run.event, actions: run.actions, logs: run.logs, error: run.error},
                      }}
                      event={run.event}
                      statusLabelOverride={run.status}
                      scopes={meta.scopes}
                      scopeLabel={scopeLabel}
                    />
                  </CollapsibleContent>
                </Collapsible>
              ))
            )}
          </TabsContent>
        </Tabs>
      </CardContent>

      {/* Unified Rule & Code Editor Dialog (Zero Drafts) */}
      <Dialog open={editorOpen} onOpenChange={setEditorOpen}>
        <DialogContent className="wx-scroll max-h-[90dvh] overflow-y-auto rounded-2xl sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>
              {editingRuleId ? t('编辑自动化', 'Edit Automation') : t('新建自动化', 'New Automation')}
            </DialogTitle>
            <DialogDescription>
              {t('选触发方式、写一段函数（或复用已有函数），保存即生效。', 'Pick a trigger, write or reuse a function, and save to activate immediately.')}
            </DialogDescription>
          </DialogHeader>

          <div className="flex flex-col gap-4">
            <FieldGroup className="gap-3">
              <div className="grid gap-3 sm:grid-cols-2">
                <Field>
                  <FieldLabel htmlFor="auto-rule-name">{t('名称', 'Name')}</FieldLabel>
                  <Input
                    id="auto-rule-name"
                    value={ruleName}
                    maxLength={100}
                    onChange={e => setRuleName(e.target.value)}
                    placeholder={t('例如：NAS 告警推送 / 午餐接龙', 'e.g. NAS Alerts / Lunch Solitaire')}
                  />
                </Field>
                <Field>
                  <FieldLabel>{t('触发方式', 'Trigger')}</FieldLabel>
                  <Select
                    value={trigger}
                    onValueChange={v => {
                      const next = v as TriggerKind
                      setTrigger(next)
                      resetStructuredTestInputs(next, activeEditorCode, keyword)
                    }}
                  >
                    <SelectTrigger><SelectValue /></SelectTrigger>
                    <SelectContent>
                      <SelectGroup>
                        <SelectItem value="webhook.received">{t('外部 Webhook 调用（HTTP POST）', 'External Webhook (HTTP POST)')}</SelectItem>
                        <SelectItem value="message.received">{t('收到微信 / TG 消息', 'Message received (WeChat / TG)')}</SelectItem>
                        <SelectItem value="solitaire.received">{t('收到微信群接龙', 'WeChat Solitaire received')}</SelectItem>
                        <SelectItem value="all">{t('消息或接龙', 'Message or Solitaire')}</SelectItem>
                      </SelectGroup>
                    </SelectContent>
                  </Select>
                </Field>
              </div>

              {trigger !== 'webhook.received' && (
                <ScopeSelector
                  label={t('监听会话', 'Monitor Chats')}
                  scopes={meta.scopes}
                  value={scopes}
                  onChange={setScopes}
                  onlyWechatGroups={trigger === 'solitaire.received'}
                />
              )}

              <ScopeSelector
                label={trigger === 'webhook.received' ? t('默认发送目标（脚本里可直接 api.sendText(text)）', 'Default Send Targets (use api.sendText(text))') : t('跨会话发送目标（可选）', 'Cross-Chat Targets (Optional)')}
                scopes={meta.scopes}
                value={targets}
                onChange={setTargets}
              />

              {/* Function Mode: Inline vs Reuse */}
              <div className="flex flex-col gap-2.5 rounded-xl border border-border/75 bg-muted/30 p-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-1.5">
                    <Button
                      type="button"
                      size="sm"
                      variant={fnMode === 'inline' ? 'default' : 'ghost'}
                      className="h-7 rounded-lg px-2.5 text-xs"
                      onClick={() => setFnMode('inline')}
                    >
                      <Code2 data-icon="inline-start" className="size-3.5" />
                      {t('直接写代码', 'Write Code')}
                    </Button>
                    {meta.scripts.length > 0 && (
                      <Button
                        type="button"
                        size="sm"
                        variant={fnMode === 'reuse' ? 'default' : 'ghost'}
                        className="h-7 rounded-lg px-2.5 text-xs"
                        onClick={() => {
                          setFnMode('reuse')
                          if (!scriptId && meta.scripts[0]) setScriptId(meta.scripts[0].id)
                        }}
                      >
                        {t('复用已有函数', 'Reuse Function')}
                      </Button>
                    )}
                  </div>
                  {fnMode === 'inline' && (
                    <div className="flex flex-wrap gap-1">
                      <Button type="button" variant="ghost" size="sm" className="h-6 rounded-md px-2 text-[11px]" onClick={() => setScriptSource(meta.templates.webhook)}>
                        {t('Webhook 模板', 'Webhook')}
                      </Button>
                      <Button type="button" variant="ghost" size="sm" className="h-6 rounded-md px-2 text-[11px]" onClick={() => setScriptSource(meta.templates.reply)}>
                        {t('自动回复', 'Reply')}
                      </Button>
                      <Button type="button" variant="ghost" size="sm" className="h-6 rounded-md px-2 text-[11px]" onClick={() => setScriptSource(meta.templates.solitaire)}>
                        {t('接龙', 'Solitaire')}
                      </Button>
                      <Button type="button" variant="ghost" size="sm" className="h-6 rounded-md px-2 text-[11px]" onClick={() => setScriptSource(meta.templates.outboundWebhook)}>
                        {t('推外部 Webhook', 'Outbound')}
                      </Button>
                    </div>
                  )}
                </div>

                {fnMode === 'reuse' ? (
                  <Field>
                    <FieldLabel>{t('选择要复用的函数', 'Select Function')}</FieldLabel>
                    <Select value={scriptId} onValueChange={setScriptId}>
                      <SelectTrigger><SelectValue placeholder={t('请选择函数', 'Choose a function')} /></SelectTrigger>
                      <SelectContent>
                        <SelectGroup>
                          {meta.scripts.map(s => (
                            <SelectItem key={s.id} value={s.id}>{s.name}</SelectItem>
                          ))}
                        </SelectGroup>
                      </SelectContent>
                    </Select>
                  </Field>
                ) : (
                  <>
                    <div className="flex items-center gap-2">
                      <Input
                        value={aiRequirement}
                        onChange={e => setAiRequirement(e.target.value)}
                        placeholder={t('让 AI 帮你写：例如“解析 Grafana 告警 JSON 发到群里”', 'Ask AI: e.g. "Format Grafana alert JSON and send to group"')}
                        onKeyDown={e => {
                          if (e.key === 'Enter' && !e.shiftKey) {
                            e.preventDefault()
                            void generateCodeWithAi(aiRequirement, setScriptSource)
                          }
                        }}
                      />
                      <Button
                        type="button"
                        variant="secondary"
                        size="sm"
                        className="shrink-0"
                        disabled={aiBusy || !aiRequirement.trim()}
                        onClick={() => void generateCodeWithAi(aiRequirement, setScriptSource)}
                      >
                        {aiBusy ? <Spinner className="size-3.5" /> : <Sparkles data-icon="inline-start" className="size-3.5" />}
                        {t('AI 生成', 'AI')}
                      </Button>
                    </div>
                    <Textarea
                      spellCheck={false}
                      aria-label={t('函数代码', 'Function code')}
                      className="min-h-56 font-mono text-xs leading-relaxed"
                      value={scriptSource}
                      onChange={e => setScriptSource(e.target.value)}
                    />
                  </>
                )}

                <ScriptIoContractBadges source={activeEditorCode} trigger={trigger} />
              </div>

              {/* Collapsible More Options (params, cooldown, quota) */}
              <Collapsible open={moreOpen} onOpenChange={setMoreOpen}>
                <CollapsibleTrigger asChild>
                  <Button type="button" variant="ghost" size="sm" className="h-7 px-2 text-xs text-muted-foreground">
                    <ChevronDown data-icon="inline-start" className={`size-3.5 transition-transform ${moreOpen ? 'rotate-180' : ''}`} />
                    {t('参数与限流设置（可选）', 'Params & Rate Limits (Optional)')}
                  </Button>
                </CollapsibleTrigger>
                <CollapsibleContent className="mt-2 flex flex-col gap-3 rounded-xl border border-border/70 bg-background/50 p-3">
                  <Field className="gap-2">
                    <FieldLabel>{t('传入参数 params', 'Function params')}</FieldLabel>
                    <StructuredKvEditor
                      entries={paramsKv}
                      onChange={next => {
                        setParamsKv(next)
                        setParamsText(JSON.stringify(kvToObject(next, false), null, 2))
                      }}
                      allowRawJson
                      rawMode={paramsRawMode}
                      onRawModeChange={setParamsRawMode}
                      rawText={paramsText}
                      onRawTextChange={setParamsText}
                      suggestedKeys={editorContract.paramKeys}
                      keyPlaceholder={t('参数名（如 prefix）', 'Param key')}
                      valuePlaceholder={t('参数值', 'Param value')}
                      emptyText={t('无自定义 params，可按需添加', 'No custom params yet')}
                    />
                  </Field>
                  {trigger !== 'webhook.received' && (
                    <Field>
                      <FieldLabel htmlFor="auto-kw">{t('前置关键词过滤（留空不过滤）', 'Keyword pre-filter (optional)')}</FieldLabel>
                      <Input id="auto-kw" value={keyword} onChange={e => setKeyword(e.target.value)} />
                    </Field>
                  )}
                  <div className="grid grid-cols-2 gap-3">
                    <Field>
                      <FieldLabel htmlFor="auto-cd">{t('冷却时间（秒）', 'Cooldown (sec)')}</FieldLabel>
                      <Input id="auto-cd" type="number" min={0} max={86400} value={cooldownSeconds} onChange={e => setCooldownSeconds(Number(e.target.value))} />
                    </Field>
                    <Field>
                      <FieldLabel htmlFor="auto-cap">{t('每日动作上限', 'Daily Limit')}</FieldLabel>
                      <Input id="auto-cap" type="number" min={1} max={500} value={maxActionsPerDay} onChange={e => setMaxActionsPerDay(Number(e.target.value))} />
                    </Field>
                  </div>
                </CollapsibleContent>
              </Collapsible>

              {/* Inline Dry-Run Test Drawer */}
              <Collapsible open={testOpen} onOpenChange={open => {
                setTestOpen(open)
                if (open && trigger === 'webhook.received' && testWhFields.length === 0) {
                  resetStructuredTestInputs(trigger, activeEditorCode, keyword)
                }
              }}>
                <CollapsibleTrigger asChild>
                  <Button type="button" variant="ghost" size="sm" className="h-7 px-2 text-xs text-muted-foreground">
                    <Play data-icon="inline-start" className="size-3" />
                    {t('快速模拟测试', 'Quick Dry-Run Test')}
                  </Button>
                </CollapsibleTrigger>
                <CollapsibleContent className="mt-2 flex flex-col gap-2.5 rounded-xl border border-border/70 bg-background/50 p-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-xs text-muted-foreground">
                      {t('填写模拟入参（沙箱试跑，不真实发送）', 'Enter sample inputs (sandbox dry-run, no real sends)')}
                    </span>
                    <div className="flex items-center gap-1.5">
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-6 px-2 text-[11px]"
                        onClick={() => {
                          if (!testRawMode) {
                            setTestInput(JSON.stringify(buildSampleEventForEditor(), null, 2))
                            setTestRawMode(true)
                          } else {
                            setTestRawMode(false)
                          }
                        }}
                      >
                        {testRawMode ? t('切回表单', 'Form Mode') : t('高级事件 JSON', 'Raw Event JSON')}
                      </Button>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        className="h-6 px-2 text-[11px]"
                        onClick={() => resetStructuredTestInputs(trigger, activeEditorCode, keyword)}
                      >
                        <RotateCcw data-icon="inline-start" className="size-3" />
                        {t('重置示例', 'Reset')}
                      </Button>
                    </div>
                  </div>

                  {testRawMode ? (
                    <Textarea
                      spellCheck={false}
                      className="min-h-36 font-mono text-xs"
                      value={testInput}
                      onChange={e => setTestInput(e.target.value)}
                    />
                  ) : trigger === 'webhook.received' ? (
                    <div className="flex flex-col gap-2">
                      <div className="inline-flex self-start rounded-lg border border-border/70 bg-muted/40 p-0.5 text-[11px]">
                        {([
                          ['json', 'JSON POST'],
                          ['query', 'GET Query'],
                          ['text', t('纯文本 POST', 'Text POST')],
                        ] as const).map(([m, label]) => (
                          <button
                            key={m}
                            type="button"
                            onClick={() => setTestWhMode(m)}
                            className={`cursor-pointer rounded-md px-2 py-0.5 transition-colors ${
                              testWhMode === m
                                ? 'bg-background font-medium text-foreground shadow-2xs'
                                : 'text-muted-foreground hover:text-foreground'
                            }`}
                          >
                            {label}
                          </button>
                        ))}
                      </div>
                      {testWhMode === 'text' ? (
                        <Textarea
                          className="min-h-20 font-mono text-xs"
                          value={testWhPlainText}
                          onChange={e => setTestWhPlainText(e.target.value)}
                          placeholder={t('输入模拟纯文本请求体…', 'Enter plain-text request body…')}
                        />
                      ) : (
                        <StructuredKvEditor
                          entries={testWhFields}
                          onChange={setTestWhFields}
                          suggestedKeys={editorContract.inputs.map(f => f.name)}
                          keyPlaceholder={testWhMode === 'query' ? t('Query 参数', 'Query key') : t('Body 字段', 'Body key')}
                          valuePlaceholder={t('测试值', 'Test value')}
                        />
                      )}
                    </div>
                  ) : (
                    <div className="flex flex-col gap-2">
                      <div className="grid gap-2 sm:grid-cols-2">
                        <Field>
                          <FieldLabel className="text-xs">{t('模拟发送者', 'Sender Name')}</FieldLabel>
                          <Input
                            className="h-8 text-xs"
                            value={testSenderName}
                            onChange={e => setTestSenderName(e.target.value)}
                            placeholder={t('测试成员', 'Test Member')}
                          />
                        </Field>
                        {trigger === 'solitaire.received' && (
                          <Field>
                            <FieldLabel className="text-xs">{t('接龙标题', 'Solitaire Title')}</FieldLabel>
                            <Input
                              className="h-8 text-xs"
                              value={testSolTitle}
                              onChange={e => setTestSolTitle(e.target.value)}
                            />
                          </Field>
                        )}
                      </div>
                      <Field>
                        <FieldLabel className="text-xs">{t('模拟消息内容', 'Message Text')}</FieldLabel>
                        <Textarea
                          className="min-h-16 text-xs"
                          value={testMsgText}
                          onChange={e => setTestMsgText(e.target.value)}
                          placeholder={t('输入模拟收到的消息内容…', 'Enter sample incoming message text…')}
                        />
                      </Field>
                    </div>
                  )}

                  <Button type="button" variant="secondary" size="sm" className="self-start" disabled={busy} onClick={() => void runDryTest()}>
                    <Play data-icon="inline-start" className="size-3.5" />
                    {t('运行测试', 'Run Test')}
                  </Button>
                  {testResult && (
                    <StructuredRunResultCard
                      result={testResult}
                      scopes={meta.scopes}
                      scopeLabel={scopeLabel}
                    />
                  )}
                </CollapsibleContent>
              </Collapsible>

              <Field orientation="horizontal" className="items-center justify-between rounded-xl bg-muted/40 px-3 py-2">
                <FieldLabel htmlFor="auto-enabled-switch">{t('保存后立即开启', 'Enable immediately')}</FieldLabel>
                <Switch id="auto-enabled-switch" checked={ruleEnabled} onCheckedChange={setRuleEnabled} />
              </Field>
            </FieldGroup>
          </div>

          <DialogFooter className="gap-2">
            <DialogClose asChild>
              <Button variant="outline">{t('取消', 'Cancel')}</Button>
            </DialogClose>
            <Button disabled={busy} onClick={() => void saveRule()}>
              {busy && <Spinner className="size-3.5" />}
              {t('保存', 'Save')}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Reusable Function Editor Dialog (Zero Drafts) */}
      <Dialog open={fnDialogOpen} onOpenChange={setFnDialogOpen}>
        <DialogContent className="wx-scroll max-h-[88dvh] overflow-y-auto rounded-2xl sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>{editingFnId ? t('编辑函数', 'Edit Function') : t('新建可复用函数', 'New Reusable Function')}</DialogTitle>
            <DialogDescription>{t('保存后立即同步到所有引用此函数的规则，无需手动发布版本。', 'Saves and updates all linked rules immediately—no draft or publish step.')}</DialogDescription>
          </DialogHeader>
          <FieldGroup className="gap-3">
            <Field>
              <FieldLabel htmlFor="fn-name-input">{t('函数名称', 'Function Name')}</FieldLabel>
              <Input id="fn-name-input" value={fnName} maxLength={100} onChange={e => setFnName(e.target.value)} placeholder={t('例如：通用告警格式化', 'e.g. Alert Formatter')} />
            </Field>
            <div className="flex items-center gap-2">
              <Input
                value={fnAiReq}
                onChange={e => setFnAiReq(e.target.value)}
                placeholder={t('输入需求让 AI 生成函数…', 'Describe what you want AI to write…')}
                onKeyDown={e => {
                  if (e.key === 'Enter' && !e.shiftKey) {
                    e.preventDefault()
                    void generateCodeWithAi(fnAiReq, setFnCode)
                  }
                }}
              />
              <Button type="button" variant="secondary" size="sm" className="shrink-0" disabled={aiBusy || !fnAiReq.trim()} onClick={() => void generateCodeWithAi(fnAiReq, setFnCode)}>
                {aiBusy ? <Spinner className="size-3.5" /> : <Sparkles data-icon="inline-start" className="size-3.5" />}
                {t('AI 生成', 'AI')}
              </Button>
            </div>
            <Textarea
              spellCheck={false}
              aria-label={t('JavaScript 代码', 'JavaScript code')}
              className="min-h-64 font-mono text-xs leading-relaxed"
              value={fnCode}
              onChange={e => setFnCode(e.target.value)}
            />
            <ScriptIoContractBadges source={fnCode} trigger="webhook.received" />
          </FieldGroup>
          <DialogFooter className="gap-2">
            <DialogClose asChild><Button variant="outline">{t('取消', 'Cancel')}</Button></DialogClose>
            <Button disabled={busy} onClick={() => void saveReusableFunction()}>
              {busy && <Spinner className="size-3.5" />}
              {t('保存', 'Save')}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Interactive Webhook Invoke & Dry-Run Playground Dialog */}
      <WebhookPlaygroundDialog
        open={Boolean(playgroundRule)}
        onOpenChange={open => {
          if (!open) setPlaygroundRuleId('')
        }}
        rule={playgroundRule}
        scriptSource={playgroundScriptSource}
        scopes={meta.scopes}
        scopeLabel={scopeLabel}
        token={token}
        busy={busy}
        onRotateSecret={rotateSecret}
        onCopyNotice={flashNotice}
      />
    </Card>
  )
}
