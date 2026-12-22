import {useCallback, useEffect, useState} from 'react'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Badge} from '@/components/ui/badge'
import {Button} from '@/components/ui/button'
import {Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle} from '@/components/ui/dialog'
import {Input} from '@/components/ui/input'
import {Label} from '@/components/ui/label'
import {Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue} from '@/components/ui/select'
import {Spinner} from '@/components/ui/spinner'
import {Tabs, TabsContent, TabsList, TabsTrigger} from '@/components/ui/tabs'
import {ApiError} from '@/lib/api'
import {tr, useI18n} from '@/lib/i18n'
import type {MessageEventHub} from '@/lib/message-events'
import {messagesApi, type TelegramAuthStatus, type WechatAuthStatus} from '@/lib/messages-api'
import {Smartphone} from 'lucide-react'
import {
  CfCheck as CheckCircle2,
  CfLogout as LogOut,
  CfQrCode as QrCode,
  CfRefresh as RefreshCw,
  CfTelegram,
  CfWechat,
} from '@/components/campfire-icons'

function deviceTypeLabel(dt: string) {
  switch (dt) {
    case 'ipad':
      return tr('iPad（推荐）', 'iPad (Recommended)')
    case 'mac':
      return 'Mac'
    case 'win':
      return 'Windows'
    case 'car':
      return tr('Car（车载）', 'Car')
    case 'pad':
      return 'Pad'
    case 'ipadX':
      return tr('iPadX（风控备用）', 'iPadX (Fallback)')
    default:
      return dt
  }
}

function errText(e: unknown, fallback: string) {
  if (e instanceof ApiError) return e.message || fallback
  if (e instanceof Error && e.message) return e.message
  return fallback
}

export function AccountConnectDialog({
  open,
  onOpenChange,
  initialTab = 'wechat',
  token,
  events,
  onAuthError,
  onStatusUpdated,
  onOpenSettings,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  initialTab?: 'wechat' | 'telegram'
  token: string
  events?: MessageEventHub
  onAuthError: (error: unknown) => void
  onStatusUpdated?: () => void
  onOpenSettings?: () => void
}) {
  const {t} = useI18n()
  const [tab, setTab] = useState<'wechat' | 'telegram'>(initialTab)
  const [wx, setWx] = useState<WechatAuthStatus | null>(null)
  const [tg, setTg] = useState<TelegramAuthStatus | null>(null)
  const [wxBusy, setWxBusy] = useState(false)
  const [tgBusy, setTgBusy] = useState(false)
  const [wxError, setWxError] = useState('')
  const [tgError, setTgError] = useState('')
  const [selectedDevice, setSelectedDevice] = useState('ipad')
  const [confirmWxLogout, setConfirmWxLogout] = useState(false)
  const [confirmTgLogout, setConfirmTgLogout] = useState(false)
  const [nowSec, setNowSec] = useState(() => Math.floor(Date.now() / 1000))

  // Telegram interactive login inputs
  const [phone, setPhone] = useState('')
  const [code, setCode] = useState('')
  const [password, setPassword] = useState('')

  useEffect(() => {
    if (open) {
      setTab(initialTab)
      setWxError('')
      setTgError('')
      setConfirmWxLogout(false)
      setConfirmTgLogout(false)
    }
  }, [open, initialTab])

  const loadStatuses = useCallback(async (signal?: AbortSignal) => {
    try {
      const [wxRes, tgRes] = await Promise.all([
        messagesApi.wechatAuthStatus(token, signal).catch(e => {
          if (e instanceof ApiError && e.status === 401) onAuthError(e)
          return null
        }),
        messagesApi.telegramAuthStatus(token, signal).catch(e => {
          if (e instanceof ApiError && e.status === 401) onAuthError(e)
          return null
        }),
      ])
      if (signal?.aborted) return
      if (wxRes) {
        setWx(prev => {
          if (prev && !prev.online && wxRes.online) {
            onStatusUpdated?.()
          }
          return wxRes
        })
        if (wxRes.deviceType) setSelectedDevice(wxRes.deviceType)
      }
      if (tgRes) setTg(tgRes)
    } catch (e) {
      if (!signal?.aborted && e instanceof ApiError && e.status === 401) onAuthError(e)
    }
  }, [token, onAuthError, onStatusUpdated])

  useEffect(() => {
    if (!open) return
    const controller = new AbortController()
    void loadStatuses(controller.signal)
    return () => controller.abort()
  }, [open, loadStatuses])

  // Subscribe to live SSE wechat_auth / status updates
  useEffect(() => {
    if (!open || !events) return
    return events.subscribe(ev => {
      if (ev.event === 'change' && (ev.data.type === 'wechat_auth' || ev.data.type === 'status')) {
        void loadStatuses()
      }
    })
  }, [open, events, loadStatuses])

  // Countdown + fallback 2.5s poll while waiting for QR scan or awaken confirmation
  useEffect(() => {
    if (!open) return
    const waiting = wx && !wx.online && (wx.state === 'qr_ready' || wx.state === 'scanned')
    const timer = window.setInterval(() => {
      setNowSec(Math.floor(Date.now() / 1000))
      if (waiting) void loadStatuses()
    }, waiting ? 2500 : 5000)
    return () => window.clearInterval(timer)
  }, [open, wx?.online, wx?.state, loadStatuses])

  const startQr = async (deviceType?: string, force = false) => {
    setWxBusy(true)
    setWxError('')
    try {
      const target = deviceType || selectedDevice
      const res = await messagesApi.wechatStartQr(token, {deviceType: target, force})
      setWx(res)
      if (res.deviceType) setSelectedDevice(res.deviceType)
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) onAuthError(e)
      else setWxError(errText(e, t('获取微信登录二维码失败', 'Failed to fetch WeChat login QR code')))
    } finally {
      setWxBusy(false)
    }
  }

  const cancelQr = async () => {
    setWxBusy(true)
    setWxError('')
    try {
      const res = await messagesApi.wechatCancelQr(token)
      setWx(res)
    } catch (e) {
      setWxError(errText(e, t('取消扫码失败', 'Failed to cancel QR login')))
    } finally {
      setWxBusy(false)
    }
  }

  const reloginWx = async () => {
    setWxBusy(true)
    setWxError('')
    try {
      const res = await messagesApi.wechatRelogin(token)
      setWx(res)
      if (res.online) onStatusUpdated?.()
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) onAuthError(e)
      else setWxError(errText(e, t('唤醒重连失败，请尝试扫码登录', 'Wake-up reconnect failed; please try QR login')))
    } finally {
      setWxBusy(false)
    }
  }

  const logoutWx = async () => {
    setWxBusy(true)
    setWxError('')
    try {
      const res = await messagesApi.wechatLogout(token)
      setWx(res)
      setConfirmWxLogout(false)
      onStatusUpdated?.()
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) onAuthError(e)
      else setWxError(errText(e, t('退出微信登录失败', 'Failed to sign out of WeChat')))
    } finally {
      setWxBusy(false)
    }
  }

  const sendTgCode = async (e: React.FormEvent) => {
    e.preventDefault()
    if (!phone.trim()) return
    setTgBusy(true)
    setTgError('')
    try {
      const res = await messagesApi.telegramRequestCode(token, phone.trim())
      setTg(res)
      setCode('')
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) onAuthError(err)
      else setTgError(errText(err, t('发送验证码失败', 'Failed to send verification code')))
    } finally {
      setTgBusy(false)
    }
  }

  const verifyTgCode = async (e: React.FormEvent) => {
    e.preventDefault()
    if (!code.trim()) return
    setTgBusy(true)
    setTgError('')
    try {
      const res = await messagesApi.telegramSubmitCode(token, code.trim())
      setTg(res)
      if (res.userAuthorized) {
        setCode('')
        setPassword('')
        onStatusUpdated?.()
      }
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) onAuthError(err)
      else setTgError(errText(err, t('验证码校验失败', 'Verification code check failed')))
    } finally {
      setTgBusy(false)
    }
  }

  const verifyTgPassword = async (e: React.FormEvent) => {
    e.preventDefault()
    if (!password) return
    setTgBusy(true)
    setTgError('')
    try {
      const res = await messagesApi.telegramSubmitPassword(token, password)
      setTg(res)
      if (res.userAuthorized) {
        setPassword('')
        onStatusUpdated?.()
      }
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) onAuthError(err)
      else setTgError(errText(err, t('2FA 密码验证失败', '2FA password verification failed')))
    } finally {
      setTgBusy(false)
    }
  }

  const cancelTg = async () => {
    setTgBusy(true)
    setTgError('')
    try {
      const res = await messagesApi.telegramCancelLogin(token)
      setTg(res)
      setCode('')
      setPassword('')
    } catch (err) {
      setTgError(errText(err, t('取消失败', 'Failed to cancel')))
    } finally {
      setTgBusy(false)
    }
  }

  const logoutTg = async () => {
    setTgBusy(true)
    setTgError('')
    try {
      const res = await messagesApi.telegramLogout(token)
      setTg(res)
      setConfirmTgLogout(false)
      onStatusUpdated?.()
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) onAuthError(err)
      else setTgError(errText(err, t('退出 Telegram 失败', 'Failed to sign out of Telegram')))
    } finally {
      setTgBusy(false)
    }
  }

  const remainingSec = wx?.expiresAt ? Math.max(0, wx.expiresAt - nowSec) : null
  const deviceOptions = wx?.supportedDeviceTypes?.length
    ? wx.supportedDeviceTypes
    : ['ipad', 'mac', 'win', 'car', 'pad', 'ipadX']

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t('账号登录与连接', 'Account Login & Connection')}</DialogTitle>
          <DialogDescription>
            {t(
              '可直接在这里登录微信和 Telegram；不登录 Telegram 也能正常使用 WebUI 与 MCP。',
              'Sign in to WeChat and Telegram directly here; WebUI and MCP work normally even without Telegram.',
            )}
          </DialogDescription>
        </DialogHeader>

        <Tabs value={tab} onValueChange={v => setTab(v as 'wechat' | 'telegram')} className="w-full">
          <TabsList className="grid w-full grid-cols-2 rounded-xl">
            <TabsTrigger value="wechat" className="gap-1.5 rounded-lg">
              <CfWechat className="size-4" />
              <span>{t('微信', 'WeChat')}</span>
              {wx && (
                <span className={`size-2 rounded-full ${wx.online ? 'bg-success' : 'bg-warning'}`} />
              )}
            </TabsTrigger>
            <TabsTrigger value="telegram" className="gap-1.5 rounded-lg">
              <CfTelegram className="size-4" />
              <span>Telegram</span>
              {tg && (
                <span
                  className={`size-2 rounded-full ${
                    !tg.enabled
                      ? 'bg-muted-foreground/50'
                      : tg.botConnected
                        ? 'bg-success'
                        : 'bg-warning'
                  }`}
                />
              )}
            </TabsTrigger>
          </TabsList>

          {/* WeChat Login Tab */}
          <TabsContent value="wechat" className="mt-4 flex flex-col gap-4">
            {!wx ? (
              <div className="flex items-center justify-center gap-2 py-8 text-sm text-muted-foreground">
                <Spinner /> {t('正在获取微信连接状态…', 'Checking WeChat connection status…')}
              </div>
            ) : wx.online ? (
              <div className="flex flex-col gap-4">
                <div className="flex items-start justify-between gap-3 rounded-xl border border-border/80 bg-muted/40 p-4">
                  <div className="flex flex-col gap-1">
                    <div className="flex items-center gap-2">
                      <CheckCircle2 className="size-4 text-success" />
                      <span className="font-medium">{wx.nickname || wx.wxid || t('微信已在线', 'WeChat Online')}</span>
                      <Badge variant="secondary">{t('在线', 'Online')}</Badge>
                    </div>
                    {wx.wxid && (
                      <p className="text-xs text-muted-foreground">{t('账号 ID：', 'Account ID: ')}{wx.wxid}</p>
                    )}
                    <p className="text-xs text-muted-foreground">
                      {t('登录协议：', 'Protocol: ')}{deviceTypeLabel(wx.deviceType)}
                      {wx.deviceName ? ` · ${wx.deviceName}` : ''}
                    </p>
                  </div>
                </div>
                {wxError && (
                  <Alert variant="destructive">
                    <AlertDescription>{wxError}</AlertDescription>
                  </Alert>
                )}
                <div className="flex flex-wrap items-center justify-end gap-2">
                  <Button variant="outline" size="sm" disabled={wxBusy} onClick={() => void loadStatuses()}>
                    <RefreshCw className="size-3.5" /> {t('刷新状态', 'Refresh Status')}
                  </Button>
                  {!confirmWxLogout ? (
                    <Button variant="destructive" size="sm" disabled={wxBusy} onClick={() => setConfirmWxLogout(true)}>
                      <LogOut className="size-3.5" /> {t('退出微信登录', 'Sign Out of WeChat')}
                    </Button>
                  ) : (
                    <div className="flex items-center gap-2">
                      <Button variant="ghost" size="sm" disabled={wxBusy} onClick={() => setConfirmWxLogout(false)}>
                        {t('取消', 'Cancel')}
                      </Button>
                      <Button variant="destructive" size="sm" disabled={wxBusy} onClick={() => void logoutWx()}>
                        {wxBusy && <Spinner />} {t('确认退出', 'Confirm Sign Out')}
                      </Button>
                    </div>
                  )}
                </div>
              </div>
            ) : (
              <div className="flex flex-col gap-4">
                <div className="flex items-end gap-2">
                  <div className="flex flex-1 flex-col gap-1.5">
                    <Label htmlFor="wx-device-type" className="text-xs text-muted-foreground">
                      {t('登录协议 / 设备类型', 'Protocol / Device Type')}
                    </Label>
                    <Select
                      value={selectedDevice}
                      disabled={wxBusy}
                      onValueChange={val => {
                        setSelectedDevice(val)
                        if (wx.qrDataUrl || wx.state === 'qr_ready' || wx.state === 'scanned') {
                          void startQr(val, true)
                        }
                      }}
                    >
                      <SelectTrigger id="wx-device-type" className="h-9 rounded-xl">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectGroup>
                          {deviceOptions.map(opt => (
                            <SelectItem key={opt} value={opt}>
                              {deviceTypeLabel(opt)}
                            </SelectItem>
                          ))}
                        </SelectGroup>
                      </SelectContent>
                    </Select>
                  </div>
                  <Button
                    variant="default"
                    size="sm"
                    className="h-9 rounded-xl"
                    disabled={wxBusy}
                    onClick={() => void startQr(selectedDevice, true)}
                  >
                    {wxBusy ? <Spinner /> : <QrCode className="size-4" />}
                    {wx.qrDataUrl ? t('刷新二维码', 'Refresh QR') : t('获取二维码', 'Get QR Code')}
                  </Button>
                </div>

                {/* QR Stage */}
                <div className="flex flex-col items-center justify-center gap-3 rounded-2xl border border-border/80 bg-muted/30 p-5 text-center">
                  {wx.qrDataUrl ? (
                    <div className="relative flex items-center justify-center rounded-2xl bg-white p-3 shadow-xs">
                      <img
                        src={wx.qrDataUrl}
                        alt={t('微信登录二维码', 'WeChat Login QR Code')}
                        className={`size-52 rounded-lg object-contain transition-opacity ${
                          wx.state === 'scanned' ? 'opacity-25' : 'opacity-100'
                        }`}
                      />
                      {wx.state === 'scanned' && (
                        <div className="absolute inset-0 flex flex-col items-center justify-center gap-2 rounded-2xl bg-white/85 px-4 text-center text-zinc-900">
                          <CheckCircle2 className="size-8 text-emerald-600" />
                          <span className="text-sm font-medium">{t('已扫码', 'Scanned')}</span>
                          <span className="text-xs text-zinc-600">{t('请在手机微信上点击确认登录', 'Please confirm login on WeChat on your phone')}</span>
                        </div>
                      )}
                    </div>
                  ) : (
                    <div className="flex flex-col items-center gap-2 py-6">
                      <div className="flex size-12 items-center justify-center rounded-2xl bg-primary/10 text-primary">
                        <QrCode className="size-6" />
                      </div>
                      <p className="text-sm font-medium">
                        {wx.state === 'scanned'
                          ? t('等待手机微信确认登录', 'Waiting for confirmation on your phone')
                          : t('点击上方「获取二维码」扫码登录微信', 'Click "Get QR Code" above to sign in to WeChat')}
                      </p>
                      <p className="max-w-xs text-xs text-muted-foreground">
                        {t(
                          '首次登录加载联系人可能稍慢，如遇风控可切换为 iPadX 协议重试。',
                          'Loading contacts on first login may take a moment. If rate-limited, try switching to the iPadX protocol.',
                        )}
                      </p>
                    </div>
                  )}

                  {wx.message && (
                    <p className="text-xs text-muted-foreground">{wx.message}</p>
                  )}
                  {remainingSec !== null && wx.qrDataUrl && (
                    <p className="text-[11px] tabular-nums text-muted-foreground">
                      {t('有效期剩余约 {sec} 秒（过期自动刷新）', 'Expires in ~{sec}s (auto-refreshes when expired)', {sec: remainingSec})}
                    </p>
                  )}
                </div>

                {wxError && (
                  <Alert variant="destructive">
                    <AlertDescription>{wxError}</AlertDescription>
                  </Alert>
                )}

                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    {wx.hasSavedSession && (
                      <Button
                        variant="outline"
                        size="sm"
                        className="rounded-xl"
                        disabled={wxBusy}
                        onClick={() => void reloginWx()}
                      >
                        <Smartphone className="size-3.5" /> {t('手机唤醒重连', 'Wake-up Reconnect')}
                      </Button>
                    )}
                  </div>
                  <div className="flex items-center gap-2">
                    {(wx.state === 'qr_ready' || wx.state === 'scanned') && (
                      <Button variant="ghost" size="sm" disabled={wxBusy} onClick={() => void cancelQr()}>
                        {t('取消扫码', 'Cancel QR')}
                      </Button>
                    )}
                  </div>
                </div>
              </div>
            )}
          </TabsContent>

          {/* Telegram Login Tab */}
          <TabsContent value="telegram" className="mt-4 flex flex-col gap-4">
            {!tg ? (
              <div className="flex items-center justify-center gap-2 py-8 text-sm text-muted-foreground">
                <Spinner /> {t('正在获取 Telegram 状态…', 'Checking Telegram status…')}
              </div>
            ) : !tg.enabled ? (
              <div className="flex flex-col gap-3 rounded-xl border border-border/80 bg-muted/30 p-4">
                <div className="flex items-center gap-2">
                  <Badge variant="secondary">{t('未启用 Telegram', 'Telegram Disabled')}</Badge>
                  <span className="text-sm font-medium">{t('当前为纯 WebUI / MCP 模式', 'Running in standalone WebUI / MCP mode')}</span>
                </div>
                <p className="text-xs leading-relaxed text-muted-foreground">
                  {t(
                    '未配置 BOT_TOKEN（或 TG_ENABLED=false），微信消息收发、WebUI 和 MCP 均独立运行，不依赖 Telegram。如需同时桥接到 Telegram，可在「连接配置」中填写 BOT_TOKEN（可选配 API_ID / API_HASH）后重启生效。',
                    'BOT_TOKEN is not configured (or TG_ENABLED=false). WeChat messaging, WebUI, and MCP run independently without Telegram. To also bridge to Telegram, fill in BOT_TOKEN (and optionally API_ID / API_HASH) in Connection Settings and restart.',
                  )}
                </p>
                {onOpenSettings && (
                  <div className="flex justify-end">
                    <Button
                      variant="outline"
                      size="sm"
                      onClick={() => {
                        onOpenChange(false)
                        onOpenSettings()
                      }}
                    >
                      {t('前往连接配置', 'Open Connection Settings')}
                    </Button>
                  </div>
                )}
              </div>
            ) : (
              <div className="flex flex-col gap-4">
                {/* Bot Status */}
                <div className="flex flex-col gap-1.5 rounded-xl border border-border/80 bg-muted/30 p-3.5">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-xs font-medium text-muted-foreground">Telegram Bot</span>
                    <Badge variant={tg.botConnected ? 'secondary' : 'outline'}>
                      {tg.botConnected
                        ? t('已连接{user}', 'Connected{user}', {user: tg.botUsername ? ` @${tg.botUsername}` : ''})
                        : t('后台重连中', 'Reconnecting…')}
                    </Badge>
                  </div>
                  {tg.botError && (
                    <p className="text-xs text-destructive">{tg.botError}</p>
                  )}
                </div>

                {/* User MTProto Login */}
                {!tg.mtprotoConfigured ? (
                  <Alert>
                    <AlertDescription className="text-xs">
                      {t(
                        '尚未配置 API_ID / API_HASH，当前仅使用 Bot API 模式。如需自动建群、自动归档等个人号功能，请先在「连接配置」填写 API_ID 与 API_HASH 并重启。',
                        'API_ID / API_HASH are not configured; currently running in Bot API only mode. For userbot features like auto-creating groups and folders, fill in API_ID and API_HASH in Connection Settings and restart.',
                      )}
                    </AlertDescription>
                  </Alert>
                ) : !tg.mtprotoReady ? (
                  <div className="flex items-center gap-2 rounded-xl border border-border/80 bg-muted/30 p-4 text-xs text-muted-foreground">
                    <Spinner /> {t('正在连接 Telegram MTProto 服务器，请稍候…', 'Connecting to Telegram MTProto server…')}
                  </div>
                ) : tg.userAuthorized ? (
                  <div className="flex flex-col gap-3 rounded-xl border border-border/80 bg-muted/40 p-4">
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex items-center gap-2">
                        <CheckCircle2 className="size-4 text-success" />
                        <span className="text-sm font-medium">{t('Telegram 个人号已登录', 'Telegram User Account Signed In')}</span>
                      </div>
                      <Badge variant="secondary">{t('已授权', 'Authorized')}</Badge>
                    </div>
                    {tg.userSummary && (
                      <p className="text-xs text-muted-foreground">{tg.userSummary}</p>
                    )}
                    <div className="flex justify-end gap-2">
                      {!confirmTgLogout ? (
                        <Button
                          variant="destructive"
                          size="sm"
                          disabled={tgBusy}
                          onClick={() => setConfirmTgLogout(true)}
                        >
                          <LogOut className="size-3.5" /> {t('退出个人号', 'Sign Out Userbot')}
                        </Button>
                      ) : (
                        <>
                          <Button variant="ghost" size="sm" disabled={tgBusy} onClick={() => setConfirmTgLogout(false)}>
                            {t('取消', 'Cancel')}
                          </Button>
                          <Button variant="destructive" size="sm" disabled={tgBusy} onClick={() => void logoutTg()}>
                            {tgBusy && <Spinner />} {t('确认退出', 'Confirm Sign Out')}
                          </Button>
                        </>
                      )}
                    </div>
                  </div>
                ) : tg.step === 'awaiting_password' ? (
                  <form onSubmit={verifyTgPassword} className="flex flex-col gap-3 rounded-xl border border-border/80 p-4">
                    <div className="flex flex-col gap-1">
                      <Label htmlFor="tg-2fa">{t('两步验证（2FA）云密码', 'Two-Step Verification (2FA) Password')}</Label>
                      {tg.passwordHint && (
                        <p className="text-xs text-muted-foreground">{t('密码提示：', 'Hint: ')}{tg.passwordHint}</p>
                      )}
                    </div>
                    <Input
                      id="tg-2fa"
                      type="password"
                      value={password}
                      autoFocus
                      placeholder={t('输入 Telegram 云密码', 'Enter Telegram cloud password')}
                      onChange={e => setPassword(e.target.value)}
                    />
                    <div className="flex justify-end gap-2">
                      <Button type="button" variant="ghost" size="sm" disabled={tgBusy} onClick={() => void cancelTg()}>
                        {t('取消', 'Cancel')}
                      </Button>
                      <Button type="submit" size="sm" disabled={tgBusy || !password}>
                        {tgBusy && <Spinner />} {t('确认登录', 'Confirm Login')}
                      </Button>
                    </div>
                  </form>
                ) : tg.step === 'awaiting_code' ? (
                  <form onSubmit={verifyTgCode} className="flex flex-col gap-3 rounded-xl border border-border/80 p-4">
                    <div className="flex flex-col gap-1">
                      <Label htmlFor="tg-code">{t('输入 Telegram 验证码', 'Enter Telegram Verification Code')}</Label>
                      <p className="text-xs text-muted-foreground">
                        {t(
                          '已向 {phone} 发送验证码，请查看 Telegram 客户端或短信。',
                          'Verification code sent to {phone}. Check your Telegram app or SMS.',
                          {phone: phone || t('你的账号', 'your account')},
                        )}
                      </p>
                    </div>
                    <Input
                      id="tg-code"
                      inputMode="numeric"
                      value={code}
                      autoFocus
                      placeholder={t('例如 12345', 'e.g. 12345')}
                      onChange={e => setCode(e.target.value)}
                    />
                    <div className="flex justify-end gap-2">
                      <Button type="button" variant="ghost" size="sm" disabled={tgBusy} onClick={() => void cancelTg()}>
                        {t('重新填写手机号', 'Change Phone Number')}
                      </Button>
                      <Button type="submit" size="sm" disabled={tgBusy || !code.trim()}>
                        {tgBusy && <Spinner />} {t('验证并登录', 'Verify & Sign In')}
                      </Button>
                    </div>
                  </form>
                ) : (
                  <form onSubmit={sendTgCode} className="flex flex-col gap-3 rounded-xl border border-border/80 p-4">
                    <div className="flex flex-col gap-1">
                      <Label htmlFor="tg-phone">{t('登录 Telegram 个人号（可选）', 'Sign In to Telegram User Account (Optional)')}</Label>
                      <p className="text-xs text-muted-foreground">
                        {t(
                          '输入带国际区号的手机号（如 +8613800138000），用于自动建群、话题同步与自动归档。',
                          'Enter your phone number with country code (e.g. +8613800138000) to enable auto group creation, topic sync, and folder archiving.',
                        )}
                      </p>
                    </div>
                    <Input
                      id="tg-phone"
                      type="tel"
                      value={phone}
                      placeholder="+8613800138000"
                      onChange={e => setPhone(e.target.value)}
                    />
                    <div className="flex justify-end">
                      <Button type="submit" size="sm" disabled={tgBusy || !phone.trim()}>
                        {tgBusy && <Spinner />} {t('发送验证码', 'Send Code')}
                      </Button>
                    </div>
                  </form>
                )}

                {tg.message && !tgError && (
                  <p className="text-xs text-muted-foreground">{tg.message}</p>
                )}
                {tgError && (
                  <Alert variant="destructive">
                    <AlertDescription>{tgError}</AlertDescription>
                  </Alert>
                )}
              </div>
            )}
          </TabsContent>
        </Tabs>
      </DialogContent>
    </Dialog>
  )
}

export function AccountConnectCard({
  token,
  onAuthError,
}: {
  token: string
  onAuthError: (error: unknown) => void
}) {
  const {t} = useI18n()
  const [wx, setWx] = useState<WechatAuthStatus | null>(null)
  const [tg, setTg] = useState<TelegramAuthStatus | null>(null)
  const [dialogOpen, setDialogOpen] = useState(false)
  const [dialogTab, setDialogTab] = useState<'wechat' | 'telegram'>('wechat')

  const refresh = useCallback(async () => {
    const [w, tgStatus] = await Promise.all([
      messagesApi.wechatAuthStatus(token).catch(() => null),
      messagesApi.telegramAuthStatus(token).catch(() => null),
    ])
    if (w) setWx(w)
    if (tgStatus) setTg(tgStatus)
  }, [token])

  useEffect(() => {
    void refresh()
  }, [refresh])

  return (
    <div className="flex flex-col gap-3 rounded-xl border border-border/80 bg-muted/25 p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-col gap-0.5">
          <h3 className="text-sm font-medium">{t('账号登录状态', 'Account Connection Status')}</h3>
          <p className="text-xs text-muted-foreground">
            {t(
              '微信和 Telegram 均可直接在此登录；未启用 Telegram 时，WebUI 与 MCP 仍可独立收发微信。',
              'Sign in to WeChat and Telegram directly here; without Telegram, WebUI and MCP still send and receive WeChat messages independently.',
            )}
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            size="sm"
            variant={wx?.online ? 'outline' : 'default'}
            onClick={() => {
              setDialogTab('wechat')
              setDialogOpen(true)
            }}
          >
            <CfWechat className="size-4" />
            {wx?.online ? t('管理微信账号', 'Manage WeChat') : t('扫码登录微信', 'WeChat QR Login')}
          </Button>
          <Button
            size="sm"
            variant="outline"
            onClick={() => {
              setDialogTab('telegram')
              setDialogOpen(true)
            }}
          >
            <CfTelegram className="size-4" />
            {tg?.userAuthorized ? t('管理 Telegram', 'Manage Telegram') : t('登录 Telegram', 'Sign In Telegram')}
          </Button>
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-2 text-xs">
        <Badge variant={wx?.online ? 'secondary' : 'outline'}>
          {t('微信：', 'WeChat: ')}
          {wx
            ? (wx.online ? `${wx.nickname || wx.wxid || t('在线', 'Online')} (${wx.deviceType})` : t('未登录', 'Not signed in'))
            : t('检测中…', 'Checking…')}
        </Badge>
        <Badge variant={tg?.botConnected ? 'secondary' : 'outline'}>
          Telegram: {tg
            ? !tg.enabled
              ? t('未启用（纯 WebUI/MCP）', 'Disabled (WebUI/MCP only)')
              : tg.botConnected
                ? t('Bot 在线{user}', 'Bot Online{user}', {
                    user: tg.userAuthorized ? t(' · 个人号已登录', ' · Userbot signed in') : t(' · 个人号未登录', ' · Userbot signed out'),
                  })
                : t('Bot 重连中', 'Bot reconnecting')
            : t('检测中…', 'Checking…')}
        </Badge>
      </div>
      <AccountConnectDialog
        open={dialogOpen}
        onOpenChange={setDialogOpen}
        initialTab={dialogTab}
        token={token}
        onAuthError={onAuthError}
        onStatusUpdated={() => void refresh()}
      />
    </div>
  )
}
