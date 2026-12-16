import {useCallback, useEffect, useState} from 'react'
import {tr} from './i18n'
import type {ChatMessage, Contact} from './messages-api'

export interface BrowserNotificationPrefs {
  enabled: boolean
  sound: boolean
  notifyWhenActive: boolean
}

export type BrowserNotificationPermission = NotificationPermission | 'unsupported'

export const NOTIFICATION_PREFS_KEY = 'webui-browser-notifications-v1'

export const DEFAULT_NOTIFICATION_PREFS: BrowserNotificationPrefs = {
  enabled: false,
  sound: true,
  notifyWhenActive: false,
}

export function parseNotificationPrefs(raw: string | null): BrowserNotificationPrefs {
  try {
    const parsed = JSON.parse(raw || '{}')
    return {
      enabled: parsed?.enabled === true,
      sound: parsed?.sound !== false,
      notifyWhenActive: parsed?.notifyWhenActive === true,
    }
  } catch {
    return {...DEFAULT_NOTIFICATION_PREFS}
  }
}

export function getBrowserNotificationPermission(): BrowserNotificationPermission {
  if (typeof window === 'undefined' || typeof Notification === 'undefined') return 'unsupported'
  return Notification.permission
}

export function isNotificationEnvironmentSupported(): boolean {
  return typeof window !== 'undefined' && typeof Notification !== 'undefined'
}

export interface ShouldNotifyInput {
  prefs: BrowserNotificationPrefs
  permission: BrowserNotificationPermission
  message: Pick<ChatMessage, 'id' | 'wxId' | 'direction' | 'revokeStatus'>
  activeWxId?: string | null
  tabVisible: boolean
  windowFocused: boolean
  notifiedIds: ReadonlySet<number>
  demo?: boolean
  miniApp?: boolean
}

export function shouldNotifyMessage(input: ShouldNotifyInput): boolean {
  if (input.demo || input.miniApp) return false
  if (!input.prefs.enabled) return false
  if (input.permission !== 'granted') return false
  if (input.message.direction !== 'incoming') return false
  if (input.message.revokeStatus === 'revoked') return false
  if (input.notifiedIds.has(input.message.id)) return false
  const viewingSameChat = input.tabVisible && input.windowFocused && Boolean(input.activeWxId) && input.activeWxId === input.message.wxId
  if (viewingSameChat && !input.prefs.notifyWhenActive) return false
  return true
}

function mediaPreviewLabel(type: string): string {
  switch (type) {
    case 'image': return tr('[图片]', '[Image]')
    case 'emoji': return tr('[表情]', '[Sticker]')
    case 'video': return tr('[视频]', '[Video]')
    case 'video_account':
    case 'video_channel': return tr('[视频号]', '[Channels]')
    case 'voice': return tr('[语音]', '[Voice]')
    case 'audio': return tr('[音频]', '[Audio]')
    case 'file': return tr('[文件]', '[File]')
    case 'link': return tr('[链接]', '[Link]')
    case 'location': return tr('[位置]', '[Location]')
    case 'red_packet': return tr('[红包]', '[Red Packet]')
    case 'transfer': return tr('[转账]', '[Transfer]')
    case 'chat_histroy': return tr('[聊天记录]', '[Chat History]')
    default: return ''
  }
}

export function formatNotificationContent(
  message: Pick<ChatMessage, 'wxId' | 'type' | 'body' | 'senderDisplayName' | 'senderName' | 'senderId' | 'details'>,
  contact?: Pick<Contact, 'wxId' | 'name' | 'kind'>,
): {title: string; body: string; tag: string} {
  const title = (contact?.name || message.senderDisplayName || message.senderName || message.wxId || tr('微信消息', 'WeChat Message')).trim()
  const rawBody = (message.body || '').replace(/\s+/g, ' ').trim()
  const detailTitle = message.details?.title ? String(message.details.title).trim() : ''
  const mediaLabel = mediaPreviewLabel(message.type)
  const preview = rawBody
    || (detailTitle ? `${mediaLabel} ${detailTitle}`.trim() : '')
    || mediaLabel
    || tr('收到一条新消息', 'New message received')
  const senderPrefix = contact?.kind === 'group' && (message.senderDisplayName || message.senderName)
    ? `${message.senderDisplayName || message.senderName}: `
    : ''
  const combined = `${senderPrefix}${preview}`
  const body = combined.length > 120 ? `${combined.slice(0, 119)}…` : combined
  return {title, body, tag: `wx2tg:${message.wxId}`}
}

/** Synthesize a soft, unobtrusive two-tone WeChat-like ping via Web Audio API (no external audio asset needed). */
export function playNotificationChime(): void {
  try {
    const AudioCtx = window.AudioContext || (window as unknown as {webkitAudioContext?: typeof AudioContext}).webkitAudioContext
    if (!AudioCtx) return
    const ctx = new AudioCtx()
    const now = ctx.currentTime
    const notes = [880, 1174.66] // A5 -> D6 soft crisp chime
    notes.forEach((freq, idx) => {
      const osc = ctx.createOscillator()
      const gain = ctx.createGain()
      osc.type = 'sine'
      osc.frequency.setValueAtTime(freq, now + idx * 0.085)
      gain.gain.setValueAtTime(0.0001, now + idx * 0.085)
      gain.gain.exponentialRampToValueAtTime(0.06, now + idx * 0.085 + 0.015)
      gain.gain.exponentialRampToValueAtTime(0.0001, now + idx * 0.085 + 0.19)
      osc.connect(gain)
      gain.connect(ctx.destination)
      osc.start(now + idx * 0.085)
      osc.stop(now + idx * 0.085 + 0.21)
    })
    window.setTimeout(() => {void ctx.close().catch(() => undefined)}, 600)
  } catch {
    // Ignore autoplay restrictions before user interaction.
  }
}

export function useBrowserNotifications() {
  const [prefs, setPrefs] = useState<BrowserNotificationPrefs>(() => {
    try {
      return parseNotificationPrefs(localStorage.getItem(NOTIFICATION_PREFS_KEY))
    } catch {
      return {...DEFAULT_NOTIFICATION_PREFS}
    }
  })
  const [permission, setPermission] = useState<BrowserNotificationPermission>(() => getBrowserNotificationPermission())
  const [feedback, setFeedback] = useState('')

  useEffect(() => {
    const onStorage = (event: StorageEvent) => {
      if (event.key === NOTIFICATION_PREFS_KEY || event.key === null) {
        setPrefs(parseNotificationPrefs(event.newValue))
      }
    }
    const onVisible = () => {
      setPermission(getBrowserNotificationPermission())
    }
    window.addEventListener('storage', onStorage)
    document.addEventListener('visibilitychange', onVisible)
    return () => {
      window.removeEventListener('storage', onStorage)
      document.removeEventListener('visibilitychange', onVisible)
    }
  }, [])

  const savePrefs = useCallback((next: BrowserNotificationPrefs) => {
    setPrefs(next)
    try {
      localStorage.setItem(NOTIFICATION_PREFS_KEY, JSON.stringify(next))
    } catch { /* ignore storage quota errors */ }
  }, [])

  const enable = useCallback(async (): Promise<boolean> => {
    setFeedback('')
    if (!isNotificationEnvironmentSupported()) {
      setPermission('unsupported')
      setFeedback(tr('当前浏览器不支持系统通知，但页签标题未读数与列表红点仍正常工作。', 'System notifications are not supported in this browser, though tab unread counts and badges still work.'))
      return false
    }
    if (!window.isSecureContext) {
      setFeedback(tr('浏览器仅在 HTTPS 或 localhost 下允许系统通知；请通过 HTTPS 入口访问以开启桌面弹窗。', 'Browsers only allow notifications on HTTPS or localhost. Open via HTTPS to enable desktop alerts.'))
      return false
    }
    let current = Notification.permission
    if (current === 'default') {
      try {
        current = await Notification.requestPermission()
      } catch {
        current = Notification.permission
      }
    }
    setPermission(current)
    if (current !== 'granted') {
      savePrefs({...prefs, enabled: false})
      setFeedback(current === 'denied'
        ? tr('通知权限已被浏览器拦截，请在地址栏左侧站点权限中将「通知」设为允许后重试。', 'Notifications are blocked by your browser. Allow Notifications in site permissions and try again.')
        : tr('未授予通知权限，已保持关闭。', 'Notification permission was not granted; kept disabled.'))
      return false
    }
    savePrefs({...prefs, enabled: true})
    return true
  }, [prefs, savePrefs])

  const disable = useCallback(() => {
    setFeedback('')
    savePrefs({...prefs, enabled: false})
  }, [prefs, savePrefs])

  const update = useCallback((patch: Partial<BrowserNotificationPrefs>) => {
    setFeedback('')
    savePrefs({...prefs, ...patch})
  }, [prefs, savePrefs])

  const sendTest = useCallback(async () => {
    const ok = prefs.enabled && permission === 'granted' ? true : await enable()
    if (!ok) return
    try {
      const n = new Notification(tr('wechat2tg · 通知已开启', 'wechat2tg · Notifications enabled'), {
        body: tr('收到新的微信消息时将在此提醒，点击可直接定位到对应会话。', 'New WeChat messages will appear here. Click to jump straight to the chat.'),
        icon: '/icons/icon-192.png',
        tag: 'wx2tg:test',
        silent: !prefs.sound,
      })
      n.onclick = () => {window.focus(); n.close()}
      if (prefs.sound) playNotificationChime()
      setFeedback(tr('已发送测试通知。', 'Test notification sent.'))
    } catch {
      setFeedback(tr('发送测试通知失败，请检查系统或浏览器的勿扰模式。', 'Failed to send test notification. Check system or browser Do Not Disturb settings.'))
    }
  }, [prefs.enabled, prefs.sound, permission, enable])

  return {
    prefs,
    permission,
    supported: isNotificationEnvironmentSupported(),
    secureContext: typeof window !== 'undefined' ? window.isSecureContext : true,
    active: prefs.enabled && permission === 'granted',
    feedback,
    enable,
    disable,
    update,
    sendTest,
  }
}
