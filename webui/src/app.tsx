import {useCallback, useEffect, useMemo, useState} from 'react'
import {Button} from '@/components/ui/button'
import {Input} from '@/components/ui/input'
import {Textarea} from '@/components/ui/textarea'
import {Label} from '@/components/ui/label'
import {Switch} from '@/components/ui/switch'
import {Card, CardContent, CardHeader, CardTitle} from '@/components/ui/card'
import {Badge} from '@/components/ui/badge'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue} from '@/components/ui/select'
import {Spinner} from '@/components/ui/spinner'
import {api, request, ApiError, type ConfigSnapshot, type Field} from '@/lib/api'
import {cn} from '@/lib/utils'
import {McpPanel} from '@/features/mcp-panel'
import {AccountConnectCard} from '@/features/account-connect-dialog'
import {AutomationPanel} from '@/features/automation-panel'
import {AITools} from '@/features/ai-tools'
import {TelegramEmojiStatus} from '@/features/telegram-emoji-status'
import {TelegramDisplayOverrides} from './features/telegram-display-overrides'
import {TemplatePreview} from '@/features/template-preview'
import {MessagesPanel} from '@/features/messages-panel'
import {ChatMenu} from '@/features/chat-menu'
import {ChatAppearance} from '@/features/chat-appearance'
import {DesktopSettingsNavigation,groupSettingsPages,MobileSettingsNavigation} from './features/settings-navigation'
import {AvatarCacheProvider} from '@/features/message-content'
import {useChatPreferences} from '@/lib/chat-preferences'
import {useBrowserNotifications} from '@/lib/browser-notifications'
import {NotificationSettingsDialog} from '@/features/notification-settings'
import {usePwa} from '@/lib/use-pwa'
import {useWorkspaceRoute,useWorkspaceViewport,editorsAllowReload} from '@/lib/workspace'
import {telegramLaunch, loadTelegramSDK, connectTelegramAppearance, clearLaunchCredentials} from '@/lib/telegram-mini-app'
import {useThemeSystem, type ThemeSystem} from '@/lib/theme-system'
import type {ComposerDraft} from '@/features/message-composer'
import {MessageSquare, RotateCcw} from 'lucide-react'

type FieldValue = string | number | boolean

const TOKEN_KEY = 'webui-access-token'
const launch = telegramLaunch()
const CREATE_TEMPLATE_DEFAULTS: Record<string, string> = {
  CREATE_ROOM_NAME: '#[alias_first]',
  CREATE_CONTACT_NAME: '#[alias]#[[name]]',
}
const TEMPLATE_KEYS = ['CONTACT_MESSAGE_GROUP', 'OFFICIAL_MESSAGE_GROUP', 'ROOM_MESSAGE_GROUP', 'CREATE_ROOM_NAME', 'CREATE_CONTACT_NAME', 'MESSAGE_DISPLAY']

function Auth({onAuthed}: {onAuthed: (token: string) => void}) {
  const [token, setToken] = useState('')
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)

  const submit = async (event: React.FormEvent) => {
    event.preventDefault()
    const candidate = token.trim()
    if (!candidate) return
    setBusy(true)
    setError('')
    try {
      await request('/api/messages/status',candidate)
      localStorage.setItem(TOKEN_KEY, candidate)
      onAuthed(candidate)
    } catch (e) {
      setError(e instanceof ApiError ? e.message : '登录失败，请重试。')
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="chat-stage-ambient flex min-h-screen items-center justify-center bg-background p-4">
      <Card className="w-full max-w-sm rounded-2xl border-border/80 bg-card/90 shadow-lg ring-1 ring-border/70">
        <CardHeader className="items-center gap-3 pb-4 text-center">
          <div className="flex size-12 items-center justify-center rounded-2xl bg-primary text-primary-foreground shadow-sm">
            <MessageSquare className="size-6" />
          </div>
          <div className="flex flex-col gap-1">
            <CardTitle className="text-lg tracking-tight">wechat2tg</CardTitle>
            <p className="text-xs text-muted-foreground">输入访问令牌进入微信消息控制台</p>
          </div>
        </CardHeader>
        <CardContent>
          <form onSubmit={submit} className="flex flex-col gap-4">
            <div className="flex flex-col gap-2">
              <Label htmlFor="token">访问令牌</Label>
              <Input id="token" type="password" value={token} autoFocus autoComplete="current-password"
                placeholder="输入访问令牌" className="rounded-xl" onChange={e => setToken(e.target.value)} />
            </div>
            {error && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}
            <Button type="submit" className="w-full rounded-xl" disabled={busy || !token.trim()}>
              {busy && <Spinner />} 进入控制台
            </Button>
          </form>
        </CardContent>
      </Card>
    </div>
  )
}

function FieldControl({field, value, onChange, disabled}: {
  field: Field
  value: FieldValue
  onChange: (value: FieldValue) => void
  disabled: boolean
}) {
  if (field.type === 'boolean') {
    return <Switch id={field.key} checked={value === true || value === 'true'} disabled={disabled} onCheckedChange={onChange} />
  }
  if (field.type === 'textarea') {
    return <Textarea id={field.key} value={String(value ?? '')} disabled={disabled} onChange={e => onChange(e.target.value)} />
  }
  if (field.type === 'select') {
    const optionLabel = (option: string) => {
      if (!option) return '直连'
      if (field.key === 'VOICE_TRANSCRIPT_PROVIDER') {
        if (option === 'wechat') return '微信原生（默认，无需 API Key）'
        if (option === 'tencent') return '腾讯云 ASR'
        if (option === 'auto') return '自动（优先腾讯云，回退微信原生）'
      }
      return option
    }
    return (
      <Select value={String(value ?? '') || '__direct__'} disabled={disabled} onValueChange={value => onChange(value === '__direct__' ? '' : value)}>
        <SelectTrigger id={field.key} className="w-full"><SelectValue /></SelectTrigger>
        <SelectContent><SelectGroup>
          {(field.options || []).map(option => (
            <SelectItem key={option} value={option || '__direct__'}>{optionLabel(option)}</SelectItem>
          ))}
        </SelectGroup></SelectContent>
      </Select>
    )
  }
  if (field.type === 'password') {
    return (
      <Input id={field.key} type="password" value={String(value ?? '')} disabled={disabled} autoComplete="off"
        placeholder={field.required ? '必填' : '留空保持不变'}
        onChange={e => onChange(e.target.value)} />
    )
  }
  if (field.type === 'number') {
    return (
      <Input id={field.key} type="number" value={String(value ?? '')} disabled={disabled} min={field.min} max={field.max}
        onChange={e => onChange(e.target.value === '' ? '' : Number(e.target.value))} />
    )
  }
  return <Input id={field.key} value={String(value ?? '')} disabled={disabled} onChange={e => onChange(e.target.value)} />
}

function Workspace({token, themeSystem, onLogout, miniApp = false}: {
  token: string
  themeSystem: ThemeSystem
  onLogout: () => void
  miniApp?: boolean
}) {
  const {theme, toggleTheme: onToggleTheme} = themeSystem
  const [snapshot, setSnapshot] = useState<ConfigSnapshot | null>(null)
  const [draft, setDraft] = useState<Record<string, unknown>>({})
  const [active, setActive] = useState('chat-appearance')
  const {chatOnly,navigate} = useWorkspaceRoute()
  useWorkspaceViewport()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [toast, setToast] = useState('')
  const [conflict, setConflict] = useState(false)
  const [messageDrafts] = useState(() => new Map<string, ComposerDraft>())
  const chatPreferences = useChatPreferences()
  const notifications = useBrowserNotifications()

  const pwa = usePwa({enabled:!miniApp,canReload:()=>!busy && !Object.keys(draft).length && editorsAllowReload()})
  useEffect(() => {
    if (!miniApp || chatOnly) return
    let disposed = false
    let activeBack: {show(): void; hide(): void; onClick(handler: () => void): void; offClick(handler: () => void): void} | undefined
    const onBack = () => navigate(true)
    const bind = (back?: typeof activeBack) => {
      if (disposed || !back) return
      activeBack = back
      back.show(); back.onClick(onBack)
    }
    if (window.Telegram?.WebApp?.BackButton) bind(window.Telegram.WebApp.BackButton)
    else void loadTelegramSDK().then(app => bind(app.BackButton)).catch(() => undefined)
    return () => {disposed = true; activeBack?.offClick(onBack); activeBack?.hide()}
  }, [miniApp, chatOnly, navigate])

  useEffect(() => {
    const warn = (event: BeforeUnloadEvent) => {
      if (busy || Object.keys(draft).length || [...messageDrafts.values()].some(draft => draft.body?.trim() || draft.files?.length || draft.attempt || draft.inFlight || draft.quote || draft.selected?.length || draft.all || draft.voice)) {event.preventDefault(); event.returnValue = ''}
    }
    window.addEventListener('beforeunload', warn)
    return () => window.removeEventListener('beforeunload', warn)
  }, [messageDrafts,draft,busy])

  useEffect(() => {
    if(chatOnly || snapshot)return
    const controller = new AbortController()
    request<ConfigSnapshot>('/api/config',token,{signal:controller.signal}).then(value=>{
      if(!controller.signal.aborted){
        setSnapshot(value)
        setError('')
        if(!value.runtimeAvailable) setActive(prev => prev === 'runtime' ? 'connection' : prev)
      }
    }).catch(e => {
      if(controller.signal.aborted)return
      if (e instanceof ApiError && e.code === 'unauthorized') onLogout()
      else setError(e.message)
    })
    return ()=>controller.abort()
  }, [token, onLogout, chatOnly, Boolean(snapshot)])

  const categories = useMemo(()=>snapshot ? groupSettingsPages(snapshot.groups) : [],[snapshot?.groups])
  useEffect(() => {
    const allPages = categories.flatMap(c => c.pages)
    if (allPages.length > 0 && !allPages.some(p => p.id === active)) {
      setActive(allPages[0].id)
    }
  }, [categories, active])

  const currentValue = (field: Field): FieldValue => {
    const raw = Object.prototype.hasOwnProperty.call(draft, field.key) ? draft[field.key] : snapshot?.values[field.key]
    return typeof raw === 'boolean' || typeof raw === 'number' ? raw : raw === undefined || raw === null ? '' : String(raw)
  }

  const setField = (field: Field, value: FieldValue) => {
    if (busy) return
    const saved = snapshot?.values[field.key]
    const next = {...draft}
    if (String(value) === String(saved ?? '') && field.type !== 'password') delete next[field.key]
    else if (field.type === 'password' && value === '') delete next[field.key]
    else next[field.key] = value
    setDraft(next)
  }

  const reloadConfig = async () => {
    if (busy) return
    setBusy(true)
    setError('')
    try {
      const latest = await api.getConfig(token)
      setSnapshot(latest)
      setConflict(false)
      setToast('已刷新最新配置。')
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) onLogout()
      setError('重新加载失败，输入已保留，请重试。')
    } finally {
      setBusy(false)
    }
  }

  const save = async () => {
    if (!snapshot || busy || conflict || !Object.keys(draft).length) return
    setBusy(true)
    setError('')
    setToast('')
    let data = snapshot
    const remaining = {...draft}
    let savedParts = 0
    try {
      for (const source of ['environment', 'runtime'] as const) {
        const values = Object.fromEntries(
          Object.entries(remaining).filter(([key]) => data.fields.some(f => f.key === key && f.source === source)),
        )
        if (!Object.keys(values).length) continue
        // PATCH has no fields/groups. Preserve the GET schema and immediately
        // advance the revision so a later failure cannot replay a saved batch.
        data = {...data, ...await api.patchConfig(token, source, data.revision, values)}
        for (const key of Object.keys(values)) delete remaining[key]
        savedParts++
        setSnapshot(data)
        setDraft({...remaining})
      }
      setConflict(false)
      setToast(data.restartRequired ? '已保存，重启后生效。' : '已保存。')
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) onLogout()
      const isConflict = e instanceof ApiError && e.code === 'conflict'
      const fieldErrors: Record<string, string> = {
        invalidSettingUrl: '服务地址格式不正确。',
        invalidSetting: '配置项格式或范围不正确。',
        validation: '配置项格式或范围不正确。',
        invalidRequest: '参数格式不正确。',
        proxyIncomplete: '请完整填写代理地址、协议与端口。',
        portConflict: '回调端口不能与 WebUI 端口相同。',
        runtimeUnavailable: '独立 WebUI 模式下无需配置机器人项。',
        weakOpenApiKey: '开放接口密钥至少 16 位。',
        invalidTemplate: '模板最多 4000 个字符。',
        missingMessageBody: '消息正文模板需包含 #[body]。',
        envOverridden: '该项已由环境变量锁定。',
        invalidContextLimit: '上下文条数范围 1–200。',
      }
      setConflict(isConflict)
      if (savedParts) setToast('部分配置已保存。')
      setError(isConflict
        ? '配置已在别处更新，点击重新加载后再保存。'
        : e instanceof ApiError ? `保存失败：${fieldErrors[e.code] ?? e.message}` : '保存失败，请重试。')
    } finally {
      setBusy(false)
    }
  }

  const activeGroup = categories.flatMap(category=>category.pages).find(page=>page.id === active)
  const navigation = {categories,active,onSelect:setActive}
  const fields = snapshot?.fields.filter(field => field.group === active) || []
  const environment = fields.filter(field => field.source === 'environment')
  const runtime = fields.filter(field => field.source === 'runtime')
  const aiUrlField = snapshot?.fields.find(field => field.key === 'AI_API_URL')
  const aiModelField = snapshot?.fields.find(field => field.key === 'AI_MODEL')
  const aiUrl = aiUrlField ? String(currentValue(aiUrlField) ?? '') : ''
  const aiModel = aiModelField ? String(currentValue(aiModelField) ?? '') : ''
  const templateDefaults: Record<string, string> = {
    ...CREATE_TEMPLATE_DEFAULTS,
    ...(snapshot?.templateDefaults || {}),
  }
  const templateValues: Record<string, string> = {}
  for (const key of TEMPLATE_KEYS) {
    const raw = Object.prototype.hasOwnProperty.call(draft, key) ? draft[key] : snapshot?.values[key]
    if (key === 'MESSAGE_DISPLAY') {
      templateValues[key] = typeof raw === 'string' && raw.trim() ? raw : templateDefaults[key] || ''
    } else if (typeof raw === 'string') {
      templateValues[key] = raw.trim() ? raw : ''
    } else {
      templateValues[key] = templateDefaults[key] ?? ''
    }
  }
  const canResetTemplates = active === 'templates' && Boolean(snapshot && !snapshot.demo) && fields.some(f => {
    if (snapshot?.envOverridden?.includes(f.key)) return false
    const expected = templateDefaults[f.key] ?? ''
    return String(currentValue(f) ?? '') !== expected
  })
  const resetTemplateDefaults = () => {
    if (!snapshot || busy || snapshot.demo) return
    setToast('已还原为默认配置，点击「保存」生效。')
    setDraft(prev => {
      const next = {...prev}
      for (const f of fields) {
        if (snapshot.envOverridden?.includes(f.key)) continue
        const expected = templateDefaults[f.key] ?? ''
        const saved = snapshot.values[f.key] ?? ''
        if (expected === saved) delete next[f.key]
        else next[f.key] = expected
      }
      return next
    })
  }

  const hasDraft = Object.keys(draft).length > 0
  let envSectionTitle = '服务配置（重启生效）'
  if (active === 'templates') envSectionTitle = '消息模板（实时生效）'
  else if (active === 'ai') envSectionTitle = 'AI 接口（实时生效）'

  const settingsBody = () => {
    if (!snapshot) {
      return (
        <div className="flex flex-col items-center gap-3 py-12">
          {error ? <Alert variant="destructive" className="max-w-md"><AlertDescription>{error}</AlertDescription></Alert> : <Spinner />}
          <Button variant="outline" className="rounded-xl" onClick={() => void reloadConfig()}>重新加载</Button>
        </div>
      )
    }
    if (active === 'chat-appearance') {
      return <ChatAppearance preferences={chatPreferences.preferences} onChange={chatPreferences.update} error={chatPreferences.error} themeSystem={themeSystem} />
    }
    if (snapshot.demo && ['automation', 'mcp'].includes(active)) {
      return <Alert><AlertDescription>演示模式下不可用。</AlertDescription></Alert>
    }
    if (active === 'automation') return <AutomationPanel token={token} />
    if (active === 'mcp') return <McpPanel token={token} />
    return (
      <Card className="rounded-2xl border-border/80 bg-card/90 shadow-xs">
        <CardHeader className="flex flex-row items-center justify-between gap-2 pb-4">
          <CardTitle className="text-base">{activeGroup?.label}</CardTitle>
          {active === 'templates' && !snapshot.demo && (
            <Button variant="outline" size="sm" className="rounded-xl" disabled={busy || !canResetTemplates} onClick={resetTemplateDefaults}>
              <RotateCcw data-icon="inline-start" /> 还原默认
            </Button>
          )}
        </CardHeader>
        <CardContent className="flex flex-col gap-6">
          {active === 'connection' && !snapshot.demo && <AccountConnectCard token={token} onAuthError={onLogout} />}
          {active === 'forward' && !snapshot.demo && <TelegramEmojiStatus token={token} />}
          {environment.length > 0 && (
            <Section title={envSectionTitle} fields={environment} currentValue={currentValue} setField={setField} busy={busy || Boolean(snapshot.demo)} envOverridden={snapshot.envOverridden} />
          )}
          {runtime.length > 0 && (
            <Section title={active === 'ai' ? 'AI 偏好（实时生效）' : '实时开关'} fields={runtime} envOverridden={snapshot.envOverridden} currentValue={currentValue} setField={setField} busy={busy || Boolean(snapshot.demo)} />
          )}
          {active === 'ai' && aiModelField && !snapshot.demo && (
            <AITools token={token} url={aiUrl} model={aiModel} onModel={model => setField(aiModelField, model)} />
          )}
          {active === 'templates' && <TemplatePreview values={templateValues} />}
          {active === 'forward' && !snapshot.demo && <TelegramDisplayOverrides token={token} />}
          {fields.length === 0 && <p className="text-sm text-muted-foreground">暂无配置项。</p>}
        </CardContent>
      </Card>
    )
  }

  const settingsPane = (
    <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
      <aside aria-label="设置分类侧栏" className="hidden min-h-0 w-64 shrink-0 flex-col border-r border-border/80 bg-sidebar/60 md:flex lg:w-72">
        <div className="flex h-14 shrink-0 items-center justify-between border-b border-border/75 px-4">
          <span className="text-sm font-semibold tracking-tight">设置</span>
          {snapshot?.runtimeAvailable
            ? <Badge variant="secondary" className="bg-success/15 text-success">TG 已启用</Badge>
            : <Badge variant="outline">纯 WebUI</Badge>}
        </div>
        <div className="wx-scroll flex-1 overflow-y-auto p-2.5">
          <DesktopSettingsNavigation {...navigation} />
        </div>
      </aside>

      <div className="chat-stage-ambient flex min-h-0 min-w-0 flex-1 flex-col bg-background">
        <header className="flex h-14 shrink-0 items-center justify-between gap-3 border-b border-border/75 bg-card/75 px-4 backdrop-blur-md md:px-6">
          <div className="flex min-w-0 flex-col">
            <h2 className="truncate text-sm font-semibold tracking-tight">{activeGroup?.label || '设置'}</h2>
            {activeGroup?.caption && <span className="hidden truncate text-[11px] text-muted-foreground sm:inline">{activeGroup.caption}</span>}
          </div>
          <div className="flex shrink-0 items-center gap-2">
            {!miniApp && <NotificationSettingsDialog notifications={notifications} />}
            {snapshot && !snapshot.demo && (hasDraft || conflict) && (
              <>
                {conflict && <Button variant="outline" size="sm" className="rounded-xl" disabled={busy} onClick={() => void reloadConfig()}>重新加载</Button>}
                {hasDraft && <Button variant="ghost" size="sm" className="rounded-xl" disabled={busy} onClick={() => {setDraft({}); setToast(''); setError('')}}>放弃</Button>}
                <Button size="sm" className="rounded-xl" disabled={busy || conflict || !hasDraft} onClick={() => void save()}>
                  {busy && <Spinner />} 保存更改
                </Button>
              </>
            )}
          </div>
        </header>
        {(error || toast || snapshot?.restartRequired) && !chatOnly && (
          <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border/70 bg-card/60 px-4 py-2 text-xs md:px-6">
            <span className={cn('text-muted-foreground', error && 'text-destructive', !error && snapshot?.restartRequired && 'text-warning')}>
              {error || toast || (snapshot?.restartRequired ? '部分更改需重启容器后生效' : '')}
            </span>
          </div>
        )}
        <div className="wx-scroll min-h-0 flex-1 overflow-y-auto p-4 md:p-6">
          <div className="mx-auto flex max-w-3xl flex-col gap-4">
            {snapshot && <MobileSettingsNavigation {...navigation} />}
            {settingsBody()}
          </div>
        </div>
      </div>
    </div>
  )

  return (
    <div className={cn('workspace-shell flex min-h-0 flex-col overflow-hidden', miniApp && 'mini-app-shell')} data-workspace={chatOnly ? 'chat' : 'manage'}>
      {!miniApp && pwa.updateReady && <div role="status" className="flex shrink-0 flex-wrap items-center justify-center gap-2 border-b border-border/75 bg-card/80 px-3 py-1.5 text-xs text-muted-foreground"><span className="inline-block size-2 rounded-full bg-success" /><span>{pwa.error || '新版本已就绪'}</span><Button size="sm" variant="outline" className="h-6 rounded-lg px-2.5 text-xs" onClick={() => void pwa.applyUpdate()}>立即更新</Button></div>}
      <main className="min-h-0 min-w-0 flex-1 overflow-hidden bg-background">
        <AvatarCacheProvider key={token} token={token}>
          <MessagesPanel
            preferences={chatPreferences.preferences}
            token={token}
            drafts={messageDrafts}
            onLogout={onLogout}
            visible={chatOnly}
            miniApp={miniApp}
            notifications={miniApp ? undefined : notifications}
            themeSystem={themeSystem}
            settingsOpen={!chatOnly}
            settingsPane={settingsPane}
            onManage={() => navigate(false)}
            onEnsureChatView={() => navigate(true)}
            controls={<ChatMenu theme={theme} onToggleTheme={onToggleTheme} onManage={() => navigate(false)} onLogout={onLogout} miniApp={miniApp} pwa={pwa} />}
          />
        </AvatarCacheProvider>
      </main>
    </div>
  )
}

function Section({title, fields, currentValue, setField, busy, envOverridden}: {
  title: string
  fields: Field[]
  currentValue: (field: Field) => FieldValue
  setField: (field: Field, value: FieldValue) => void
  busy: boolean
  envOverridden?: string[]
}) {
  return (
    <div className="flex flex-col gap-4">
      <h3 className="text-sm font-medium text-muted-foreground">{title}</h3>
      {fields.map(field => (
        <div key={field.key} className={cn('grid gap-2', field.type === 'boolean' ? 'grid-cols-[1fr_auto] items-center' : '')}>
          <div className="flex flex-col gap-1">
            <Label htmlFor={field.key}>
              {field.label}{field.required && <span className="text-destructive"> *</span>}
            </Label>
            {field.description && <p className="text-xs text-muted-foreground">{field.description}</p>}
            {envOverridden?.includes(field.key) && <p className="text-xs text-muted-foreground"><Badge variant="outline">ENV 覆盖</Badge> 当前运行使用 {field.key}；这里编辑的是数据库值。</p>}
          </div>
          <FieldControl field={field} value={currentValue(field)} disabled={busy}
            onChange={value => setField(field, value)} />
        </div>
      ))}
    </div>
  )
}

function MiniAppLogin({blocked, onAuthed}: {blocked: boolean; onAuthed: (token: string, expiresAt: number) => void}) {
  const [error, setError] = useState('')
  useEffect(() => {
    if (blocked) return
    const controller = new AbortController()
    if (!launch.initData) {setError('请从 Telegram 机器人菜单重新打开控制台。'); return}
    request<{token: string; expiresAt: number}>('/api/auth/telegram', '', {
      method: 'POST', body: JSON.stringify({initData: launch.initData}), signal: controller.signal,
    }).then(session => {if (!controller.signal.aborted) onAuthed(session.token, session.expiresAt)})
      .catch(e => {if (!controller.signal.aborted) setError(e instanceof ApiError && e.status === 403
        ? '仅机器人主人可访问。' : e instanceof ApiError && e.status === 503
          ? 'Mini App 未启用或尚未设置机器人主人，请先完成配置。'
          : 'Telegram 登录校验失败，请关闭后从机器人菜单重新打开。')})
    return () => controller.abort()
  }, [blocked, onAuthed])
  return <div className="mini-app-shell flex items-center justify-center p-4"><Card className="w-full max-w-sm">
    <CardHeader><CardTitle>wechat2tg 控制台</CardTitle></CardHeader>
    <CardContent>{blocked || error
      ? <Alert><AlertDescription>{blocked ? '已退出或登录已失效，请关闭后从机器人菜单重新打开。' : error}</AlertDescription></Alert>
      : <div className="flex items-center gap-2"><Spinner /> 正在验证 Telegram 身份</div>}
    </CardContent>
  </Card></div>
}

export default function App() {
  // Never fall back to a saved browser admin token inside Telegram.
  const [token, setToken] = useState<string>(() => launch.isMiniApp ? '' : localStorage.getItem(TOKEN_KEY) || '')
  const [miniBlocked, setMiniBlocked] = useState(false)
  const [expiresAt, setExpiresAt] = useState(0)
  const themeSystem = useThemeSystem(!launch.isMiniApp)
  const {setTheme} = themeSystem

  useEffect(() => {
    if (!launch.isMiniApp) return
    let disposed = false
    let cleanup: (() => void) | undefined
    loadTelegramSDK()
      .then(app => {if (!disposed) cleanup = connectTelegramAppearance(app, setTheme)})
      .catch(() => {clearLaunchCredentials()})
    return () => {disposed = true; cleanup?.()}
  }, [setTheme])

  const clearSession = useCallback(()=>{
    const state={...window.history.state}
    delete state.chatSession;delete state.chatConversation
    window.history.replaceState(state,'')
    setToken('')
  },[])
  useEffect(()=>{
    if(launch.isMiniApp)return
    const check=()=>{if(token && localStorage.getItem(TOKEN_KEY)!==token)clearSession()}
    window.addEventListener('storage',check);window.addEventListener('pageshow',check)
    return()=>{window.removeEventListener('storage',check);window.removeEventListener('pageshow',check)}
  },[token,clearSession])

  const logout = useCallback(() => {
    if (launch.isMiniApp) {
      setMiniBlocked(true)
      if (token) void request('/api/auth/logout', token, {method: 'POST', body: '{}'}).catch(() => undefined)
    } else localStorage.removeItem(TOKEN_KEY)
    clearSession()
  }, [token,clearSession])
  const miniAuthed = useCallback((value: string, expiry: number) => {setExpiresAt(expiry); setToken(value)}, [])
  useEffect(() => {
    if (!launch.isMiniApp || !token || !expiresAt) return
    const timer = window.setTimeout(logout, Math.max(0, expiresAt - Date.now()))
    return () => window.clearTimeout(timer)
  }, [token, expiresAt, logout])

  if (!token) return launch.isMiniApp ? <MiniAppLogin blocked={miniBlocked} onAuthed={miniAuthed} /> : <Auth onAuthed={setToken} />
  return (
    <Workspace
      miniApp={launch.isMiniApp}
      token={token}
      themeSystem={themeSystem}
      onLogout={logout}
    />
  )
}
