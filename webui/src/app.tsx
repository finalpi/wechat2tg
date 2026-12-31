import {useCallback, useEffect, useMemo, useState} from 'react'
import {Button} from '@/components/ui/button'
import {Input} from '@/components/ui/input'
import {Textarea} from '@/components/ui/textarea'
import {Label} from '@/components/ui/label'
import {Switch} from '@/components/ui/switch'
import {Card, CardContent, CardHeader, CardTitle} from '@/components/ui/card'
import {Badge} from '@/components/ui/badge'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {OptionPicker} from '@/components/ui/option-picker'
import {Spinner} from '@/components/ui/spinner'
import {api, request, ApiError, type ConfigSnapshot, type Field} from '@/lib/api'
import {clearMediaCache} from '@/lib/media-cache'
import {cn} from '@/lib/utils'
import {McpPanel} from '@/features/mcp-panel'
import {AccountConnectCard} from '@/features/account-connect-dialog'
import {AutomationPanel} from '@/features/automation-panel'
import {AITools} from '@/features/ai-tools'
import {TelegramEmojiStatus} from '@/features/telegram-emoji-status'
import {TelegramDisplayOverrides} from './features/telegram-display-overrides'
import {MessageStyleEditor} from '@/features/message-style-editor'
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
import {AppFeedbackProvider} from '@/lib/app-feedback'
import {GlobalContextMenuProvider} from '@/lib/context-menu'
import {useI18n} from '@/lib/i18n'
import type {ComposerDraft} from '@/features/message-composer'
import {HelpCircle, Languages, MessageSquare} from 'lucide-react'

type FieldValue = string | number | boolean

const TOKEN_KEY = 'webui-access-token'
const launch = telegramLaunch()
const CREATE_TEMPLATE_DEFAULTS: Record<string, string> = {
  CREATE_ROOM_NAME: '#[alias_first]',
  CREATE_CONTACT_NAME: '#[alias]#[[name]]',
}
const TEMPLATE_KEYS = ['CONTACT_MESSAGE_GROUP', 'OFFICIAL_MESSAGE_GROUP', 'ROOM_MESSAGE_GROUP', 'CREATE_ROOM_NAME', 'CREATE_CONTACT_NAME', 'MESSAGE_DISPLAY']

function Auth({onAuthed}: {onAuthed: (token: string) => void}) {
  const {isEn, toggleLocale, t} = useI18n()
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
      setError(e instanceof ApiError ? e.message : t('登录失败，请重试。', 'Sign-in failed. Please try again.'))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="relative flex min-h-screen items-center justify-center bg-background p-4">
      <div className="absolute right-4 top-4">
        <Button type="button" variant="outline" size="sm" className="rounded-[6px]" onClick={toggleLocale}>
          <Languages data-icon="inline-start" /> {isEn ? '中文' : 'English'}
        </Button>
      </div>
      <Card className="w-full max-w-sm rounded-[10px] border-border bg-card shadow-sm">
        <CardHeader className="items-center gap-3 pb-4 text-center">
          <div className="flex size-11 items-center justify-center rounded-[10px] bg-primary text-primary-foreground">
            <MessageSquare className="size-5" />
          </div>
          <div className="flex flex-col gap-1">
            <CardTitle className="text-lg tracking-tight">wechat2tg</CardTitle>
            <p className="text-xs text-muted-foreground">{t('输入访问令牌进入微信消息控制台', 'Enter your access token to open the WeChat console')}</p>
          </div>
        </CardHeader>
        <CardContent>
          <form onSubmit={submit} className="flex flex-col gap-4">
            <div className="flex flex-col gap-2">
              <Label htmlFor="token">{t('访问令牌', 'Access Token')}</Label>
              <Input id="token" type="password" value={token} autoFocus autoComplete="current-password"
                placeholder={t('输入访问令牌', 'Enter access token')} className="rounded-[6px]" onChange={e => setToken(e.target.value)} />
            </div>
            {error && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}
            <Button type="submit" className="w-full rounded-[6px]" disabled={busy || !token.trim()}>
              {busy && <Spinner />} {t('进入控制台', 'Open Console')}
            </Button>
          </form>
        </CardContent>
      </Card>
    </div>
  )
}

function FieldControl({field, value, onChange, disabled, envLocked}: {
  field: Field
  value: FieldValue
  onChange: (value: FieldValue) => void
  disabled: boolean
  envLocked?: boolean
}) {
  const {t} = useI18n()
  if (field.type === 'boolean') {
    return <Switch id={field.key} checked={value === true || value === 'true'} disabled={disabled} onCheckedChange={onChange} />
  }
  if (field.type === 'textarea') {
    return <Textarea id={field.key} value={String(value ?? '')} disabled={disabled} onChange={e => onChange(e.target.value)} />
  }
  if (field.type === 'select') {
    const optionLabel = (option: string) => {
      if (!option) return t('直连', 'Direct')
      if (field.key === 'VOICE_TRANSCRIPT_PROVIDER') {
        if (option === 'wechat') return t('微信原生', 'WeChat Native')
        if (option === 'tencent') return t('腾讯云 ASR', 'Tencent ASR')
        if (option === 'auto') return t('自动', 'Auto')
      }
      if (field.key === 'language') {
        if (option === 'zh-CN') return '中文'
        if (option === 'en-US') return 'English'
      }
      return option
    }
    const opts = (field.options || []).map(option => ({value: option, label: optionLabel(option)}))
    return (
      <OptionPicker
        id={field.key}
        value={String(value ?? '')}
        options={opts}
        disabled={disabled}
        ariaLabel={field.label}
        onChange={onChange}
      />
    )
  }
  if (field.type === 'password') {
    return (
      <Input id={field.key} type="password" value={String(value ?? '')} disabled={disabled} autoComplete="off"
        placeholder={envLocked ? t('已由环境变量配置', 'Configured via env') : field.required ? t('必填', 'Required') : t('留空保持不变', 'Leave empty to keep unchanged')}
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
  const {locale, isEn, toggleLocale, t} = useI18n()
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
    if(chatOnly)return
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
  }, [token, onLogout, chatOnly, locale])

  const categories = useMemo(() => {
    if (!snapshot) return []
    const hideTelegramGroups = snapshot.telegramEnabled === false || !snapshot.runtimeAvailable
    const visibleGroups = hideTelegramGroups
      ? snapshot.groups.filter(g => !['runtime', 'forward', 'templates'].includes(g.id))
      : snapshot.groups
    return groupSettingsPages(visibleGroups, locale)
  }, [snapshot, locale])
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
    if (busy || snapshot?.envOverridden?.includes(field.key)) return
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
      setToast(t('已刷新最新配置。', 'Configuration refreshed.'))
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) onLogout()
      setError(t('重新加载失败，输入已保留，请重试。', 'Reload failed. Your edits were preserved; please try again.'))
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
      setToast(data.restartRequired ? t('已保存，重启后生效。', 'Saved. Restart required to take effect.') : t('已保存。', 'Saved.'))
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) onLogout()
      const isConflict = e instanceof ApiError && e.code === 'conflict'
      const fieldErrors: Record<string, string> = {
        invalidSettingUrl: t('服务地址格式不正确。', 'Invalid service URL format.'),
        invalidSetting: t('配置项格式或范围不正确。', 'Invalid setting format or range.'),
        validation: t('配置项格式或范围不正确。', 'Invalid setting format or range.'),
        invalidRequest: t('参数格式不正确。', 'Invalid request parameters.'),
        proxyIncomplete: t('请完整填写代理地址、协议与端口。', 'Please fill in proxy host, protocol, and port.'),
        portConflict: t('回调端口不能与 WebUI 端口相同。', 'Callback port cannot match the WebUI port.'),
        runtimeUnavailable: t('独立 WebUI 模式下无需配置机器人项。', 'Bot settings are unavailable in standalone WebUI mode.'),
        weakOpenApiKey: t('开放接口密钥至少 16 位。', 'Open API key must be at least 16 characters.'),
        invalidTemplate: t('模板最多 4000 个字符。', 'Template cannot exceed 4,000 characters.'),
        missingMessageBody: t('消息正文模板需包含 #[body]。', 'Message display template must include #[body].'),
        envOverridden: t('该项已由环境变量锁定。', 'This setting is locked by an environment variable.'),
        invalidContextLimit: t('上下文条数范围 1–200。', 'Context limit must be between 1 and 200.'),
      }
      setConflict(isConflict)
      if (savedParts) setToast(t('部分配置已保存。', 'Some settings were saved.'))
      setError(isConflict
        ? t('配置已在别处更新，点击重新加载后再保存。', 'Settings changed elsewhere. Click Reload before saving.')
        : e instanceof ApiError
          ? t('保存失败：{msg}', 'Save failed: {msg}', {msg: fieldErrors[e.code] ?? e.message})
          : t('保存失败，请重试。', 'Save failed. Please try again.'))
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
  const setTemplateValues = (updates: Record<string, string>) => {
    if (busy || !snapshot || snapshot.demo) return
    setDraft(prev => {
      const next = {...prev}
      for (const [key, val] of Object.entries(updates)) {
        if (snapshot.envOverridden?.includes(key)) continue
        const saved = snapshot.values[key]
        if (String(val) === String(saved ?? '')) delete next[key]
        else next[key] = val
      }
      return next
    })
  }

  const templateValues: Record<string, string> = {}
  for (const key of TEMPLATE_KEYS) {
    if (Object.prototype.hasOwnProperty.call(draft, key)) {
      templateValues[key] = String(draft[key] ?? '')
    } else {
      const raw = snapshot?.values[key]
      if (key === 'MESSAGE_DISPLAY') {
        templateValues[key] = typeof raw === 'string' && raw.trim() ? raw : templateDefaults[key] || ''
      } else if (typeof raw === 'string') {
        templateValues[key] = raw.trim() ? raw : ''
      } else {
        templateValues[key] = templateDefaults[key] ?? ''
      }
    }
  }
  const canResetTemplates = active === 'templates' && Boolean(snapshot && !snapshot.demo) && fields.some(f => {
    if (snapshot?.envOverridden?.includes(f.key)) return false
    const expected = templateDefaults[f.key] ?? ''
    return String(currentValue(f) ?? '') !== expected
  })
  const resetTemplateDefaults = () => {
    if (!snapshot || busy || snapshot.demo) return
    setToast(t('已还原为默认配置，点击「保存」生效。', 'Restored defaults. Click Save Changes to apply.'))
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
  let envSectionTitle = t('服务配置', 'Service')
  if (active === 'templates') envSectionTitle = t('消息模板', 'Templates')
  else if (active === 'ai') envSectionTitle = t('AI 接口', 'AI Endpoint')

  const settingsBody = () => {
    if (!snapshot) {
      return (
        <div className="flex flex-col items-center gap-3 py-12">
          {error ? <Alert variant="destructive" className="max-w-md"><AlertDescription>{error}</AlertDescription></Alert> : <Spinner />}
          <Button variant="outline" className="rounded-[6px]" onClick={() => void reloadConfig()}>{t('重新加载', 'Reload')}</Button>
        </div>
      )
    }
    if (active === 'chat-appearance') {
      return (
        <ChatAppearance
          preferences={chatPreferences.preferences}
          onChange={chatPreferences.update}
          error={chatPreferences.error}
          themeSystem={themeSystem}
          onOpenVisualEditor={() => {
            navigate(true)
            requestAnimationFrame(() => window.dispatchEvent(new CustomEvent('wx2tg:open-visual-editor')))
          }}
        />
      )
    }
    if (snapshot.demo && ['automation', 'mcp'].includes(active)) {
      return <Alert><AlertDescription>{t('演示模式下不可用。', 'Unavailable in demo mode.')}</AlertDescription></Alert>
    }
    if (active === 'automation') return <AutomationPanel token={token} />
    if (active === 'mcp') return <McpPanel token={token} />
    if (active === 'templates') {
      return (
        <MessageStyleEditor
          fields={environment}
          values={templateValues}
          onSetValues={setTemplateValues}
          busy={busy || Boolean(snapshot.demo)}
          envOverridden={snapshot.envOverridden || []}
          canReset={canResetTemplates}
          onReset={resetTemplateDefaults}
        />
      )
    }
    return (
      <Card className="rounded-[10px] border-border bg-card shadow-none">
        <CardHeader className="flex flex-row items-center justify-between gap-2 pb-4">
          <CardTitle className="text-base">{activeGroup?.label}</CardTitle>
        </CardHeader>
        <CardContent className="flex flex-col gap-6">
          {active === 'connection' && !snapshot.demo && <AccountConnectCard token={token} onAuthError={onLogout} />}
          {active === 'forward' && !snapshot.demo && <TelegramEmojiStatus token={token} />}
          {environment.length > 0 && (
            <Section title={envSectionTitle} fields={environment} currentValue={currentValue} setField={setField} busy={busy || Boolean(snapshot.demo)} envOverridden={snapshot.envOverridden} />
          )}
          {runtime.length > 0 && (
            <Section title={active === 'ai' ? t('AI 偏好（实时生效）', 'AI Preferences (Live)') : t('实时开关', 'Live Toggles')} fields={runtime} envOverridden={snapshot.envOverridden} currentValue={currentValue} setField={setField} busy={busy || Boolean(snapshot.demo)} />
          )}
          {active === 'ai' && aiModelField && !snapshot.demo && (
            <AITools token={token} url={aiUrl} model={aiModel} onModel={model => setField(aiModelField, model)} />
          )}
          {active === 'forward' && !snapshot.demo && <TelegramDisplayOverrides token={token} />}
          {fields.length === 0 && <p className="text-sm text-muted-foreground">{t('暂无配置项。', 'No settings in this section.')}</p>}
        </CardContent>
      </Card>
    )
  }

  const settingsPane = (
    <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
      <aside aria-label={t('设置分类侧栏', 'Settings sidebar')} className="hidden min-h-0 w-64 shrink-0 flex-col border-r border-border bg-sidebar md:flex lg:w-72">
        <div className="flex h-12 shrink-0 items-center justify-between border-b border-border px-4">
          <span className="text-sm font-semibold tracking-tight">{t('设置', 'Settings')}</span>
          {snapshot?.runtimeAvailable
            ? <Badge variant="secondary" className="bg-success/15 text-success">{t('TG 已启用', 'TG Enabled')}</Badge>
            : <Badge variant="outline">{t('纯 WebUI', 'WebUI Only')}</Badge>}
        </div>
        <div className="wx-scroll flex-1 overflow-y-auto p-2.5">
          <DesktopSettingsNavigation {...navigation} />
        </div>
      </aside>

      <div className="flex min-h-0 min-w-0 flex-1 flex-col bg-background">
        <header className="flex h-12 shrink-0 items-center justify-between gap-3 border-b border-border bg-background px-4 md:px-6">
          <div className="flex min-w-0 flex-col">
            <h2 className="truncate text-sm font-semibold tracking-tight">{activeGroup?.label || t('设置', 'Settings')}</h2>
          </div>
          <div className="flex shrink-0 items-center gap-2">
            <Button variant="ghost" size="sm" className="rounded-[6px] text-xs" onClick={toggleLocale} title={t('切换为英文界面', 'Switch to Chinese')}>
              <Languages data-icon="inline-start" /> {isEn ? '中文' : 'EN'}
            </Button>
            {!miniApp && <NotificationSettingsDialog notifications={notifications} />}
            {snapshot && !snapshot.demo && (hasDraft || conflict) && (
              <>
                {conflict && <Button variant="outline" size="sm" className="rounded-[6px]" disabled={busy} onClick={() => void reloadConfig()}>{t('重新加载', 'Reload')}</Button>}
                {hasDraft && <Button variant="ghost" size="sm" className="rounded-[6px]" disabled={busy} onClick={() => {setDraft({}); setToast(''); setError('')}}>{t('放弃', 'Discard')}</Button>}
                <Button size="sm" className="rounded-[6px]" disabled={busy || conflict || !hasDraft} onClick={() => void save()}>
                  {busy && <Spinner />} {t('保存更改', 'Save Changes')}
                </Button>
              </>
            )}
          </div>
        </header>
        {(error || toast || snapshot?.restartRequired) && !chatOnly && (
          <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border bg-sidebar px-4 py-2 text-xs md:px-6">
            <span className={cn('text-muted-foreground', error && 'text-destructive', !error && snapshot?.restartRequired && 'text-warning')}>
              {error || toast || (snapshot?.restartRequired ? t('部分更改需重启容器后生效', 'Some changes require a container restart to take effect') : '')}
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
      {!miniApp && pwa.updateReady && <div role="status" className="flex shrink-0 flex-wrap items-center justify-center gap-2 border-b border-border bg-card px-3 py-1.5 text-xs text-muted-foreground"><span className="inline-block size-2 rounded-full bg-success" /><span>{pwa.error || t('新版本已就绪', 'A new version is ready')}</span><Button size="sm" variant="outline" className="h-6 rounded-[6px] px-2.5 text-xs" onClick={() => void pwa.applyUpdate()}>{t('立即更新', 'Update now')}</Button></div>}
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
  const {t} = useI18n()
  return (
    <div className="flex flex-col gap-4">
      <h3 className="text-sm font-medium text-muted-foreground">{title}</h3>
      {fields.map(field => {
        const isEnvLocked = Boolean(envOverridden?.includes(field.key))
        return (
          <div key={field.key} className={cn('grid gap-2', field.type === 'boolean' ? 'grid-cols-[1fr_auto] items-center' : '')}>
            <div className="flex items-center gap-1.5">
              <Label htmlFor={field.key}>
                {field.label}{field.required && <span className="text-destructive"> *</span>}
              </Label>
              {field.description && (
                <span
                  title={field.description}
                  aria-label={field.description}
                  className="inline-flex cursor-help text-muted-foreground/50 transition-colors hover:text-muted-foreground"
                >
                  <HelpCircle className="size-3.5" />
                </span>
              )}
              {isEnvLocked && (
                <Badge
                  variant="secondary"
                  title={t('当前值由环境变量 {key} 提供，无法在此修改', 'Provided by env {key} (read-only)', {key: field.key})}
                  className="h-4 px-1.5 text-[10px] font-normal"
                >
                  {t('环境变量', 'ENV')}
                </Badge>
              )}
            </div>
            <FieldControl
              field={field}
              value={currentValue(field)}
              disabled={busy || isEnvLocked}
              envLocked={isEnvLocked}
              onChange={value => setField(field, value)}
            />
          </div>
        )
      })}
    </div>
  )
}

function MiniAppLogin({blocked, onAuthed}: {blocked: boolean; onAuthed: (token: string, expiresAt: number) => void}) {
  const {t} = useI18n()
  const [error, setError] = useState('')
  useEffect(() => {
    if (blocked) return
    const controller = new AbortController()
    if (!launch.initData) {setError(t('请从 Telegram 机器人菜单重新打开控制台。', 'Please reopen the console from the Telegram bot menu.')); return}
    request<{token: string; expiresAt: number}>('/api/auth/telegram', '', {
      method: 'POST', body: JSON.stringify({initData: launch.initData}), signal: controller.signal,
    }).then(session => {if (!controller.signal.aborted) onAuthed(session.token, session.expiresAt)})
      .catch(e => {if (!controller.signal.aborted) setError(e instanceof ApiError && e.status === 403
        ? t('仅机器人主人可访问。', 'Only the bot owner can access this console.') : e instanceof ApiError && e.status === 503
          ? t('Mini App 未启用或尚未设置机器人主人，请先完成配置。', 'Mini App is disabled or bot owner is not configured yet.')
          : t('Telegram 登录校验失败，请关闭后从机器人菜单重新打开。', 'Telegram authentication failed. Close and reopen from the bot menu.'))})
    return () => controller.abort()
  }, [blocked, onAuthed, t])
  return <div className="mini-app-shell flex items-center justify-center p-4"><Card className="w-full max-w-sm">
    <CardHeader><CardTitle>{t('wechat2tg 控制台', 'wechat2tg Console')}</CardTitle></CardHeader>
    <CardContent>{blocked || error
      ? <Alert><AlertDescription>{blocked ? t('已退出或登录已失效，请关闭后从机器人菜单重新打开。', 'Signed out or session expired. Close and reopen from the bot menu.') : error}</AlertDescription></Alert>
      : <div className="flex items-center gap-2"><Spinner /> {t('正在验证 Telegram 身份', 'Verifying Telegram identity')}</div>}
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
    clearMediaCache()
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

  const content = !token
    ? (launch.isMiniApp ? <MiniAppLogin blocked={miniBlocked} onAuthed={miniAuthed} /> : <Auth onAuthed={setToken} />)
    : (
      <Workspace
        miniApp={launch.isMiniApp}
        token={token}
        themeSystem={themeSystem}
        onLogout={logout}
      />
    )
  return (
    <AppFeedbackProvider>
      <GlobalContextMenuProvider theme={themeSystem.theme} onToggleTheme={themeSystem.toggleTheme}>
        {content}
      </GlobalContextMenuProvider>
    </AppFeedbackProvider>
  )
}
