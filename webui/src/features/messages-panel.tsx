import {memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type CSSProperties} from 'react'
import {createRequestId} from '@/lib/request-id'
import {BellOff, CheckSquare, Copy, Forward, Info, Layers, PanelLeftClose, PanelLeftOpen, Pin, Plus, Star, Undo2, Upload, UserPlus, X} from 'lucide-react'
import {
  CfAiSparkle as Sparkles,
  CfAlert as AlertCircle,
  CfArrowDown as ArrowDown,
  CfArrowLeft as ArrowLeft,
  CfBrandLogo,
  CfCheck as Check,
  CfContacts as Users,
  CfGlobe as Compass,
  CfLogout as LogOut,
  CfMessages as MessageSquare,
  CfMessagesEmpty,
  CfMessagesOutlined,
  CfQrCode as QrCode,
  CfRefresh as RefreshCw,
  CfReply as Reply,
  CfSearch as Search,
  CfSettings as Settings,
  CfTelegram as Send,
  CfWechat,
} from '@/components/campfire-icons'
import {ThemeToggle} from '@/components/theme-toggle'
import {AccountConnectDialog} from './account-connect-dialog'
import {NotificationSettingsDialog} from './notification-settings'
import {ChatInfoDialog, CreateGroupDialog} from './chat-management-dialogs'
import {ChatInfoDrawer} from './chat-info-drawer'
import {ForwardMessagesDialog} from './forward-messages-dialog'
import {UserProfilePopover, type AvatarProfileTarget} from './user-profile-popover'
import {SolitaireJoinPopover, isSolitaireMessage, type SolitaireJoinTarget} from './solitaire-join-popover'
import {InfiniteScrollSentinel} from '@/components/ui/infinite-scroll-sentinel'
import {
  ContactContextMenu,
  ContactDangerConfirmDialog,
  ContactRenameDialog,
  blacklistKindForContact,
  type ContactContextMenuState,
} from './contact-context-menu'
import {CommandPalette} from './command-palette'
import {ThemePaletteDialog} from './theme-palette'
import {MomentsPanel} from './moments-dialog'
import type {ThemeSystem} from '@/lib/theme-system'
import {
  formatNotificationContent,
  playNotificationChime,
  shouldNotifyMessage,
  type useBrowserNotifications,
} from '@/lib/browser-notifications'
import {ApiError} from '@/lib/api'
import {messagesApi, mergeMessages, messageError, splitConversationPreview, type Contact, type ChatMessage, type MessageStatus, type MessageUpdates, type ContactCategory, type ContactCounts, type PendingFriendRequest} from '@/lib/messages-api'
import {cn} from '@/lib/utils'
import {fillMessageGap} from '@/lib/message-history'
import {findLoadedMessage, revealMessage, type MessageLocation} from '@/lib/message-location'
import {createMessageEventHub, createRefreshQueue, startMessageEvents, type MessageEventHub, type MessageConnectionState} from '@/lib/message-events'
import {Button} from '@/components/ui/button'
import {Dialog, DialogContent, DialogHeader, DialogTitle, DialogDescription, DialogTrigger} from '@/components/ui/dialog'
import {Input} from '@/components/ui/input'
import {Badge} from '@/components/ui/badge'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Spinner} from '@/components/ui/spinner'
import {Tabs, TabsList, TabsTrigger} from '@/components/ui/tabs'
import {Empty, EmptyHeader, EmptyTitle, EmptyDescription} from '@/components/ui/empty'
import {MessageGroup} from '@/components/ui/message'
import {groupChatMessages} from '@/lib/message-groups'
import {ChatMessageCard} from './chat-message-card'
import {CampfireSearch} from './campfire-search'
import {Marker, MarkerContent} from '@/components/ui/marker'
import {MessageScrollerProvider, MessageScroller, MessageScrollerViewport, MessageScrollerContent, MessageScrollerItem, MessageScrollerButton, useMessageScroller} from '@/components/ui/message-scroller'
import {ContactAvatar, MessageBody, MessageQuoteChip, isFramelessMessage, isInlineTimestampMessage, useRefreshAvatars} from './message-content'
import {formatClock, formatConversationTime, formatMessageDay} from '@/lib/wechat-time'
import {MessageComposer, type ComposerDraft} from './message-composer'
import {ContactDirectory,LetterContacts} from './contact-directory'
import {OfficialAccountMenu} from './official-account-menu'
import {DEFAULT_CHAT_PREFERENCES, isContactVisible, isOfficialOrServiceContact, type ChatPreferences} from '@/lib/chat-preferences'
import {copyTextToClipboard, type ContextMenuContributor, type ContextMenuItemSpec} from '@/lib/context-menu'
import {appConfirm} from '@/lib/app-feedback'
import {usePresence} from '@/lib/motion'
import {loadTelegramSDK} from '@/lib/telegram-mini-app'
import {tr, useI18n} from '@/lib/i18n'

const OPTIMISTIC_ID_BASE = 9_000_000_000_000
const CONTACTS_SWR_KEY = 'webui-contacts-swr-v1'
const PINNED_CHATS_KEY = 'webui-pinned-chats-v1'

function readPinnedChats(): string[] {
  try {
    const raw = localStorage.getItem(PINNED_CHATS_KEY)
    if (!raw) return []
    const parsed = JSON.parse(raw)
    return Array.isArray(parsed) ? parsed.filter((v): v is string => typeof v === 'string' && Boolean(v)) : []
  } catch {
    return []
  }
}

function writePinnedChats(wxIds: string[]) {
  try {
    localStorage.setItem(PINNED_CHATS_KEY, JSON.stringify(wxIds))
  } catch {
    // Ignore storage quota errors.
  }
}

function readCachedContacts(): Contact[] {
  try {
    const raw = sessionStorage.getItem(CONTACTS_SWR_KEY)
    if (!raw) return []
    const parsed = JSON.parse(raw)
    return Array.isArray(parsed) ? (parsed as Contact[]) : []
  } catch {
    return []
  }
}

function writeCachedContacts(contacts: Contact[]) {
  try {
    sessionStorage.setItem(CONTACTS_SWR_KEY, JSON.stringify(contacts.slice(0, 60)))
  } catch {
    // Ignore storage quota errors.
  }
}

function clearCachedContacts() {
  try {
    sessionStorage.removeItem(CONTACTS_SWR_KEY)
  } catch {
    // Ignore storage errors.
  }
}

const StableMessageComposer = memo(MessageComposer, (prev, next) =>
  prev.token === next.token
  && prev.contact.wxId === next.contact.wxId
  && prev.contact.kind === next.contact.kind
  && prev.online === next.online
  && prev.offlineReason === next.offlineReason
  && prev.quote === next.quote
  && prev.draft === next.draft
  && prev.droppedBatch === next.droppedBatch
  && prev.focusAiRequest === next.focusAiRequest
  && prev.onClearQuote === next.onClearQuote
  && prev.onSending === next.onSending
  && prev.onSent === next.onSent
  && prev.onSendFailed === next.onSendFailed
  && prev.onAuthError === next.onAuthError
  && prev.onOpenSettings === next.onOpenSettings
  && prev.onContactRenamed === next.onContactRenamed
  && prev.composerStyle === next.composerStyle,
)
const sendLabelPairs: Record<string, [string, string]> = {
  received: ['已接收', 'Received'],
  sending: ['发送中', 'Sending'],
  submitted: ['已提交微信', 'Submitted'],
  unknown: ['结果未知', 'Unknown'],
  failed: ['发送失败', 'Failed'],
}
const syncLabelPairs: Record<string, [string, string]> = {
  queued: ['已排队', 'Queued'],
  pending: ['待同步', 'Pending'],
  syncing: ['同步中', 'Syncing'],
  synced: ['已同步', 'Synced'],
  failed: ['同步失败', 'Sync failed'],
  unknown: ['同步未知', 'Sync unknown'],
  unverified: ['待核实', 'Unverified'],
  excluded: ['不参与同步', 'Excluded'],
}
const revokeLabelPairs: Record<string, [string, string]> = {
  revoking: ['撤回中', 'Recalling'],
  revoked: ['已撤回', 'Recalled'],
  failed: ['撤回失败', 'Recall failed'],
  unknown: ['撤回结果未知', 'Recall unknown'],
}
const labelOf = (table: Record<string, [string, string]>, key: string) => {
  const pair = table[key]
  return pair ? tr(pair[0], pair[1]) : undefined
}
const time = formatClock

function Placeholder({title, detail}: {title: string; detail?: string}) {
  return (
    <Empty>
      <EmptyHeader>
        <CfMessagesEmpty className="size-16 text-foreground/20" />
        <EmptyTitle className="text-foreground/90">{title}</EmptyTitle>
        {detail && <EmptyDescription>{detail}</EmptyDescription>}
      </EmptyHeader>
    </Empty>
  )
}

function connectionLabel(state: MessageConnectionState): string {
  switch (state) {
    case 'connected': return tr('实时连接', 'Connected')
    case 'connecting': return tr('连接中', 'Connecting')
    case 'reconnecting': return tr('重连中', 'Reconnecting')
    case 'disconnected': return tr('连接已断开', 'Disconnected')
  }
}
function ConnectionBadge({state, className}: {state: MessageConnectionState; className?: string}) {
  useI18n()
  const label = connectionLabel(state)
  const tone = state === 'connected' ? 'bg-success' : state === 'disconnected' ? 'bg-destructive' : 'bg-warning'
  return <span role="status" className={cn('inline-block size-2.5 rounded-full', tone, className)} aria-label={label} title={label} />
}

function MessageActions({open = false, onClose, children}:{open?: boolean; onClose?: () => void; children:ReactNode}) {
  return (
    <div
      className="message-actions"
      data-open={open ? 'true' : undefined}
      onClick={() => onClose?.()}
      onKeyDown={event => {if (event.key === 'Escape') onClose?.()}}
    >
      <div className="message-actions-content">{children}</div>
    </div>
  )
}

function ConnectionDetails({state, status, onOpenAccount}: {state: MessageConnectionState; status: MessageStatus; onOpenAccount?: (tab: 'wechat' | 'telegram') => void}) {
  const {t} = useI18n()
  const tgEnabled = status.telegramEnabled !== false
  const healthy = state === 'connected' && status.wechatOnline && (!tgEnabled || Boolean(status.telegramOnline))
  const polling = status.telegramPolling
  const pollingLabel = polling && ({
    starting: t('等待首次轮询成功', 'Waiting for first poll'),
    healthy: t('更新拉取正常', 'Polling healthy'),
    retrying: t('轮询失败，正在重试', 'Poll failed, retrying'),
    stalled: t('轮询进度停滞', 'Polling stalled'),
    stopped: t('轮询已停止', 'Polling stopped'),
    reconnecting: t('后台重连中', 'Reconnecting'),
  } as Record<string, string>)[polling.state as string]
  const stamp = (value:number|null)=>value === null ? t('暂无', 'None') : new Date(value).toLocaleString()
  const dotTone = status.demo ? 'bg-info' : healthy ? 'bg-success' : state === 'connected' ? 'bg-warning' : 'bg-destructive'
  return <Dialog><DialogTrigger asChild>
    <Button variant="ghost" size="icon" className="size-8 rounded-xl" aria-label={t('连接状态', 'Connection status')} title={status.demo?t('演示连接（未连接真实账号）', 'Demo mode (not connected to real accounts)'):healthy?t('实时连接', 'Connected'):state==='connected'?(tgEnabled && polling && !polling.healthy?`Telegram: ${pollingLabel}`:t('服务离线', 'Service offline')):connectionLabel(state)}>
      <span aria-hidden="true" className={cn('size-2.5 rounded-full', dotTone)} />
    </Button>
  </DialogTrigger><DialogContent>
    <DialogHeader><DialogTitle>{t('连接状态', 'Connection Status')}</DialogTitle><DialogDescription>{status.demo?t('本地演示数据，没有连接微信或 Telegram。', 'Local demo data; not connected to WeChat or Telegram.'):tgEnabled?t('浏览器实时连接与 Telegram 更新轮询分别检测；微信与 Telegram 均可直接在 WebUI 登录管理。', 'Browser SSE and Telegram polling are monitored independently. Sign in to both WeChat and Telegram right here.'):t('当前处于纯 WebUI / MCP 模式（未启用 Telegram 桥接），可独立收发微信。', 'Running in standalone WebUI / MCP mode (Telegram bridge disabled).')}</DialogDescription></DialogHeader>
    <div className="flex flex-wrap gap-2"><ConnectionBadge state={state} />
      <Badge variant={status.wechatOnline ? 'secondary' : 'outline'}>{status.demo ? t('模拟微信连接', 'Demo WeChat') : status.wechatOnline ? t('微信在线', 'WeChat Online') : t('微信离线', 'WeChat Offline')}</Badge>
      {tgEnabled
        ? <Badge variant={status.telegramOnline ? 'secondary' : 'outline'}>{status.demo ? t('模拟 Telegram 连接', 'Demo Telegram') : status.telegramOnline ? t('Telegram 在线', 'Telegram Online') : t('Telegram 离线', 'Telegram Offline')}</Badge>
        : <Badge variant="secondary">{t('独立模式（未启用 Telegram）', 'Standalone (No Telegram)')}</Badge>}
    </div>
    {!status.demo && onOpenAccount && (
      <div className="flex flex-wrap gap-2 pt-1">
        <Button size="sm" variant={status.wechatOnline ? 'outline' : 'default'} onClick={() => onOpenAccount('wechat')}>
          <CfWechat className="size-4" /> {status.wechatOnline ? t('管理微信账号', 'Manage WeChat') : t('扫码登录微信', 'WeChat QR Sign In')}
        </Button>
        <Button size="sm" variant="outline" onClick={() => onOpenAccount('telegram')}>
          <Send className="size-3.5" /> {t('管理 / 登录 Telegram', 'Manage Telegram')}
        </Button>
      </div>
    )}
    {polling && <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 text-sm" aria-label={t('Telegram 轮询详情', 'Telegram polling details')}>
      <dt className="text-muted-foreground">{t('轮询状态', 'Polling status')}</dt><dd>{pollingLabel}{polling.inFlight?t(' · 请求进行中', ' · In flight'):''}</dd>
      <dt className="text-muted-foreground">{t('最近成功拉取', 'Last success')}</dt><dd>{polling.lastSuccessAt === null?t('尚未成功拉取更新', 'No successful poll yet'):stamp(polling.lastSuccessAt)}</dd>
      <dt className="text-muted-foreground">{t('最近请求开始', 'Last attempt')}</dt><dd>{stamp(polling.lastAttemptAt)}</dd>
      <dt className="text-muted-foreground">{t('最近失败', 'Last failure')}</dt><dd>{stamp(polling.lastFailureAt)}{polling.lastError?` · ${polling.lastError}`:''}</dd>
      <dt className="text-muted-foreground">{t('连续失败', 'Consecutive failures')}</dt><dd>{t('{n} 次', '{n}', {n: polling.consecutiveFailures})}</dd>
      <dt className="text-muted-foreground">{t('最近请求耗时', 'Last duration')}</dt><dd>{polling.lastDurationMs === null?t('暂无', 'None'):t('{sec} 秒', '{sec}s', {sec: (polling.lastDurationMs/1000).toFixed(1)})}</dd>
      <dt className="text-muted-foreground">{t('请求截止时间', 'Timeout')}</dt><dd>{t('{sec} 秒，仅 getUpdates；文件上传不受影响。', '{sec}s (getUpdates only; file uploads unaffected).', {sec: polling.requestTimeoutMs/1000})}</dd>
    </dl>}
  </DialogContent></Dialog>
}

function JumpToMessage({location, viewport}: {location: MessageLocation | null; viewport: {current: HTMLDivElement | null}}) {
  const {scrollToMessage} = useMessageScroller()
  useEffect(() => {
    if (location && viewport.current) return revealMessage(location, viewport.current, scrollToMessage)
  }, [location, viewport, scrollToMessage])
  return null
}

/** Preserves the visible message anchor synchronously before paint when older
 * messages are prepended, without touching scrollTop if native overflow-anchor
 * already kept the anchor pixel-locked. */
function GroupReadingPosition({capture, rows}: {capture: {current: () => void}; rows: ChatMessage[]}) {
  const {capturePrependAnchor, restorePrependAnchor} = useMessageScroller()
  useLayoutEffect(() => {
    capture.current = capturePrependAnchor
    return () => {capture.current = () => {}}
  }, [capture, capturePrependAnchor])
  useLayoutEffect(() => {
    restorePrependAnchor()
  }, [rows, restorePrependAnchor])
  return null
}

/** Smoothly scrolls to bottom when the user explicitly sends a new message. */
function ScrollOnSend({seq}: {seq: number}) {
  const {scrollToEnd} = useMessageScroller()
  const prev = useRef(seq)
  useEffect(() => {
    if (seq !== prev.current) {
      prev.current = seq
      scrollToEnd({behavior: 'smooth'})
    }
  }, [seq, scrollToEnd])
  return null
}

/** Wraps a chat message avatar so either single click/tap OR long-press opens the user's profile card. */
function AvatarPressTrigger({
  label,
  disabled,
  onTrigger,
  children,
}: {
  label: string
  disabled?: boolean
  onTrigger: (rect: DOMRect) => void
  children: ReactNode
}) {
  const timerRef = useRef<number | null>(null)
  const longPressedRef = useRef(false)
  const startRef = useRef<{x: number; y: number} | null>(null)

  const clearTimer = () => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current)
      timerRef.current = null
    }
    startRef.current = null
  }

  useEffect(() => clearTimer, [])

  if (disabled) return <>{children}</>

  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      onPointerDown={event => {
        if (event.button !== 0 && event.pointerType === 'mouse') return
        clearTimer()
        longPressedRef.current = false
        startRef.current = {x: event.clientX, y: event.clientY}
        const host = event.currentTarget
        timerRef.current = window.setTimeout(() => {
          timerRef.current = null
          longPressedRef.current = true
          onTrigger(host.getBoundingClientRect())
        }, 420)
      }}
      onPointerMove={event => {
        if (!startRef.current) return
        if (Math.hypot(event.clientX - startRef.current.x, event.clientY - startRef.current.y) > 8) {
          clearTimer()
        }
      }}
      onPointerUp={clearTimer}
      onPointerCancel={clearTimer}
      onPointerLeave={clearTimer}
      onClick={event => {
        if (longPressedRef.current) {
          longPressedRef.current = false
          event.preventDefault()
          event.stopPropagation()
          return
        }
        onTrigger(event.currentTarget.getBoundingClientRect())
      }}
      className="block cursor-pointer rounded-full transition-transform duration-150 ease-out hover:scale-105 active:scale-95 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
    >
      {children}
    </button>
  )
}

function Conversation({token, contact, knownContacts, online, telegramEnabled, demo, draft, events, connection, onBack, onAuthError, onRenamed, onRemoved, findContactByWxId, onSelectContact, focused, onFocus, drawerOpen, onToggleDrawer, onOpenSettings, controls, networkOnline, visible, headerStyle = 'floating', messageLayout = 'split', timestampStyle = 'inline', composerStyle = 'floating'}: {
  token: string; contact: Contact; knownContacts: Contact[]; online: boolean; telegramEnabled: boolean; demo?: boolean; draft: ComposerDraft; events: MessageEventHub; connection: MessageConnectionState; onBack: () => void; onAuthError: (error: unknown) => void; onRenamed?: (wxId: string, newName: string) => void; onRemoved?: (wxId: string) => void; findContactByWxId?: (wxId: string) => Contact | undefined; onSelectContact?: (contact: Contact) => void; focused:boolean;onFocus:()=>void;drawerOpen:boolean;onToggleDrawer:()=>void;onOpenSettings?:()=>void;controls?:ReactNode;networkOnline:boolean;visible:boolean;headerStyle?:'floating'|'bar'|'minimal';messageLayout?:'split'|'stream';timestampStyle?:'inline'|'outside'|'hover';composerStyle?:'floating'|'bar'|'panel'|'card'
}) {
  const {t} = useI18n()
  const [query, setQuery] = useState('')
  const [showSearch, setShowSearch] = useState(false)
  const [rows, setRows] = useState<ChatMessage[]>([])
  const [hasMore, setHasMore] = useState(false)
  const [before, setBefore] = useState(0)
  const [loading, setLoading] = useState(true)
  const [moreBusy, setMoreBusy] = useState(false)
  const [sendScrollSeq, setSendScrollSeq] = useState(0)
  const [error, setError] = useState('')
  const [quote, setQuote] = useState<ChatMessage | null>(draft.quote || null)
  useEffect(() => {draft.quote = quote}, [draft, quote])
  const [selectMode, setSelectMode] = useState(false)
  const [selectedIds, setSelectedIds] = useState<Set<number>>(() => new Set())
  const [forwardDialog, setForwardDialog] = useState<{messages: ChatMessage[]; mode: 'single' | 'merged'} | null>(null)
  useEffect(() => {
    setSelectMode(false)
    setSelectedIds(new Set())
    setForwardDialog(null)
  }, [contact.wxId])
  useEffect(() => {
    if (!selectMode || forwardDialog) return
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        setSelectMode(false)
        setSelectedIds(new Set())
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [selectMode, forwardDialog])
  const toggleSelectMessage = useCallback((id: number) => {
    setSelectedIds(prev => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else if (next.size < 50) next.add(id)
      return next
    })
  }, [])
  const enterSelectMode = useCallback((initialId: number) => {
    setSelectMode(true)
    setSelectedIds(new Set([initialId]))
    setActiveActionsRowId(null)
  }, [])
  const selectedMessages = useMemo(
    () => rows.filter(r => selectedIds.has(r.id) && r.revokeStatus !== 'revoked' && r.id > 0 && r.id < OPTIMISTIC_ID_BASE),
    [rows, selectedIds],
  )
  const [profileTarget, setProfileTarget] = useState<AvatarProfileTarget | null>(null)
  const [solitaireTarget, setSolitaireTarget] = useState<SolitaireJoinTarget | null>(null)
  const [mentionRequest, setMentionRequest] = useState<{id: number; member: {wxId: string; name: string; displayName: string}} | null>(null)
  const mentionSeqRef = useRef(0)
  const openAvatarProfile = useCallback((info: Omit<AvatarProfileTarget, 'rect'>, rect: DOMRect) => {
    if (!info.wxId) return
    setProfileTarget(prev =>
      prev && prev.wxId === info.wxId && Math.abs(prev.rect.top - rect.top) < 8
        ? null
        : {
            ...info,
            rect: {
              left: rect.left,
              top: rect.top,
              right: rect.right,
              bottom: rect.bottom,
              width: rect.width,
              height: rect.height,
            },
          },
    )
  }, [])
  const handleMentionFromProfile = useCallback((wxId: string, name: string) => {
    mentionSeqRef.current += 1
    setMentionRequest({id: mentionSeqRef.current, member: {wxId, name, displayName: name}})
  }, [])
  const [located, setLocated] = useState(false)
  const [location, setLocation] = useState<MessageLocation | null>(null)
  const [reload, setReload] = useState(0)
  const [busyIds, setBusyIds] = useState<Set<number>>(new Set())
  const [savedStickerIds, setSavedStickerIds] = useState<Set<number>>(new Set())
  const [savingStickerIds, setSavingStickerIds] = useState<Set<number>>(new Set())
  const [now, setNow] = useState(Date.now())
  const clockOffset = useRef(0)
  const generation = useRef(0)
  const contextGeneration = useRef(0)
  const liveRows = useRef<ChatMessage[]>([])
  const actionIds = useRef(new Set<number>())
  const revokeRequests = useRef(new Map<number, string>())
  const locating = useRef(false)
  const locatePending = useRef(false)
  const mounted = useRef(true)
  const requests = useRef<AbortController | null>(null)
  const refreshHistory = useRef(() => {})
  const messageViewport = useRef<HTMLDivElement|null>(null)
  const captureReadingPosition = useRef<()=>void>(()=>{})
  useEffect(() => {mounted.current = true; return () => {mounted.current = false}}, [])
  useEffect(() => {
    if (!visible) return
    const currentNow = Date.now()
    let nextExpiry = Infinity
    for (const row of rows) {
      if (row.canRevoke && row.revokeDeadline) {
        const remaining = row.revokeDeadline * 1000 - (currentNow + clockOffset.current)
        if (remaining > 0 && remaining < nextExpiry) nextExpiry = remaining
      }
    }
    if (!Number.isFinite(nextExpiry)) return
    const id = window.setTimeout(() => setNow(Date.now()), Math.min(nextExpiry + 100, 2_147_483_647))
    return () => window.clearTimeout(id)
  }, [rows, visible, now])

  const updateRows = useCallback((update: (current: ChatMessage[]) => ChatMessage[]) => {
    liveRows.current = update(liveRows.current)
    setRows(liveRows.current)
  }, [])

  const knownRowIds = useRef(new Set<number>())
  const animatedRowIds = useRef(new Set<number>())
  const historyHydrated = useRef(false)

  const applyPage = useCallback((page: MessageUpdates, replace: boolean, baseline: ChatMessage[], animateNew = false) => {
    clockOffset.current = page.serverTime * 1000 - Date.now()
    if (animateNew && historyHydrated.current) {
      page.messages.forEach(row => {
        if (!knownRowIds.current.has(row.id)) {
          animatedRowIds.current.add(row.id)
        }
      })
    }
    page.messages.forEach(row => knownRowIds.current.add(row.id))
    // A GET started before a send/action must not roll its result back (also preserve optimistic sending rows).
    const snapshot = new Map(baseline.map(row => [row.id, row]))
    updateRows(current => {
      const protectedRows = current.filter(row => row.id >= OPTIMISTIC_ID_BASE || snapshot.get(row.id) !== row || actionIds.current.has(row.id))
      const protectedIds = new Set(protectedRows.map(row => row.id))
      return mergeMessages(replace ? protectedRows : current, page.messages.filter(row => !protectedIds.has(row.id)))
    })
  }, [updateRows])

  useEffect(() => {
    const controller = new AbortController()
    requests.current = controller
    const currentGeneration = ++generation.current
    contextGeneration.current++
    knownRowIds.current.clear()
    animatedRowIds.current.clear()
    historyHydrated.current = false
    updateRows(() => [])
    setLoading(true); setError(''); setLocated(false); setLocation(null); setBefore(0); setHasMore(false); setMoreBusy(false)
    locating.current = false; locatePending.current = false
    let initial = true, all = false
    const ids = new Set<number>()
    const valid = (context: number) => !controller.signal.aborted && generation.current === currentGeneration && contextGeneration.current === context
    const queue = createRefreshQueue(async () => {
      // locate() schedules a catch-up after its context has arrived.
      if (locatePending.current) return
      const context = contextGeneration.current
      const baseline = liveRows.current
      const loaded = new Set(baseline.map(row => row.id))
      const refreshAll = all
      const selected = [...new Set([...(all ? loaded : []), ...ids])]
      all = false; ids.clear()
      if (initial) {
        const page = await messagesApi.history(token, contact.wxId, query, 0, controller.signal)
        if (!valid(context)) return
        initial = false
        applyPage(page, true, baseline, false); historyHydrated.current = true; setBefore(page.before); setHasMore(page.hasMore); setLoading(false); setError('')
        return
      }
      let update: MessageUpdates = {messages: [], serverTime: (Date.now() + clockOffset.current) / 1000}
      if (!locating.current) {
        const latest = await messagesApi.history(token, contact.wxId, query, 0, controller.signal)
        if (!valid(context)) return
        update = await fillMessageGap(latest, refreshAll && baseline.length ? [baseline[0]] : baseline, before => messagesApi.history(token, contact.wxId, query, before, controller.signal))
        if (!valid(context)) return
        if (!baseline.length) {setBefore(latest.before); setHasMore(latest.hasMore)}
      }
      const removed = new Set<number>()
      for (let start = 0; start < selected.length; start += 100) {
        const requested = selected.slice(start, start + 100)
        const page = await messagesApi.updates(token, contact.wxId, requested, controller.signal, locating.current ? '' : query)
        if (!valid(context)) return
        const returned = new Set(page.messages.map(row => row.id))
        requested.forEach(id => {if (!returned.has(id)) removed.add(id)})
        const visible = page.messages.filter(row => loaded.has(row.id) || !baseline.length || (row.timestamp >= baseline[0].timestamp && (!locating.current || row.timestamp <= baseline[baseline.length - 1].timestamp)))
        update = {messages: mergeMessages(update.messages, visible), serverTime: page.serverTime}
      }
      if (valid(context)) {
        applyPage({...update, messages: update.messages.filter(row => !removed.has(row.id))}, false, baseline, true)
        if (removed.size) {
          const original = new Map(baseline.map(row => [row.id, row]))
          updateRows(current => current.filter(row => !removed.has(row.id) || row !== original.get(row.id) || actionIds.current.has(row.id)))
        }
        setError('')
      }
    }, e => {if (!controller.signal.aborted) {all = true; setError(messageError(e)); setLoading(false); onAuthError(e)}})
    const catchUp = () => {all = true; queue.schedule()}
    refreshHistory.current = catchUp
    const unsubscribe = events.subscribe(event => {
      if (event.event === 'ready') {catchUp(); return}
      const change = event.data
      if (change.type !== 'messages' || (change.wxId && change.wxId !== contact.wxId)) return
      if (!change.ids?.length) all = true
      else {
        change.ids.forEach(id => ids.add(id))
        if (ids.size > 1000) {ids.clear(); all = true}
      }
      queue.schedule()
    })
    const timer = window.setTimeout(queue.flush, query ? 250 : 0)
    return () => {controller.abort(); queue.dispose(); unsubscribe(); window.clearTimeout(timer); generation.current++; refreshHistory.current = () => {}}
  }, [token, contact.wxId, query, reload, applyPage, updateRows, onAuthError, events])

  const more = async () => {
    if (moreBusy || !hasMore || locatePending.current) return
    const currentGeneration = generation.current
    const currentContext = contextGeneration.current
    const baseline = liveRows.current
    const signal = requests.current?.signal
    setMoreBusy(true); setError('')
    try {
      const page = await messagesApi.history(token, contact.wxId, located ? '' : query, before, signal)
      if (!mounted.current || signal?.aborted || generation.current !== currentGeneration || contextGeneration.current !== currentContext) return
      captureReadingPosition.current()
      applyPage(page, false, baseline); setBefore(page.before); setHasMore(page.hasMore)
    } catch (e) {if (!signal?.aborted && generation.current === currentGeneration && contextGeneration.current === currentContext) {setError(messageError(e)); onAuthError(e)}}
    finally {if (mounted.current && generation.current === currentGeneration) setMoreBusy(false)}
  }

  const locateImpl = useRef<(target: {id?: number; remoteId?: string}) => Promise<void>>(async () => {})
  locateImpl.current = async (target: {id?: number; remoteId?: string}) => {
    if (locatePending.current) return
    const currentGeneration = generation.current
    const currentContext = ++contextGeneration.current
    const baseline = liveRows.current
    const signal = requests.current?.signal
    locating.current = true; locatePending.current = true; setError('')
    const loaded = findLoadedMessage(baseline, target)
    if (loaded) {
      setLocated(true); setLocation({id: loaded.id}); locatePending.current = false
      refreshHistory.current()
      return
    }
    try {
      const page = await messagesApi.locate(token, contact.wxId, target, signal)
      if (!mounted.current || signal?.aborted || generation.current !== currentGeneration || contextGeneration.current !== currentContext) return
      applyPage(page, true, baseline); setBefore(page.before); setHasMore(page.hasMore); setLocated(true); setLocation({id: page.targetId})
      locatePending.current = false; refreshHistory.current()
    } catch (e) {if (!signal?.aborted && mounted.current && generation.current === currentGeneration && contextGeneration.current === currentContext) {locating.current = located; locatePending.current = false; setError(messageError(e)); onAuthError(e); refreshHistory.current()}}
  }
  const locate = useCallback((target: {id?: number; remoteId?: string}) => {
    void locateImpl.current(target)
  }, [])

  const saveStickerFromMessage = useCallback(async (row: ChatMessage) => {
    if (savingStickerIds.has(row.id)) return
    setSavingStickerIds(prev => new Set(prev).add(row.id))
    setError('')
    try {
      await messagesApi.saveStickerFromMessage(token, row.id)
      if (mounted.current) {
        setSavedStickerIds(prev => new Set(prev).add(row.id))
      }
    } catch (e) {
      if (mounted.current) setError(messageError(e))
      onAuthError(e)
    } finally {
      if (mounted.current) {
        setSavingStickerIds(prev => {
          const next = new Set(prev)
          next.delete(row.id)
          return next
        })
      }
    }
  }, [token, savingStickerIds, onAuthError])

  const action = async (row: ChatMessage, kind: 'sync' | 'revoke' | 'resend') => {
    if (actionIds.current.has(row.id)) return
    const uncertain = ['unknown', 'unverified'].includes(row.revokeStatus === 'revoked' ? (row.revokeTelegramStatus || 'none') : row.telegramStatus)
    const uncertainRecall = row.revokeStatus === 'unknown'
    if (kind === 'revoke') {
      const ok = await appConfirm({
        title: t('撤回消息', 'Recall Message'),
        description: uncertainRecall
          ? t('上次撤回结果未知，确认再次尝试撤回？', 'Previous recall result is unknown. Retry recall anyway?')
          : t('撤回这条微信消息？', 'Recall this WeChat message?'),
        confirmText: t('确认撤回', 'Recall'),
        variant: 'destructive',
      })
      if (!ok) return
    }
    if (kind === 'sync' && uncertain) {
      const ok = await appConfirm({
        title: t('重新同步消息', 'Retry Sync'),
        description: t('上次同步结果未知，重试可能产生重复消息，是否继续？', 'Previous sync status is unknown; retrying may duplicate messages. Continue?'),
        confirmText: t('继续同步', 'Continue'),
      })
      if (!ok) return
    }
    actionIds.current.add(row.id); setBusyIds(new Set(actionIds.current)); setError('')
    try {
      if (kind === 'resend') {
        const nextRow = await messagesApi.send(token, {
          wxId: contact.wxId,
          body: row.body,
          requestId: createRequestId(),
          ...(row.details?.replyTo?.id ? {replyToId: row.details.replyTo.id} : {}),
        })
        if (mounted.current) {
          updateRows(current => mergeMessages(current.filter(item => item.id !== row.id), [nextRow]))
        }
      } else if (kind === 'revoke') {
        const requestId = revokeRequests.current.get(row.id) || createRequestId()
        revokeRequests.current.set(row.id, requestId)
        const result = await messagesApi.revoke(token, row.id, requestId, uncertainRecall)
        if (result.revokeStatus !== 'revoking') revokeRequests.current.delete(row.id)
        if (mounted.current) {
          updateRows(current => current.map(item => item.id === row.id ? {...item, ...result, canRevoke: !['revoked', 'revoking'].includes(result.revokeStatus) && item.canRevoke} : item))
          if (result.revokeStatus === 'unknown') setError(messageError(new ApiError('revokeUncertain', 'revokeUncertain', 200)))
          else if (result.revokeStatus === 'failed') setError(messageError(new ApiError('revokeRejected', 'revokeRejected', 200)))
        }
      } else {
        const result = await messagesApi.sync(token, row.id, uncertain)
        if (mounted.current) updateRows(current => current.map(item => item.id === row.id ? {...item, ...result} : item))
      }
    } catch (e) {if (mounted.current) {setError(messageError(e)); onAuthError(e)}}
    finally {
      actionIds.current.delete(row.id)
      if (mounted.current) {
        setBusyIds(new Set(actionIds.current))
        events.emit({event: 'change', data: {type: 'messages', wxId: contact.wxId, ids: [row.id]}})
      }
    }
  }

  const queryRef = useRef(query)
  queryRef.current = query
  const sending = useCallback((row: ChatMessage) => {
    if (!mounted.current || queryRef.current || locating.current) return
    const lastTs = liveRows.current.length ? liveRows.current[liveRows.current.length - 1].timestamp : 0
    const nextRow: ChatMessage = row.timestamp < lastTs ? {...row, timestamp: lastTs} : row
    animatedRowIds.current.add(nextRow.id)
    knownRowIds.current.add(nextRow.id)
    updateRows(current => mergeMessages(current, [nextRow]))
    setSendScrollSeq(seq => seq + 1)
  }, [updateRows])
  const sendFailed = useCallback((tempId: number) => {
    animatedRowIds.current.delete(tempId)
    knownRowIds.current.delete(tempId)
    if (!mounted.current) return
    updateRows(current => current.filter(item => item.id !== tempId))
  }, [updateRows])
  const sent = useCallback((row: ChatMessage, replacedTempId?: number) => {
    if (!knownRowIds.current.has(row.id)) {
      // Skip replay animation when seamlessly swapping an already-shown optimistic row.
      if (replacedTempId === undefined) animatedRowIds.current.add(row.id)
      knownRowIds.current.add(row.id)
    }
    if (replacedTempId !== undefined) {
      animatedRowIds.current.delete(replacedTempId)
      knownRowIds.current.delete(replacedTempId)
    }
    events.emit({event: 'change', data: {type: 'messages', wxId: contact.wxId, ids: [row.id]}})
    if (!mounted.current) return
    if (queryRef.current || locating.current) {setQuery(''); setReload(value => value + 1)}
    else {
      updateRows(current => mergeMessages(replacedTempId !== undefined ? current.filter(item => item.id !== replacedTempId) : current, [row]))
      setSendScrollSeq(seq => seq + 1)
    }
  }, [events, contact.wxId, updateRows])
  const clearQuote = useCallback(() => setQuote(null), [])
  const handleToggleSearch = useCallback(() => setShowSearch(value => !value), [])
  const openSettingsRef = useRef(onOpenSettings)
  openSettingsRef.current = onOpenSettings
  const contactRenamedRef = useRef(onRenamed)
  contactRenamedRef.current = onRenamed
  const handleOpenSettings = useCallback(() => openSettingsRef.current?.(), [])
  const handleContactRenamed = useCallback((wxId: string, newName: string) => contactRenamedRef.current?.(wxId, newName), [])
  const publication = contact.category==='official' || contact.category==='service'
  const messageGroups = useMemo(()=>groupChatMessages(rows,publication,contact.kind==='group'),[rows,publication,contact.kind])
  const dragDepth = useRef(0)
  const dropSeq = useRef(0)
  const [activeActionsRowId, setActiveActionsRowId] = useState<number | null>(null)
  const focusAiSeq = useRef(0)
  const [draggingFiles, setDraggingFiles] = useState(false)
  const [droppedBatch, setDroppedBatch] = useState<{id: number; files: File[]} | null>(null)
  const [focusAiRequest, setFocusAiRequest] = useState<{id: number; message: ChatMessage} | null>(null)
  const askAiAboutMessage = useCallback((row: ChatMessage) => {
    focusAiSeq.current += 1
    setFocusAiRequest({id: focusAiSeq.current, message: row})
  }, [])
  const hasDraggedFiles = (e: React.DragEvent) => Array.from(e.dataTransfer?.types || []).includes('Files')

  return <section
    className="wx-chat-stage chat-stage-ambient relative flex h-full min-h-0 min-w-0 flex-1 flex-col bg-background"
    aria-label={t('与 {name} 的会话', 'Chat with {name}', {name: contact.name})}
    onDragEnter={e => {
      if (!hasDraggedFiles(e)) return
      e.preventDefault()
      dragDepth.current += 1
      setDraggingFiles(true)
    }}
    onDragOver={e => {
      if (!hasDraggedFiles(e)) return
      e.preventDefault()
      e.dataTransfer.dropEffect = online && networkOnline ? 'copy' : 'none'
    }}
    onDragLeave={e => {
      if (!hasDraggedFiles(e)) return
      e.preventDefault()
      dragDepth.current = Math.max(0, dragDepth.current - 1)
      if (dragDepth.current === 0) setDraggingFiles(false)
    }}
    onDrop={e => {
      if (!hasDraggedFiles(e)) return
      e.preventDefault()
      dragDepth.current = 0
      setDraggingFiles(false)
      const list = Array.from(e.dataTransfer?.files || [])
      if (list.length) {
        dropSeq.current += 1
        setDroppedBatch({id: dropSeq.current, files: list})
      }
    }}
  >
    {draggingFiles && (
      <div className="pointer-events-none absolute inset-3 z-30 flex flex-col items-center justify-center gap-3 rounded-[10px] border-2 border-dashed border-primary/70 bg-background/95 p-6 text-center">
        <div className="flex size-12 items-center justify-center rounded-[10px] bg-primary/12 text-primary">
          <Upload className="size-6" />
        </div>
        <div className="flex flex-col gap-1">
          <p className="text-base font-semibold text-foreground">
            {t('松开鼠标添加到发送区 · {name}', 'Drop files to attach · {name}', {name: contact.name || contact.wxId})}
          </p>
          <p className="text-xs text-muted-foreground">
            {t('支持拖拽图片、视频或任意文件（单文件最大 50 MB，可一次拖入最多 9 个）', 'Drop images, videos, or files (max 50 MB each, up to 9 files)')}
          </p>
        </div>
      </div>
    )}
    {/* Header style driven by ThemePlugin.layout.headerStyle: floating pill, classic full bar, or slim minimal bar */}
    {headerStyle === 'bar' || headerStyle === 'minimal' ? (
      <header className={cn('wx-chat-header-bar z-10 flex shrink-0 items-center justify-between gap-2 border-b border-border/75 px-3 md:px-5', headerStyle === 'minimal' ? 'h-[46px]' : 'h-[56px]')}>
        <div className="flex min-w-0 items-center gap-2.5">
          <Button variant="ghost" size="icon" className="size-8 shrink-0 rounded-lg text-foreground hover:bg-muted md:hidden" aria-label={t('返回会话列表', 'Back to chats')} onClick={onBack}><ArrowLeft className="size-4" /></Button>
          <button
            type="button"
            onClick={onToggleDrawer}
            aria-pressed={drawerOpen}
            title={drawerOpen ? t('关闭会话信息', 'Close chat info') : t('查看会话信息', 'Open chat info')}
            className="flex min-w-0 cursor-pointer items-center gap-2.5 rounded-lg px-1 py-1 text-left transition-colors hover:bg-foreground/[0.04] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <ContactAvatar
              token={token}
              wxId={contact.wxId}
              name={contact.name}
              available={contact.hasAvatar}
              group={contact.kind === 'group'}
              className={cn('shrink-0 rounded-full text-xs', headerStyle === 'minimal' ? 'size-7' : 'size-8')}
            />
            <span className="flex min-w-0 flex-col">
              <span className={cn('truncate font-semibold leading-tight text-foreground', headerStyle === 'minimal' ? 'text-[14px]' : 'text-[14.5px]')}>
                {contact.name || contact.wxId}
              </span>
              {headerStyle === 'bar' && (
                <span className="truncate text-[11px] leading-tight text-muted-foreground">
                  {contact.kind === 'group'
                    ? t('微信群聊', 'Group Chat')
                    : contact.category === 'official'
                      ? t('公众号', 'Official Account')
                      : contact.category === 'service'
                        ? t('服务号', 'Service Account')
                        : contact.category === 'enterprise'
                          ? t('企业联系', 'Work Contact')
                          : t('私聊', 'Direct Message')}
                </span>
              )}
            </span>
          </button>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {connection !== 'connected' && <ConnectionBadge state={connection} className="md:hidden" />}
          <Button variant="ghost" size="icon" className={cn('size-8 rounded-lg text-muted-foreground hover:bg-muted hover:text-foreground', showSearch && 'bg-primary/12 text-primary')} aria-label={t('搜索消息', 'Search messages')} aria-pressed={showSearch} title={t('搜索此会话消息', 'Search messages in this chat')} onClick={handleToggleSearch}><Search className="size-4" /></Button>
          <Button variant="ghost" size="icon" className="size-8 rounded-lg text-muted-foreground hover:bg-muted hover:text-foreground" aria-label={t('刷新消息', 'Refresh messages')} title={t('刷新消息', 'Refresh messages')} onClick={() => refreshHistory.current()}><RefreshCw className="size-4" /></Button>
          <Button variant="ghost" size="icon" className="hidden size-8 rounded-lg text-muted-foreground hover:bg-muted hover:text-foreground md:inline-flex" aria-label={focused?t('显示会话列表', 'Show chat list'):t('专注当前会话', 'Focus mode')} title={focused?t('显示会话列表', 'Show chat list'):t('专注模式', 'Focus mode')} aria-pressed={focused} onClick={onFocus}>{focused?<PanelLeftOpen className="wx-focus-icon size-4" />:<PanelLeftClose className="wx-focus-icon size-4" />}</Button>
          <Button variant="ghost" size="icon" className={cn('hidden size-8 rounded-lg text-muted-foreground hover:bg-muted hover:text-foreground lg:inline-flex', drawerOpen && 'bg-primary/12 text-primary')} aria-label={drawerOpen ? t('关闭会话信息', 'Close chat info') : t('会话信息', 'Chat info')} aria-pressed={drawerOpen} title={t('会话信息', 'Chat info')} onClick={onToggleDrawer}><Info className="size-4" /></Button>
          <div className="lg:hidden">
            <ChatInfoDialog
              token={token}
              contact={contact}
              online={online && networkOnline}
              demo={demo}
              onRenamed={newName => onRenamed?.(contact.wxId, newName)}
              onRemoved={() => onRemoved?.(contact.wxId)}
              onAuthError={onAuthError}
            />
          </div>
        </div>
      </header>
    ) : (
      <header className="pointer-events-none absolute inset-x-0 top-0 z-10 flex items-center justify-between gap-2 px-3 py-3 md:px-5">
        <div className="pointer-events-auto flex min-w-0 items-center gap-2">
          <Button variant="ghost" size="icon" className="size-8 shrink-0 rounded-full border border-border bg-background text-foreground hover:bg-muted md:hidden" aria-label={t('返回会话列表', 'Back to chats')} onClick={onBack}><ArrowLeft className="size-4" /></Button>
          <button
            type="button"
            onClick={onToggleDrawer}
            aria-pressed={drawerOpen}
            title={drawerOpen ? t('关闭会话信息', 'Close chat info') : t('查看会话信息', 'Open chat info')}
            className="inline-flex max-w-[min(58vw,22rem)] cursor-pointer items-center gap-2 rounded-[8px] bg-[var(--cf-ink)] px-3.5 py-1.5 text-[14px] font-bold tracking-tight text-[var(--cf-ink-foreground)] transition-opacity hover:opacity-90 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <span className="truncate">{contact.name || contact.wxId}</span>
          </button>
          <Button variant="ghost" size="icon" className={cn('size-8 shrink-0 rounded-full border border-border bg-background text-foreground hover:bg-muted', showSearch && 'bg-[var(--cf-ink)] text-[var(--cf-ink-foreground)] hover:opacity-90')} aria-label={t('搜索消息', 'Search messages')} aria-pressed={showSearch} title={t('搜索此会话消息', 'Search messages in this chat')} onClick={handleToggleSearch}><Search className="size-3.5" /></Button>
          <Button variant="ghost" size="icon" className="size-8 shrink-0 rounded-full border border-border bg-background text-foreground hover:bg-muted" aria-label={t('刷新消息', 'Refresh messages')} title={t('刷新消息', 'Refresh messages')} onClick={() => refreshHistory.current()}><RefreshCw className="size-3.5" /></Button>
          <Button variant="ghost" size="icon" className="hidden size-8 shrink-0 rounded-full border border-border bg-background text-foreground hover:bg-muted md:inline-flex" aria-label={focused?t('显示会话列表', 'Show chat list'):t('专注当前会话', 'Focus mode')} title={focused?t('显示会话列表', 'Show chat list'):t('专注模式', 'Focus mode')} aria-pressed={focused} onClick={onFocus}>{focused?<PanelLeftOpen className="wx-focus-icon size-3.5" />:<PanelLeftClose className="wx-focus-icon size-3.5" />}</Button>
          <div className="lg:hidden">
            <ChatInfoDialog
              token={token}
              contact={contact}
              online={online && networkOnline}
              demo={demo}
              onRenamed={newName => onRenamed?.(contact.wxId, newName)}
              onRemoved={() => onRemoved?.(contact.wxId)}
              onAuthError={onAuthError}
            />
          </div>
          {connection !== 'connected' && <ConnectionBadge state={connection} className="md:hidden" />}
        </div>
      </header>
    )}
    {showSearch && (
      <CampfireSearch
        token={token}
        contact={contact}
        onClose={() => setShowSearch(false)}
        onSelectMessage={row => {
          setShowSearch(false)
          locate({id: row.id})
        }}
        onAuthError={onAuthError}
      />
    )}
    {error && <Alert variant="destructive" className={cn('shrink-0 rounded-none border-x-0', headerStyle === 'floating' && 'mt-14')}><AlertDescription>{error}</AlertDescription></Alert>}
    {loading ? <div className="flex flex-1 items-center justify-center"><Spinner /></div> : !rows.length ? <Placeholder title={query ? t('未找到消息', 'No messages found') : t('暂无消息', 'No messages yet')} detail={t('此处显示已保存的消息记录。', 'Saved message history appears here.')} /> : (
      <MessageScrollerProvider key={`${contact.wxId}:${query}:${reload}`} defaultScrollPosition="end" autoScroll={!located && visible}>
        <MessageScroller className="wx-chat-enter flex-1 bg-transparent">
          <MessageScrollerViewport ref={messageViewport} onReachStart={more} className="wx-scroll" aria-label={t('消息记录', 'Message history')}><MessageScrollerContent data-select-mode={selectMode ? 'true' : undefined} className={cn('wx-chat-timeline w-full gap-5 px-4 pb-4 md:px-6 md:pb-5', headerStyle === 'floating' ? 'pt-16' : 'pt-4')}>
            {hasMore && (
              <MessageScrollerItem messageId="load-older" className="[overflow-anchor:none]">
                <InfiniteScrollSentinel hasMore={hasMore} loading={moreBusy} onLoadMore={() => void more()} rootMargin="160px 0px" />
              </MessageScrollerItem>
            )}
            {messageGroups.map((group,groupIndex)=>{
              const first = group.messages[0]
              const dayDivider = group.day !== messageGroups[groupIndex - 1]?.day && (
                <Marker variant="separator" className="mb-4">
                  <MarkerContent>{formatMessageDay(first.timestamp)}</MarkerContent>
                </Marker>
              )
              const groupOutgoing = first.direction === 'outgoing'
              const isNoticeGroup = group.messages.length === 1 && (['system', 'revoke_notice'].includes(first.type) || first.revokeStatus === 'revoked')

              if (isNoticeGroup) {
                return <MessageScrollerItem key={group.id} messageId={group.id} className="message-run">
                  {dayDivider}
                  <MessageScrollerItem messageId={String(first.id)}>
                    <div className="flex justify-center py-0.5">
                      <span data-message-card className="max-w-[85%] rounded-full border border-border/70 bg-card/75 px-3 py-0.5 text-center text-xs leading-snug text-muted-foreground">
                        {first.revokeStatus === 'revoked'
                          ? (first.body || (groupOutgoing ? t('你撤回了一条消息', 'You recalled a message') : t('对方撤回了一条消息', 'Message recalled')))
                          : (first.body || `[${first.type}]`)}
                      </span>
                      {telegramEnabled && first.revokeStatus === 'revoked' && ['failed', 'unknown'].includes(first.revokeTelegramStatus || '') && (
                        <Button variant="ghost" size="sm" className="h-6 text-xs" disabled={busyIds.has(first.id)} onClick={() => void action(first,'sync')}>{t('重新同步撤回', 'Retry recall sync')}</Button>
                      )}
                    </div>
                  </MessageScrollerItem>
                </MessageScrollerItem>
              }

              // Campfire unified left-aligned stream: keep avatar rail for all non-publication groups
              // so every sender shares the exact same left text baseline.
              const showAvatarRail = !publication
              const groupAvatarWxId = first.senderId || (!groupOutgoing ? contact.wxId : '')
              const groupAvatarName = groupOutgoing ? t('我', 'Me') : (first.senderDisplayName || first.senderName || contact.name)
              const groupAvatarAvailable = groupOutgoing
                ? Boolean(first.senderId && first.senderHasAvatar)
                : (first.senderHasAvatar || contact.hasAvatar || (contact.kind === 'group' && Boolean(first.senderId)))
              const groupAvatarRoomId = !groupOutgoing && contact.kind === 'group' ? contact.wxId : undefined
              return <MessageScrollerItem key={group.id} messageId={group.id} className="message-run">
                {dayDivider}
                <MessageGroup className="chat-message-group flex-row gap-2.5" data-sender={first.senderId || ''} data-outgoing={groupOutgoing}>
                  {showAvatarRail && <div className="chat-avatar-rail"><div className="chat-sticky-avatar" data-slot="message-avatar">
                    <AvatarPressTrigger
                      label={t('查看 {name} 的资料', 'View {name}\'s profile', {name: groupAvatarName})}
                      disabled={!groupAvatarWxId}
                      onTrigger={rect => openAvatarProfile({
                        wxId: groupAvatarWxId,
                        displayName: groupAvatarName,
                        senderName: first.senderName,
                        available: groupAvatarAvailable,
                        roomId: groupAvatarRoomId,
                        outgoing: groupOutgoing,
                      }, rect)}
                    >
                      <ContactAvatar
                        token={token}
                        wxId={groupAvatarWxId}
                        name={groupAvatarName}
                        available={groupAvatarAvailable}
                        roomId={groupAvatarRoomId}
                        className={groupOutgoing && !first.senderHasAvatar ? 'bg-primary/15 font-semibold text-primary ring-primary/25' : undefined}
                      />
                    </AvatarPressTrigger>
                  </div></div>}
                  <div className="chat-group-messages">
                  {group.messages.map((row,index)=>{
              const outgoing = row.direction === 'outgoing'
              const revoked = row.revokeStatus === 'revoked'
              const canQuote = !revoked && ['received', 'submitted'].includes(row.status) && Boolean(row.remoteId)
              const canSync = telegramEnabled && Boolean(row.telegramTracked) && ['failed', 'unknown', 'unverified', 'pending'].includes(row.telegramStatus) && ['received', 'submitted'].includes(row.status)
              const canSaveSticker = !revoked && (row.type === 'emoji' || row.type === 'sticker')
              const canJoinSolitaire = online && networkOnline && isSolitaireMessage(row, contact.kind === 'group')
              const stickerSaved = savedStickerIds.has(row.id)
              const stickerSaving = savingStickerIds.has(row.id)
              const canRevoke = Boolean(row.canRevoke) && (!row.revokeDeadline || row.revokeDeadline * 1000 > now + clockOffset.current)
              const frameless = !publication && isFramelessMessage(row)
              const inlineTimestamp = !publication && !frameless && isInlineTimestampMessage(row)
              const failedSend = outgoing && ['failed', 'unknown'].includes(row.status)
              const canResend = outgoing && row.status === 'failed' && row.type === 'text' && Boolean(row.body?.trim())
              const failedSync = Boolean(row.telegramTracked) && ['failed', 'unknown'].includes(row.telegramStatus)
              const asideControls = (
                <>
                  {outgoing && row.status === 'sending' && <Spinner className="size-3.5 text-muted-foreground" aria-label={t('发送中', 'Sending')} />}
                  {canResend && (
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="h-6 rounded-lg px-1.5 text-[11px] text-destructive hover:bg-destructive/10 hover:text-destructive"
                      disabled={busyIds.has(row.id)}
                      onClick={() => void action(row, 'resend')}
                    >
                      <RefreshCw data-icon="inline-start" className="size-3" />
                      {t('重发', 'Resend')}
                    </Button>
                  )}
                  {(failedSend || failedSync) && (
                    <span
                      title={
                        failedSend
                          ? (labelOf(sendLabelPairs, row.status) || row.status)
                          : t('微信已发送，但同步到 Telegram 失败（悬停右侧可重试）', 'Sent to WeChat, but Telegram sync failed')
                      }
                      className={cn('inline-flex items-center', failedSend ? 'text-destructive' : 'text-warning/85')}
                    >
                      <AlertCircle className="size-4" />
                    </span>
                  )}
                  {Boolean(row.revokeStatus && labelOf(revokeLabelPairs, row.revokeStatus)) && (
                    <Badge variant="secondary" className="h-5 px-1.5 text-[10px]">{labelOf(revokeLabelPairs, row.revokeStatus!)}</Badge>
                  )}
                  <MessageActions open={activeActionsRowId === row.id} onClose={() => setActiveActionsRowId(null)}>
                    {canJoinSolitaire && (
                      <Button
                        variant="ghost"
                        size="icon"
                        className="size-6 rounded-full text-muted-foreground hover:bg-muted hover:text-primary"
                        aria-label={t('参与接龙', 'Join solitaire')}
                        title={t('参与接龙（点击输入，留空发群昵称）', 'Join solitaire (empty = group nickname)')}
                        onClick={event => {
                          const rect = event.currentTarget.getBoundingClientRect()
                          setSolitaireTarget({
                            message: row,
                            rect: {left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom, width: rect.width, height: rect.height},
                          })
                        }}
                      >
                        <Plus className="size-3.5" />
                      </Button>
                    )}
                    {canSaveSticker && (
                      <Button
                        variant="ghost"
                        size="icon"
                        className={cn(
                          'size-6 rounded-full text-muted-foreground hover:bg-muted hover:text-amber-500',
                          stickerSaved && 'text-amber-500',
                        )}
                        aria-label={stickerSaved ? t('已收藏到表情包', 'Saved to stickers') : t('收藏到表情包', 'Save to stickers')}
                        title={stickerSaved ? t('已收藏到表情包', 'Saved to stickers') : t('收藏到表情包', 'Save to stickers')}
                        disabled={stickerSaving}
                        onClick={() => void saveStickerFromMessage(row)}
                      >
                        <Star className={cn('size-3.5', stickerSaved && 'fill-current')} />
                      </Button>
                    )}
                    {!revoked && !selectMode && row.id > 0 && row.id < OPTIMISTIC_ID_BASE && (
                      <Button
                        variant="ghost"
                        size="icon"
                        className="size-6 rounded-full text-muted-foreground hover:bg-muted hover:text-foreground"
                        aria-label={t('转发', 'Forward')}
                        title={t('转发消息', 'Forward message')}
                        onClick={() => setForwardDialog({messages: [row], mode: 'single'})}
                      >
                        <Forward className="size-3.5" />
                      </Button>
                    )}
                    {!revoked && <Button variant="ghost" size="icon" className="size-6 rounded-full text-muted-foreground hover:bg-muted hover:text-primary" aria-label={t('问 AI', 'Ask AI')} title={t('针对这条消息问 AI（看图/读文档/起草回复）', 'Ask AI about this message')} onClick={() => askAiAboutMessage(row)}><Sparkles className="size-3.5" /></Button>}
                    {canQuote && <Button variant="ghost" size="icon" className="size-6 rounded-full text-muted-foreground hover:bg-muted hover:text-foreground" aria-label={t('引用回复', 'Reply')} title={t('引用回复', 'Reply')} onClick={() => setQuote(row)}><Reply className={cn('size-3.5', outgoing && messageLayout !== 'stream' && '-scale-x-100')} /></Button>}
                    {canRevoke && <Button variant="ghost" size="icon" className="size-6 rounded-full text-muted-foreground hover:bg-muted hover:text-foreground" aria-label={t('撤回', 'Recall')} title={t('撤回', 'Recall')} disabled={busyIds.has(row.id)} onClick={() => action(row, 'revoke')}><Undo2 className="size-3.5" /></Button>}
                    {canSync && <Button variant="ghost" size="icon" className="size-6 rounded-full text-muted-foreground hover:bg-muted hover:text-foreground" aria-label={t('同步 Telegram', 'Sync to Telegram')} title={t('同步到 Telegram', 'Sync to Telegram')} disabled={busyIds.has(row.id)} onClick={() => action(row, 'sync')}><RefreshCw className="size-3.5" /></Button>}
                  </MessageActions>
                </>
              )
              const rawCopyText = !revoked && row.type !== 'file' && row.type !== 'voice'
                ? ((row.body && !row.body.trim().startsWith('<') ? row.body.trim() : '')
                  || row.details?.title?.trim()
                  || '')
                : ''
              const messageContextMenu: ContextMenuContributor = ctx => {
                const items: ContextMenuItemSpec[] = []
                if (!ctx.selectedText && rawCopyText) {
                  items.push({
                    id: 'msg-copy',
                    icon: <Copy className="size-4" />,
                    label: t('复制文字', 'Copy text'),
                    onSelect: () => void copyTextToClipboard(rawCopyText),
                  })
                }
                if (canJoinSolitaire) {
                  items.push({
                    id: 'msg-join-solitaire',
                    icon: <Plus className="size-4" />,
                    label: t('参与接龙', 'Join solitaire'),
                    onSelect: () => {
                      setSolitaireTarget({
                        message: row,
                        rect: {left: ctx.x, top: ctx.y, right: ctx.x, bottom: ctx.y, width: 1, height: 1},
                      })
                    },
                  })
                }
                if (canQuote) {
                  items.push({
                    id: 'msg-quote',
                    icon: <Reply className="size-4" />,
                    label: t('引用回复', 'Reply'),
                    onSelect: () => setQuote(row),
                  })
                }
                if (!revoked && row.id > 0 && row.id < OPTIMISTIC_ID_BASE) {
                  items.push({
                    id: 'msg-forward',
                    icon: <Forward className="size-4" />,
                    label: t('转发…', 'Forward…'),
                    onSelect: () => setForwardDialog({messages: [row], mode: 'single'}),
                  })
                  items.push({
                    id: 'msg-multiselect',
                    icon: <CheckSquare className="size-4" />,
                    label: selectMode ? t('退出多选', 'Exit selection') : t('多选转发', 'Select multiple'),
                    onSelect: () => {
                      if (selectMode) {
                        setSelectMode(false)
                        setSelectedIds(new Set())
                      } else {
                        enterSelectMode(row.id)
                      }
                    },
                  })
                }
                if (!revoked) {
                  items.push({
                    id: 'msg-ai',
                    icon: <Sparkles className="size-4" />,
                    label: t('问 AI', 'Ask AI'),
                    onSelect: () => askAiAboutMessage(row),
                  })
                }
                if (canSaveSticker) {
                  items.push({
                    id: 'msg-save-sticker',
                    icon: <Star className={cn('size-4', stickerSaved && 'fill-current text-amber-500')} />,
                    label: stickerSaved ? t('已收藏到表情包', 'Saved to stickers') : t('收藏到表情包', 'Save to stickers'),
                    disabled: stickerSaving,
                    onSelect: () => void saveStickerFromMessage(row),
                  })
                }
                if (canResend) {
                  items.push({
                    id: 'msg-resend',
                    icon: <RefreshCw className="size-4" />,
                    label: t('重新发送', 'Resend'),
                    disabled: busyIds.has(row.id),
                    onSelect: () => void action(row, 'resend'),
                  })
                }
                if (canSync) {
                  items.push({
                    id: 'msg-sync',
                    icon: <RefreshCw className="size-4" />,
                    label: t('同步到 Telegram', 'Sync to Telegram'),
                    disabled: busyIds.has(row.id),
                    onSelect: () => void action(row, 'sync'),
                  })
                }
                if (canRevoke) {
                  items.push({
                    id: 'msg-revoke',
                    icon: <Undo2 className="size-4" />,
                    label: t('撤回消息', 'Recall message'),
                    danger: true,
                    disabled: busyIds.has(row.id),
                    onSelect: () => void action(row, 'revoke'),
                  })
                }
                return items.length ? {id: 'message-actions', items} : null
              }
              const canSelectRow = !revoked && row.id > 0 && row.id < OPTIMISTIC_ID_BASE
              const isRowSelected = selectMode && selectedIds.has(row.id)
              return <MessageScrollerItem key={row.id} messageId={String(row.id)}>
                <div
                  className={cn(
                    selectMode && 'wx-select-row rounded-[12px] py-0.5 transition-colors',
                    selectMode && canSelectRow && 'cursor-pointer hover:bg-foreground/[0.03]',
                    isRowSelected && 'bg-primary/8',
                  )}
                  onClick={selectMode && canSelectRow ? event => {
                    event.preventDefault()
                    event.stopPropagation()
                    toggleSelectMessage(row.id)
                  } : undefined}
                >
                  {selectMode && (
                    <button
                      type="button"
                      disabled={!canSelectRow}
                      aria-label={isRowSelected ? t('取消选择', 'Deselect') : t('选择此消息', 'Select message')}
                      aria-pressed={isRowSelected}
                      onClick={event => {
                        event.stopPropagation()
                        if (canSelectRow) toggleSelectMessage(row.id)
                      }}
                      className={cn(
                        'wx-select-check flex size-5 shrink-0 cursor-pointer items-center justify-center rounded-full border transition-all duration-150',
                        !canSelectRow
                          ? 'cursor-not-allowed border-border/50 opacity-30'
                          : isRowSelected
                            ? 'border-primary bg-primary text-primary-foreground shadow-xs'
                            : 'border-muted-foreground/45 bg-card/85 hover:border-primary/70',
                      )}
                    >
                      {isRowSelected && <Check className="size-3" />}
                    </button>
                  )}
                  <div className={cn('min-w-0', selectMode && 'pointer-events-none')}>
                <ChatMessageCard
                  outgoing={outgoing}
                  publication={!outgoing && publication}
                  frameless={frameless}
                  inlineTimestamp={inlineTimestamp}
                  timestampStyle={timestampStyle}
                  showAuthor={index === 0 && (messageLayout === 'stream' || (contact.kind === 'group' && !outgoing))}
                  first={index===0}
                  last={index===group.messages.length-1}
                  animate={animatedRowIds.current.has(row.id) ? (outgoing ? 'sent' : 'received') : undefined}
                  actionsOpen={activeActionsRowId === row.id}
                  onToggleActions={() => setActiveActionsRowId(prev => prev === row.id ? null : row.id)}
                  contextMenuContributor={messageContextMenu}
                  timestamp={<time dateTime={new Date(row.timestamp * 1000).toISOString()}>{time(row.timestamp)}</time>}
                  author={outgoing?t('我', 'Me'):row.senderDisplayName || row.senderName || row.senderId || contact.name}
                  avatar={(() => {
                    const avWxId = row.senderId || (!outgoing ? contact.wxId : '')
                    const avName = outgoing ? t('我', 'Me') : (row.senderDisplayName || row.senderName || contact.name)
                    const avAvailable = row.senderHasAvatar || (!outgoing && contact.hasAvatar) || (contact.kind === 'group' && Boolean(row.senderId))
                    const avRoomId = contact.kind === 'group' ? contact.wxId : undefined
                    return (
                      <AvatarPressTrigger
                        label={t('查看 {name} 的资料', 'View {name}\'s profile', {name: avName})}
                        disabled={!avWxId}
                        onTrigger={rect => openAvatarProfile({
                          wxId: avWxId,
                          displayName: avName,
                          senderName: row.senderName,
                          available: avAvailable,
                          roomId: avRoomId,
                          outgoing,
                        }, rect)}
                      >
                        <ContactAvatar token={token} wxId={avWxId} name={avName} available={avAvailable} roomId={avRoomId} />
                      </AvatarPressTrigger>
                    )
                  })()}
                  quote={!publication && row.details?.replyTo ? <MessageQuoteChip quote={row.details.replyTo} onLocate={locate} /> : undefined}
                  aside={selectMode ? undefined : asideControls}
                >
                  <MessageBody token={token} message={row} onLocate={locate} hideQuote={!publication} inlineTimeSpacer={inlineTimestamp && timestampStyle === 'inline'} />
                </ChatMessageCard>
                  </div>
                </div>
              </MessageScrollerItem>
                  })}
                  </div>
                </MessageGroup>
              </MessageScrollerItem>
            })}
          </MessageScrollerContent></MessageScrollerViewport>
          {!located ? <MessageScrollerButton /> : !showSearch && !query && <Button variant="secondary" size="sm"
            className="absolute bottom-4 left-1/2 -translate-x-1/2 gap-2 rounded-full border bg-background shadow-sm"
            onClick={() => {setQuery(''); setReload(value => value + 1)}}><ArrowDown className="size-4" />{t('返回最新', 'Latest')}</Button>}
          <JumpToMessage location={location} viewport={messageViewport} />
          <GroupReadingPosition capture={captureReadingPosition} rows={rows} />
          <ScrollOnSend seq={sendScrollSeq} />
        </MessageScroller>
      </MessageScrollerProvider>
    )}
    <OfficialAccountMenu token={token} contact={contact} events={events} onAuthError={onAuthError} />
    <UserProfilePopover
      token={token}
      target={profileTarget}
      matchedContact={profileTarget?.wxId ? findContactByWxId?.(profileTarget.wxId) : null}
      isGroupChat={contact.kind === 'group'}
      online={online && networkOnline}
      onClose={() => setProfileTarget(null)}
      onMention={contact.kind === 'group' ? handleMentionFromProfile : undefined}
      onOpenChat={onSelectContact}
      onAuthError={onAuthError}
    />
    <SolitaireJoinPopover
      token={token}
      roomWxId={contact.wxId}
      target={solitaireTarget}
      onClose={() => setSolitaireTarget(null)}
      onJoined={() => refreshHistory.current()}
      onAuthError={onAuthError}
    />
    <ForwardMessagesDialog
      open={Boolean(forwardDialog)}
      onOpenChange={open => {if (!open) setForwardDialog(null)}}
      token={token}
      sourceContact={contact}
      messages={forwardDialog?.messages || []}
      initialMode={forwardDialog?.mode || 'single'}
      knownContacts={knownContacts}
      online={online && networkOnline}
      demo={demo}
      onForwarded={res => {
        setSelectMode(false)
        setSelectedIds(new Set())
        const selfTarget = res.results.find(r => r.wxId === contact.wxId && r.messages?.length)
        if (selfTarget?.messages?.length) {
          selfTarget.messages.forEach(m => {
            knownRowIds.current.add(m.id)
            animatedRowIds.current.add(m.id)
          })
          updateRows(current => mergeMessages(current, selfTarget.messages!))
          setSendScrollSeq(seq => seq + 1)
        }
        events.emit({event: 'change', data: {type: 'contacts'}})
      }}
      onAuthError={onAuthError}
    />
    {selectMode ? (
      <div className="wx-composer-shell relative shrink-0 px-3 pt-1.5 pb-[max(0.75rem,env(safe-area-inset-bottom))] md:px-5">
        <div className="wx-composer-inner mx-auto w-full">
          <div
            className={cn(
              'wx-pop-in flex items-center justify-between gap-2.5',
              composerStyle === 'bar' || composerStyle === 'panel'
                ? 'wx-composer-bar min-h-[52px] px-3.5 py-2 md:px-5'
                : 'wx-composer-capsule mx-auto min-h-[48px] max-w-[640px] rounded-[24px] border border-border/80 bg-card/95 px-2.5 py-1.5 shadow-sm',
            )}
          >
            <div className="flex min-w-0 items-center gap-1.5">
              <Button
                type="button"
                variant="ghost"
                size="icon"
                aria-label={t('退出多选', 'Cancel selection')}
                title={t('退出多选 (Esc)', 'Cancel selection (Esc)')}
                onClick={() => {setSelectMode(false); setSelectedIds(new Set())}}
                className="size-8 shrink-0 rounded-full text-muted-foreground hover:bg-foreground/[0.06] hover:text-foreground"
              >
                <X className="size-4" />
              </Button>
              <span className="inline-flex items-center gap-1.5 truncate text-[13px] font-medium tabular-nums text-foreground">
                <span>{t('已选 {n} 条', '{n} selected', {n: selectedMessages.length})}</span>
                {selectedMessages.length >= 45 && (
                  <span className="text-[11px] font-normal text-muted-foreground">/ 50</span>
                )}
              </span>
              {selectedMessages.length > 0 && (
                <button
                  type="button"
                  onClick={() => setSelectedIds(new Set())}
                  className="ml-0.5 hidden cursor-pointer rounded-full px-2 py-0.5 text-[11.5px] text-muted-foreground transition-colors hover:bg-foreground/[0.06] hover:text-foreground sm:inline-flex"
                >
                  {t('清空', 'Clear')}
                </button>
              )}
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={selectedMessages.length === 0}
                onClick={() => setForwardDialog({messages: selectedMessages, mode: 'single'})}
                className={cn(
                  'h-8 gap-1.5 px-3 text-xs',
                  composerStyle === 'bar' || composerStyle === 'panel' ? 'rounded-[10px]' : 'rounded-full',
                )}
              >
                <Forward className="size-3.5" />
                <span>{t('逐条转发', 'One by One')}</span>
              </Button>
              <Button
                type="button"
                size="sm"
                disabled={selectedMessages.length === 0}
                onClick={() => setForwardDialog({messages: selectedMessages, mode: 'merged'})}
                className={cn(
                  'h-8 gap-1.5 px-3.5 text-xs shadow-xs',
                  composerStyle === 'bar' || composerStyle === 'panel' ? 'rounded-[10px]' : 'rounded-full',
                )}
              >
                <Layers className="size-3.5" />
                <span>{t('合并转发', 'Merge & Forward')}</span>
              </Button>
            </div>
          </div>
        </div>
      </div>
    ) : (
      <StableMessageComposer
        token={token}
        contact={contact}
        online={online && networkOnline}
        offlineReason={networkOnline?undefined:t('网络已断开，草稿已保留；恢复后请手动发送。', 'Network offline. Your draft is preserved; send manually once back online.')}
        draft={draft}
        droppedBatch={droppedBatch}
        focusAiRequest={focusAiRequest}
        mentionRequest={mentionRequest}
        quote={quote}
        onClearQuote={clearQuote}
        onSending={sending}
        onSent={sent}
        onSendFailed={sendFailed}
        onAuthError={onAuthError}
        onOpenSettings={onOpenSettings ? handleOpenSettings : undefined}
        onContactRenamed={handleContactRenamed}
        composerStyle={composerStyle}
      />
    )}
  </section>
}

export function MessagesPanel({
  token,
  drafts,
  onLogout,
  visible = true,
  miniApp = false,
  controls,
  preferences = DEFAULT_CHAT_PREFERENCES,
  notifications,
  themeSystem,
  onManage,
  onEnsureChatView,
  settingsOpen = false,
  settingsPane,
}: {
  token: string
  drafts: Map<string, ComposerDraft>
  onLogout: () => void
  visible?: boolean
  miniApp?: boolean
  controls?: ReactNode
  preferences?: ChatPreferences
  notifications?: ReturnType<typeof useBrowserNotifications>
  themeSystem: ThemeSystem
  onManage?: () => void
  onEnsureChatView?: () => void
  settingsOpen?: boolean
  settingsPane?: ReactNode
}) {
  const {theme, layout, toggleTheme: onToggleTheme} = themeSystem
  const {isEn, t} = useI18n()
  const [status, setStatus] = useState<MessageStatus | null>(null)
  const [contacts, setContacts] = useState<Contact[]>(readCachedContacts)
  const [active, setActive] = useState<Contact | null>(null)
  const [unreadByWxId, setUnreadByWxId] = useState<Record<string, number>>({})
  const [pinnedWxIds, setPinnedWxIds] = useState<string[]>(readPinnedChats)
  const [blockedWxIds, setBlockedWxIds] = useState<Set<string>>(() => new Set())
  const blockedWxIdsRef = useRef(blockedWxIds)
  blockedWxIdsRef.current = blockedWxIds
  const [blockBusyWxId, setBlockBusyWxId] = useState<string | null>(null)
  const [contextMenu, setContextMenu] = useState<ContactContextMenuState | null>(null)
  const [renameTarget, setRenameTarget] = useState<Contact | null>(null)
  const [dangerTarget, setDangerTarget] = useState<{contact: Contact; action: 'quitGroup' | 'deleteFriend'} | null>(null)
  const [focused,setFocused] = useState(()=>localStorage.getItem('webui-chat-focus')==='true')
  const [drawerOpen, setDrawerOpen] = useState(false)
  const drawerPresence = usePresence(drawerOpen, 180)
  const filterTabsRef = useRef<HTMLDivElement>(null)
  const [filterIndicator, setFilterIndicator] = useState<{left: number; width: number} | null>(null)
  const [commandOpen, setCommandOpen] = useState(false)
  const [paletteOpen, setPaletteOpen] = useState(false)
  const [momentsView, setMomentsView] = useState(false)
  const [chatFilter, setChatFilter] = useState<'all' | 'unread' | 'group' | 'contact' | 'official'>('all')
  const [listWidth,setListWidth] = useState(()=>Math.min(420,Math.max(272,Number(localStorage.getItem('webui-chat-list-width')) || 312)))

  // Global Cmd+K / Ctrl+K shortcut for Command Palette
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
        event.preventDefault()
        setCommandOpen(open => !open)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [])
  const [networkOnline,setNetworkOnline] = useState(navigator.onLine)
  const [navigationId] = useState(createRequestId)
  const knownContacts = useRef(new Map<string,Contact>())
  const notifiedIds = useRef(new Set<number>())
  const activeRef = useRef<Contact | null>(null)
  activeRef.current = active
  const statusRef = useRef<MessageStatus | null>(null)
  statusRef.current = status
  const notifyRef = useRef(notifications)
  notifyRef.current = notifications
  const ensureChatRef = useRef(onEnsureChatView)
  ensureChatRef.current = onEnsureChatView
  const root = useRef<HTMLDivElement>(null)
  const selectContact = useCallback((contact:Contact)=>{
    knownContacts.current.set(contact.wxId,contact)
    const state={...window.history.state,chatSession:navigationId,chatConversation:contact.wxId}
    if(window.history.state?.chatSession===navigationId && window.history.state?.chatConversation)window.history.replaceState(state,'')
    else window.history.pushState(state,'')
    setActive(contact)
    setUnreadByWxId(prev => {
      if (!prev[contact.wxId]) return prev
      const next = {...prev}
      delete next[contact.wxId]
      return next
    })
  }, [navigationId])
  const back = useCallback(()=>{
    if(document.querySelector('[role="dialog"][data-state="open"]')){document.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true}));return}
    if(window.history.state?.chatSession===navigationId && window.history.state?.chatConversation)window.history.back()
    else setActive(null)
  },[navigationId])
  useEffect(()=>{
    const pop=()=>{if(window.location.pathname!=='/manage')setActive(window.history.state?.chatSession===navigationId ? knownContacts.current.get(window.history.state?.chatConversation) || null : null)}
    window.addEventListener('popstate',pop)
    return()=>window.removeEventListener('popstate',pop)
  },[navigationId])
  useEffect(()=>{
    if(!miniApp || !visible)return
    let disposed = false
    let activeButton: {show(): void; hide(): void; onClick(handler: () => void): void; offClick(handler: () => void): void} | undefined
    const bind = (button?: typeof activeButton) => {
      if(disposed || !button)return
      activeButton = button
      if(active)button.show();else button.hide()
      button.onClick(back)
    }
    if(window.Telegram?.WebApp?.BackButton)bind(window.Telegram.WebApp.BackButton)
    else void loadTelegramSDK().then(app=>bind(app.BackButton)).catch(()=>undefined)
    return()=>{disposed = true;activeButton?.offClick(back);activeButton?.hide()}
  },[miniApp,visible,Boolean(active),back])
  const toggleFocus=()=>setFocused(current=>{localStorage.setItem('webui-chat-focus',String(!current));return !current})
  const resizeList=(width:number)=>{const bounded=Math.min(420,Math.max(272,width));setListWidth(bounded);localStorage.setItem('webui-chat-list-width',String(bounded))}
  const [query, setQuery] = useState('')
  const [view,setView] = useState<'chats'|'directory'>('chats')

  // Smooth sliding underline indicator for the chat filter tabs
  useLayoutEffect(() => {
    const host = filterTabsRef.current
    if (!host) {
      setFilterIndicator(null)
      return
    }
    const measure = () => {
      const activeBtn = host.querySelector<HTMLElement>(`[data-filter-tab="${chatFilter}"]`)
      if (!activeBtn || activeBtn.offsetWidth === 0) {
        setFilterIndicator(null)
        return
      }
      const inset = Math.min(8, Math.floor(activeBtn.offsetWidth * 0.18))
      setFilterIndicator({
        left: activeBtn.offsetLeft + inset,
        width: Math.max(16, activeBtn.offsetWidth - inset * 2),
      })
    }
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const ro = new ResizeObserver(measure)
    ro.observe(host)
    return () => ro.disconnect()
  }, [chatFilter, view, listWidth, layout.contactFilterStyle])
  const [category,setCategory] = useState<ContactCategory|null>(null)
  useEffect(()=>{
    if(category && preferences.hiddenCategories.includes(category))setCategory(null)
    if(active && !isContactVisible(active,preferences))setActive(null)
  },[preferences,category,active])
  const [counts,setCounts] = useState<ContactCounts>()
  const directoryCache = useRef(new Map<string, {contacts:Contact[]; offset:number; hasMore:boolean}>())
  const directoryRevision = useRef(0)
  const kind = view==='chats'?(chatFilter==='group' || chatFilter==='contact'?chatFilter:'all'):category || 'all'
  const order = view==='directory'?'letter':undefined
  const [loading, setLoading] = useState(false)
  const [moreBusy, setMoreBusy] = useState(false)
  const moreBusyRef = useRef(false)
  const contactsRevision = useRef(0)
  const [offset, setOffset] = useState(0)
  const [hasMore, setHasMore] = useState(false)
  const [error, setError] = useState('')
  const [reload, setReload] = useState(0)
  const refreshAvatars = useRefreshAvatars()
  const [refreshing,setRefreshing] = useState(false)
  const [refreshFeedback,setRefreshFeedback] = useState<{kind:'success'|'error';message:string}|null>(null)
  const refreshInProgress = useRef(false)
  const refreshContacts = useRef<(()=>void)|null>(null)
  const contactGeneration = useRef(0)
  const contactRequests = useRef<AbortController | null>(null)
  const contactOffset = useRef(0)
  const [events] = useState(createMessageEventHub)
  const [connection, setConnection] = useState<MessageConnectionState>('connecting')
  const connectionRef = useRef<MessageConnectionState>('connecting')
  connectionRef.current = connection
  const hiddenAtRef = useRef<number>(0)
  const [accountOpen, setAccountOpen] = useState(false)
  const [accountTab, setAccountTab] = useState<'wechat' | 'telegram'>('wechat')
  const [pendingFriendRequests, setPendingFriendRequests] = useState<PendingFriendRequest[]>([])
  const [friendReqBusyToken, setFriendReqBusyToken] = useState<string | null>(null)
  const [friendReqExpanded, setFriendReqExpanded] = useState(false)
  const openAccountDialog = useCallback((nextTab: 'wechat' | 'telegram' = 'wechat') => {
    setAccountTab(nextTab)
    setAccountOpen(true)
  }, [])
  const handleLogout = useCallback(() => {
    clearCachedContacts()
    onLogout()
  }, [onLogout])
  const logout = useRef(handleLogout)
  logout.current = handleLogout
  const logoutStarted = useRef(false)
  const expire = useCallback(() => {
    if (!logoutStarted.current) {logoutStarted.current = true; logout.current()}
  }, [])
  const getDraft = (wxId: string) => {
    if (!drafts.has(wxId)) drafts.set(wxId, {})
    return drafts.get(wxId)!
  }
  const onAuthError = useCallback((error: unknown) => {
    if (error instanceof ApiError && error.code !== 'demoReadOnly' && (error.status === 401 || error.status === 403)) expire()
  }, [expire])

  useEffect(()=>{
    const resume=()=>{
      if (document.visibilityState === 'hidden') {
        hiddenAtRef.current = Date.now()
        return
      }
      if (!visible || document.visibilityState !== 'visible') return
      const hiddenMs = hiddenAtRef.current ? Date.now() - hiddenAtRef.current : 0
      hiddenAtRef.current = 0
      // Only trigger a silent catch-up when SSE dropped or tab was backgrounded > 60s.
      if (connectionRef.current !== 'connected' || hiddenMs > 60_000) {
        events.emit({event:'ready'})
      }
    }
    const online=()=>{setNetworkOnline(navigator.onLine);if(navigator.onLine)events.emit({event:'ready'})}
    document.addEventListener('visibilitychange',resume)
    window.addEventListener('online',online);window.addEventListener('offline',online)
    return()=>{document.removeEventListener('visibilitychange',resume);window.removeEventListener('online',online);window.removeEventListener('offline',online)}
  },[visible,events])

  useEffect(() => {
    logoutStarted.current = false
    return startMessageEvents(token, {onEvent: events.emit, onState: setConnection, onAuthExpired: expire})
  }, [token, events, expire])

  // Keep knownContacts warm for instant notification titles & click-to-jump
  useEffect(() => {
    for (const c of contacts) knownContacts.current.set(c.wxId, c)
  }, [contacts])

  // Clear unread badge on active chat when tab/window regains focus
  useEffect(() => {
    const clearActiveUnread = () => {
      if (document.visibilityState !== 'visible' || !visible) return
      const cur = activeRef.current
      if (!cur) return
      setUnreadByWxId(prev => {
        if (!prev[cur.wxId]) return prev
        const next = {...prev}
        delete next[cur.wxId]
        return next
      })
    }
    window.addEventListener('focus', clearActiveUnread)
    document.addEventListener('visibilitychange', clearActiveUnread)
    return () => {
      window.removeEventListener('focus', clearActiveUnread)
      document.removeEventListener('visibilitychange', clearActiveUnread)
    }
  }, [visible])

  // Sync total unread count to browser tab title (excluding folded official/service accounts)
  const totalUnread = useMemo(
    () => Object.entries(unreadByWxId).reduce((sum, [wxId, count]) => {
      if (preferences.foldOfficialAccounts) {
        const known = knownContacts.current.get(wxId)
        if (known ? isOfficialOrServiceContact(known) : wxId.startsWith('gh_')) return sum
      }
      return sum + count
    }, 0),
    [unreadByWxId, preferences.foldOfficialAccounts, contacts],
  )
  useEffect(() => {
    document.title = totalUnread > 0 ? `(${totalUnread > 99 ? '99+' : totalUnread}) wechat2tg` : 'wechat2tg'
    return () => {document.title = 'wechat2tg'}
  }, [totalUnread])

  // Live SSE -> Browser Desktop Notification + Unread Badge
  useEffect(() => {
    const controller = new AbortController()
    const unsubscribe = events.subscribe(event => {
      if (event.event !== 'change' || event.data.type !== 'messages') return
      const wxId = event.data.wxId
      const ids = (event.data.ids || []).filter(id => !notifiedIds.current.has(id))
      if (!wxId || !ids.length) return
      if (statusRef.current?.demo) return

      // Mark optimistically before fetch to avoid double-notifying on rapid SSE bursts
      for (const id of ids) {
        notifiedIds.current.add(id)
        if (notifiedIds.current.size > 500) {
          const oldest = notifiedIds.current.values().next().value
          if (oldest !== undefined) notifiedIds.current.delete(oldest)
        }
      }

      void messagesApi.updates(token, wxId, ids.slice(-5), controller.signal).then(page => {
        if (controller.signal.aborted) return
        const incoming = page.messages.filter(m => m.direction === 'incoming' && m.revokeStatus !== 'revoked')
        if (!incoming.length) return

        const tabVisible = document.visibilityState === 'visible' && visible
        const windowFocused = typeof document.hasFocus === 'function' ? document.hasFocus() : tabVisible
        const viewingThisChat = tabVisible && windowFocused && activeRef.current?.wxId === wxId
        if (!viewingThisChat) {
          setUnreadByWxId(prev => ({...prev, [wxId]: Math.min(99, (prev[wxId] || 0) + incoming.length)}))
        }

        const nApi = notifyRef.current
        if (!nApi) return
        if (blockedWxIdsRef.current.has(wxId)) return
        const latest = incoming[incoming.length - 1]
        // Temporarily test with an empty notified set because we already gated ids above
        const allowed = shouldNotifyMessage({
          prefs: nApi.prefs,
          permission: nApi.permission,
          message: latest,
          activeWxId: activeRef.current?.wxId,
          tabVisible,
          windowFocused,
          notifiedIds: new Set<number>(),
          demo: statusRef.current?.demo,
          miniApp,
        })
        if (!allowed) return
        const contact = knownContacts.current.get(wxId)
        const formatted = formatNotificationContent(latest, contact)
        try {
          const desktopNotice = new Notification(formatted.title, {
            body: formatted.body,
            icon: '/icons/icon-192.png',
            tag: formatted.tag,
            silent: !nApi.prefs.sound,
          })
          desktopNotice.onclick = () => {
            window.focus()
            ensureChatRef.current?.()
            const target: Contact = knownContacts.current.get(wxId) || {
              wxId,
              name: formatted.title,
              nickname: '',
              kind: wxId.endsWith('@chatroom') ? 'group' : 'contact',
              lastActivity: latest.timestamp,
              lastSequence: 0,
              lastBody: formatted.body,
              lastType: latest.type,
              unsyncedCount: 0,
              hasAvatar: Boolean(latest.senderHasAvatar),
            }
            selectContact(target)
            desktopNotice.close()
          }
          if (nApi.prefs.sound) playNotificationChime()
        } catch { /* ignore notification dispatch errors */ }
      }).catch(() => undefined)
    })
    return () => {controller.abort(); unsubscribe()}
  }, [token, events, visible, miniApp, selectContact])

  useEffect(() => {
    const controller = new AbortController()
    const queue = createRefreshQueue(async () => {
      const result = await messagesApi.status(token, controller.signal)
      if (!controller.signal.aborted) {setStatus(result); setError('')}
    }, e => {if (!controller.signal.aborted) {setError(messageError(e)); onAuthError(e)}})
    const unsubscribe = events.subscribe(event => {
      if (event.event === 'ready' || event.data.type === 'status') queue.schedule()
    })
    queue.flush()
    return () => {controller.abort(); queue.dispose(); unsubscribe()}
  }, [token, reload, onAuthError, events])

  useEffect(() => {
    if (status?.demo || (status && !status.available)) {
      setBlockedWxIds(new Set())
      return
    }
    const controller = new AbortController()
    const loadBlacklist = () => {
      void messagesApi.blacklist(token, controller.signal).then(res => {
        if (controller.signal.aborted) return
        setBlockedWxIds(new Set((res.blacklist || []).map(item => item.wxid)))
      }).catch(() => undefined)
    }
    loadBlacklist()
    const unsubscribe = events.subscribe(event => {
      if (event.event === 'ready') loadBlacklist()
    })
    return () => {controller.abort(); unsubscribe()}
  }, [token, reload, status?.available, status?.demo, events])

  useEffect(() => {
    if (status?.demo || (status && !status.available)) {
      setPendingFriendRequests([])
      return
    }
    const controller = new AbortController()
    const loadFriendRequests = () => {
      void messagesApi.friendRequests(token, controller.signal).then(res => {
        if (controller.signal.aborted) return
        setPendingFriendRequests(res.requests || [])
      }).catch(() => undefined)
    }
    loadFriendRequests()
    const unsubscribe = events.subscribe(event => {
      if (event.event === 'ready' || event.data.type === 'contacts') loadFriendRequests()
    })
    return () => {controller.abort(); unsubscribe()}
  }, [token, reload, status?.available, status?.demo, events])

  const handleFriendRequestAction = useCallback(async (req: PendingFriendRequest, action: 'accept' | 'dismiss') => {
    if (friendReqBusyToken) return
    setFriendReqBusyToken(req.token)
    try {
      if (action === 'accept') {
        await messagesApi.acceptFriendRequest(token, req.token)
        setRefreshFeedback({
          kind: 'success',
          message: tr('已通过「{name}」的好友申请', 'Accepted friend request from "{name}"', {name: req.nickname || req.fromUsername}),
        })
      } else {
        await messagesApi.dismissFriendRequest(token, req.token)
        setRefreshFeedback({
          kind: 'success',
          message: tr('已忽略「{name}」的好友申请', 'Dismissed friend request from "{name}"', {name: req.nickname || req.fromUsername}),
        })
      }
      setPendingFriendRequests(prev => prev.filter(item => item.token !== req.token))
      events.emit({event: 'change', data: {type: 'contacts'}})
    } catch (e) {
      onAuthError(e)
      setRefreshFeedback({kind: 'error', message: messageError(e)})
    } finally {
      setFriendReqBusyToken(null)
    }
  }, [token, friendReqBusyToken, events, onAuthError])

  const handleTogglePin = useCallback((contact: Contact) => {
    setPinnedWxIds(prev => {
      const next = prev.includes(contact.wxId)
        ? prev.filter(id => id !== contact.wxId)
        : [contact.wxId, ...prev]
      writePinnedChats(next)
      return next
    })
  }, [])

  const handleToggleUnread = useCallback((contact: Contact) => {
    setUnreadByWxId(prev => {
      const next = {...prev}
      if (next[contact.wxId]) {
        delete next[contact.wxId]
      } else {
        next[contact.wxId] = 1
      }
      return next
    })
  }, [])

  const handleOpenInfo = useCallback((contact: Contact) => {
    selectContact(contact)
    setDrawerOpen(true)
  }, [selectContact])

  const handleCopyWxId = useCallback((contact: Contact) => {
    void copyTextToClipboard(contact.wxId, '').then(ok => {
      if (ok) {
        setRefreshFeedback({
          kind: 'success',
          message: tr('已复制 wxId：{id}', 'Copied wxId: {id}', {id: contact.wxId}),
        })
      } else {
        setRefreshFeedback({
          kind: 'error',
          message: tr('复制失败，请手动复制。', 'Copy failed. Please copy manually.'),
        })
      }
    })
  }, [])

  const handleToggleBlock = useCallback(async (contact: Contact) => {
    if (statusRef.current?.demo || blockBusyWxId) return
    const wasBlocked = blockedWxIdsRef.current.has(contact.wxId)
    setBlockBusyWxId(contact.wxId)
    try {
      if (wasBlocked) {
        await messagesApi.removeBlacklist(token, contact.wxId)
        setBlockedWxIds(prev => {
          const next = new Set(prev)
          next.delete(contact.wxId)
          return next
        })
        setRefreshFeedback({
          kind: 'success',
          message: tr('已取消屏蔽「{name}」', 'Unblocked "{name}"', {name: contact.name || contact.wxId}),
        })
      } else {
        await messagesApi.addBlacklist(token, {
          wxid: contact.wxId,
          name: contact.name || contact.nickname || contact.wxId,
          kind: blacklistKindForContact(contact),
          source: 'webui',
        })
        setBlockedWxIds(prev => {
          const next = new Set(prev)
          next.add(contact.wxId)
          return next
        })
        setRefreshFeedback({
          kind: 'success',
          message: tr('已屏蔽「{name}」的消息（停止转发并静音）', 'Blocked "{name}" (forwarding & alerts muted)', {name: contact.name || contact.wxId}),
        })
      }
    } catch (e) {
      onAuthError(e)
      setRefreshFeedback({kind: 'error', message: messageError(e)})
    } finally {
      setBlockBusyWxId(null)
    }
  }, [token, blockBusyWxId, onAuthError])

  const handleContactRenamed = useCallback((wxId: string, newName: string) => {
    setContacts(prev => prev.map(c => c.wxId === wxId ? {...c, name: newName} : c))
    setActive(prev => prev && prev.wxId === wxId ? {...prev, name: newName} : prev)
    events.emit({event: 'change', data: {type: 'contacts'}})
  }, [events])

  const handleContactRemoved = useCallback((wxId: string, notice?: string) => {
    setContacts(prev => prev.filter(c => c.wxId !== wxId))
    setActive(prev => prev?.wxId === wxId ? null : prev)
    setDrawerOpen(open => activeRef.current?.wxId === wxId ? false : open)
    setPinnedWxIds(prev => {
      if (!prev.includes(wxId)) return prev
      const next = prev.filter(id => id !== wxId)
      writePinnedChats(next)
      return next
    })
    setUnreadByWxId(prev => {
      if (!prev[wxId]) return prev
      const next = {...prev}
      delete next[wxId]
      return next
    })
    setBlockedWxIds(prev => {
      if (!prev.has(wxId)) return prev
      const next = new Set(prev)
      next.delete(wxId)
      return next
    })
    if (notice) setRefreshFeedback({kind: 'success', message: notice})
    events.emit({event: 'change', data: {type: 'contacts'}})
  }, [events])

  useEffect(() => {
    directoryCache.current.clear()
    directoryRevision.current++
  }, [token, query, reload, status?.available])

  useEffect(() => events.subscribe(event => {
    if (event.event === 'ready' || event.data.type === 'contacts') {
      directoryCache.current.clear()
      directoryRevision.current++
    }
  }), [events])

  // Counts cover every category for the current search, independent of the
  // expanded category, ordering, or page. Keep them visible while rows reload.
  useEffect(() => {
    setCounts(undefined)
  }, [token, query, status?.available])

  useEffect(()=>{
    if(refreshFeedback?.kind!=='success')return
    const timer=window.setTimeout(()=>setRefreshFeedback(null),5000)
    return()=>window.clearTimeout(timer)
  },[refreshFeedback])

  useEffect(() => {
    refreshInProgress.current=false;setRefreshing(false);setRefreshFeedback(null)
    if (status && !status.available) return
    const controller = new AbortController()
    contactRequests.current = controller
    const generation = ++contactGeneration.current
    const directory = order === 'letter'
    const cached = directory ? directoryCache.current.get(kind) : undefined
    const collapsed = directory && kind === 'all'
    const swrDefault = !directory && !query && kind === 'all' ? readCachedContacts() : []
    const initialList = cached?.contacts || (swrDefault.length ? swrDefault : [])
    setLoading(!cached && !collapsed && initialList.length === 0)
    if (cached || swrDefault.length === 0) setContacts(initialList)
    setError(''); setHasMore(cached?.hasMore || false); setMoreBusy(false)
    setOffset(cached?.offset || 0)
    contactOffset.current = cached?.offset || 0
    let initial = !cached, manualQueued = false
    let inFlight:AbortController|undefined, initialTimer:number|undefined
    const current = ()=>!controller.signal.aborted && generation===contactGeneration.current
    const queue = createRefreshQueue(async () => {
      const manual = manualQueued;manualQueued=false
      const revision = directoryRevision.current, loadedOffset = contactOffset.current
      const request = new AbortController()
      inFlight=request
      const abort = ()=>request.abort()
      controller.signal.addEventListener('abort',abort,{once:true})
      let timedOut = false
      const deadline=window.setTimeout(()=>{timedOut=true;request.abort()},30000)
      try {
        const first = await messagesApi.contacts(token, query, kind, 0, request.signal, order)
        if(timedOut)throw new Error('Contact refresh timed out')
        if (!current() || request.signal.aborted) return
        const refreshed = [...first.contacts]
        let page = first
        // A manual refresh replaces every loaded page, not just the first 60
        // records. Keep the existing rows/counts until the whole window succeeds.
        while (!initial && page.hasMore && page.offset > 0 && page.offset < loadedOffset) {
          const next = await messagesApi.contacts(token, query, kind, page.offset, request.signal, order)
          if(timedOut)throw new Error('Contact refresh timed out')
          if (!current() || request.signal.aborted) return
          refreshed.push(...next.contacts)
          if (next.offset <= page.offset) break
          page = next
        }
        const contacts = [...new Map(refreshed.map(contact=>[contact.wxId,contact])).values()]
        initial=false
        contactsRevision.current++
        setContacts(contacts);setCounts(first.countsScope==='cached'?first.counts:undefined)
        if (!directory && !query && kind === 'all' && !statusRef.current?.demo) {
          writeCachedContacts(contacts)
        }
        setOffset(page.offset);contactOffset.current=page.offset;setHasMore(page.hasMore);setLoading(false)
        if (directory && revision === directoryRevision.current) directoryCache.current.set(kind, {contacts, offset:page.offset, hasMore:page.hasMore})
        setError('')
        if(manual){refreshAvatars();setRefreshFeedback({kind:'success',message:tr('已重新读取服务端缓存（{time}）', 'Refreshed server cache ({time})', {time: new Date().toLocaleTimeString()})})}
      } catch(e) {
        if(current() && (!request.signal.aborted || timedOut)) {
          const detail=timedOut?tr('请求超过 30 秒，请稍后重试。', 'Request timed out after 30s. Please try again.'):messageError(e)
          if(manual)setRefreshFeedback({kind:'error',message:tr('刷新失败：{detail} 已保留原列表。', 'Refresh failed: {detail} Keeping existing list.', {detail})})
          else if(!manualQueued)setError(detail)
          setLoading(false);onAuthError(e)
        }
      } finally {
        window.clearTimeout(deadline);controller.signal.removeEventListener('abort',abort)
        if(inFlight===request)inFlight=undefined
        if(manual && current()){refreshInProgress.current=false;setRefreshing(false)}
      }
    }, e => {if(current()){setError(messageError(e));setLoading(false);onAuthError(e)}})
    const manualRefresh = ()=>{
      if(!current() || refreshInProgress.current)return
      refreshInProgress.current=true;manualQueued=true
      setRefreshing(true);setRefreshFeedback(null)
      directoryCache.current.clear();directoryRevision.current++
      // Supersede a background load rather than report its old response as a
      // successful click. The queue starts one fresh request after cancellation.
      inFlight?.abort();window.clearTimeout(initialTimer);queue.flush()
    }
    refreshContacts.current=manualRefresh
    const unsubscribe = events.subscribe(event => {
      if (event.event === 'ready' || event.data.type === 'contacts' || (!directory && event.data.type === 'messages')) queue.schedule()
    })
    // Collapsing needs no rows; loaded categories restore their entire paged window.
    initialTimer = !cached && (!collapsed || !directoryCache.current.size)
      ? window.setTimeout(queue.flush, query ? 250 : 0) : undefined
    return () => {
      controller.abort();queue.dispose();unsubscribe();window.clearTimeout(initialTimer);contactGeneration.current++
      if(refreshContacts.current===manualRefresh)refreshContacts.current=null
    }
  }, [token, query, kind, order, reload, status?.available, onAuthError, events, refreshAvatars])

  const more = async () => {
    if (moreBusyRef.current || refreshInProgress.current) return
    const generation = contactGeneration.current
    const signal = contactRequests.current?.signal
    const revision = directoryRevision.current
    const listRevision = contactsRevision.current
    moreBusyRef.current = true
    setMoreBusy(true)
    try {
      const page = await messagesApi.contacts(token, query, kind, offset, signal, order)
      if (signal?.aborted || generation !== contactGeneration.current) return
      if (listRevision !== contactsRevision.current) return
      if (order === 'letter' && revision !== directoryRevision.current) return
      const previous = directoryCache.current.get(kind)?.contacts || contacts
      const merged = [...new Map([...previous, ...page.contacts].map(contact => [contact.wxId, contact])).values()]
      setContacts(current => order === 'letter' ? merged : [...new Map([...current, ...page.contacts].map(contact => [contact.wxId, contact])).values()]); setOffset(page.offset); contactOffset.current = page.offset; setHasMore(page.hasMore)
      if (order === 'letter' && revision === directoryRevision.current) directoryCache.current.set(kind, {contacts:merged, offset:page.offset, hasMore:page.hasMore})
      setCounts(page.countsScope==='cached'?page.counts:undefined)
    } catch (e) {if (!signal?.aborted && generation === contactGeneration.current) {setError(messageError(e)); onAuthError(e)}}
    finally {moreBusyRef.current = false; if (generation === contactGeneration.current) setMoreBusy(false)}
  }

  const pinnedSet = useMemo(() => new Set(pinnedWxIds), [pinnedWxIds])

  const renderContact = (contact:Contact)=>{
    const isSelected = active?.wxId===contact.wxId
    const isContextTarget = contextMenu?.contact.wxId === contact.wxId
    const isPinned = pinnedSet.has(contact.wxId)
    const isBlocked = blockedWxIds.has(contact.wxId)
    const unread = unreadByWxId[contact.wxId] || 0
    const openContext = (e: React.MouseEvent) => {
      e.preventDefault()
      setContextMenu({contact, x: e.clientX, y: e.clientY})
    }
    if (view === 'directory') {
      return (
        <button
          key={contact.wxId}
          type="button"
          aria-pressed={isSelected}
          aria-label={contact.name || contact.wxId}
          className={cn(
            'flex min-h-[40px] w-full cursor-pointer select-none items-center gap-2.5 rounded-[10px] px-2.5 py-1.5 text-left transition-colors',
            isSelected
              ? 'bg-[var(--cf-message-bg)] font-medium text-foreground'
              : isContextTarget
                ? 'bg-foreground/[0.06] text-foreground ring-1 ring-primary/40'
                : 'text-foreground hover:bg-[var(--cf-message-bg)]/60',
          )}
          onClick={()=>selectContact(contact)}
          onContextMenu={openContext}
        >
          <ContactAvatar token={token} wxId={contact.wxId} name={contact.name} available={contact.hasAvatar} group={contact.kind==='group'} className="size-7 rounded-full" />
          <span className={cn('min-w-0 flex-1 truncate text-[13.5px] leading-snug text-foreground', isSelected ? 'font-semibold' : 'font-medium')}>{contact.name || contact.wxId}</span>
          {isBlocked && (
            <span title={t('已屏蔽消息', 'Messages blocked')} className="shrink-0 text-muted-foreground/75">
              <BellOff className="size-3.5" />
            </span>
          )}
        </button>
      )
    }

    const preview = splitConversationPreview(contact)
    const mutedBadge = contact.kind === 'group' || isOfficialOrServiceContact(contact) || isBlocked
    const tag = contact.kind === 'group'
      ? {label: t('群聊', 'GROUP'), cls: 'bg-emerald-500/15 text-emerald-700 dark:bg-emerald-400/20 dark:text-emerald-300'}
      : contact.category === 'official'
        ? {label: t('公众号', 'OFFICIAL'), cls: 'bg-amber-500/15 text-amber-700 dark:bg-amber-400/20 dark:text-amber-300'}
        : contact.category === 'service'
          ? {label: t('服务号', 'SERVICE'), cls: 'bg-amber-500/15 text-amber-700 dark:bg-amber-400/20 dark:text-amber-300'}
          : contact.category === 'enterprise'
            ? {label: t('企业', 'WORK'), cls: 'bg-sky-500/15 text-sky-700 dark:bg-sky-400/20 dark:text-sky-300'}
            : null

    const inlineSender = Boolean(preview.sender && tag)

    return (
      <button
        key={contact.wxId}
        type="button"
        data-selected={isSelected ? 'true' : undefined}
        data-pinned={isPinned ? 'true' : undefined}
        aria-pressed={isSelected}
        aria-label={contact.name || contact.wxId}
        className={cn(
          'wx-chat-row flex w-full cursor-pointer select-none items-center gap-3.5 rounded-[12px] px-2.5 text-left transition-[background-color,color,box-shadow] duration-150',
          isSelected
            ? 'text-[color:var(--cf-selection-fg)]'
            : isContextTarget
              ? 'bg-foreground/[0.06] text-foreground ring-1 ring-primary/40'
              : isPinned
                ? 'bg-foreground/[0.025] text-foreground hover:bg-foreground/[0.055]'
                : 'text-foreground hover:bg-foreground/[0.045]',
        )}
        onClick={()=>selectContact(contact)}
        onContextMenu={openContext}
      >
        <ContactAvatar
          token={token}
          wxId={contact.wxId}
          name={contact.name}
          available={contact.hasAvatar}
          group={contact.kind==='group'}
          className="size-[54px] shrink-0 rounded-full text-base ring-0"
        />
        <span className="wx-chat-row-body flex min-h-[76px] min-w-0 flex-1 flex-col justify-center gap-0.5 border-b border-border/60 py-2.5">
          <span className="flex items-baseline justify-between gap-2">
            <span className="flex min-w-0 flex-1 items-center gap-1">
              <span className={cn('truncate text-[14px] font-semibold leading-[1.25]', isSelected ? 'text-[color:var(--cf-selection-fg)]' : 'text-foreground')}>
                {contact.name || contact.wxId}
              </span>
              {isBlocked && (
                <span
                  title={t('已屏蔽消息', 'Messages blocked')}
                  aria-label={t('已屏蔽消息', 'Messages blocked')}
                  className={cn('inline-flex shrink-0 items-center', isSelected ? 'text-[color:var(--cf-selection-fg)] opacity-75' : 'text-muted-foreground/75')}
                >
                  <BellOff className="size-3" />
                </span>
              )}
            </span>
            <span className={cn('inline-flex shrink-0 items-center gap-1 text-[12px] leading-[1.25] tabular-nums', isSelected ? 'text-[color:var(--cf-selection-fg)] opacity-80' : 'text-muted-foreground')}>
              {isPinned && (
                <Pin
                  aria-label={t('已置顶', 'Pinned')}
                  className={cn('size-3 shrink-0 rotate-45', isSelected ? 'text-[color:var(--cf-selection-fg)] opacity-85' : 'text-primary/80')}
                />
              )}
              {contact.lastActivity>0 && (
                <>
                  {contact.lastDirection === 'outgoing' && (
                    <Check className={cn('size-3 shrink-0', isSelected ? 'text-[color:var(--cf-selection-fg)] opacity-90' : 'text-primary')} />
                  )}
                  <span>{formatConversationTime(contact.lastActivity)}</span>
                </>
              )}
            </span>
          </span>
          {preview.sender && !inlineSender && (
            <span className={cn('wx-chat-row-sender-line truncate text-[13px] font-medium leading-[1.3]', isSelected ? 'text-[color:var(--cf-selection-fg)] opacity-95' : 'text-foreground/90')}>
              {preview.sender}
            </span>
          )}
          <span className="flex items-end justify-between gap-2">
            <span className="flex min-w-0 flex-1 flex-col gap-1">
              <span
                className={cn(
                  'wx-chat-row-preview min-w-0 text-[13px] leading-[1.32]',
                  isSelected ? 'text-[color:var(--cf-selection-fg)] opacity-80' : 'text-muted-foreground',
                  preview.sender || tag ? 'truncate' : 'line-clamp-2',
                )}
              >
                {inlineSender && (
                  <span className={cn('mr-1 font-medium', isSelected ? 'text-[color:var(--cf-selection-fg)] opacity-95' : 'text-foreground/85')}>
                    {preview.sender}
                  </span>
                )}
                {preview.text || '\u00A0'}
              </span>
              {tag && (
                <span className="wx-chat-row-tag flex items-center">
                  <span
                    className={cn(
                      'inline-flex h-[16px] items-center rounded-[4px] px-1.5 text-[10px] font-semibold leading-none tracking-wide',
                      isSelected ? 'bg-[var(--cf-selection-fg)]/15 text-[color:var(--cf-selection-fg)]' : tag.cls,
                    )}
                  >
                    {tag.label}
                  </span>
                </span>
              )}
            </span>
            {unread > 0 && (
              layout.unreadStyle === 'dot' ? (
                <span
                  aria-label={t('{n} 条未读消息', '{n} unread messages', {n: unread})}
                  title={t('{n} 条未读消息', '{n} unread messages', {n: unread})}
                  className={cn(
                    'mb-1 size-2.5 shrink-0 rounded-full',
                    isSelected
                      ? 'bg-[var(--cf-selection-fg)]'
                      : mutedBadge
                        ? 'bg-muted-foreground/45'
                        : 'bg-primary',
                  )}
                />
              ) : (
                <span
                  aria-label={t('{n} 条未读消息', '{n} unread messages', {n: unread})}
                  className={cn(
                    'mb-0.5 flex h-[20px] min-w-[20px] shrink-0 items-center justify-center rounded-full px-1.5 text-[11.5px] font-semibold leading-none tabular-nums',
                    isSelected
                      ? 'bg-[var(--cf-selection-fg)] text-[color:var(--cf-selection-bg)]'
                      : mutedBadge
                        ? 'bg-muted-foreground/35 text-white dark:bg-muted-foreground/35 dark:text-foreground'
                        : 'bg-primary text-primary-foreground',
                  )}
                >
                  {unread > 99 ? '99+' : unread}
                </span>
              )
            )}
          </span>
        </span>
      </button>
    )
  }
  const foldOfficialInChats = view === 'chats' && preferences.foldOfficialAccounts
  const visibleContacts = contacts.filter(contact => {
    if (!isContactVisible(contact, preferences)) return false
    if (view !== 'chats') return true
    if (chatFilter === 'official') return isOfficialOrServiceContact(contact)
    if (chatFilter === 'unread') return (unreadByWxId[contact.wxId] || 0) > 0
    if (chatFilter === 'group') return contact.kind === 'group'
    if (chatFilter === 'contact') {
      if (contact.kind === 'group') return false
      if (foldOfficialInChats && !query.trim() && isOfficialOrServiceContact(contact)) return false
      return true
    }
    if (foldOfficialInChats && !query.trim() && isOfficialOrServiceContact(contact)) return false
    return true
  })
  const orderedVisibleContacts = view === 'chats' && pinnedWxIds.length > 0
    ? [...visibleContacts].sort((a, b) => {
        const ai = pinnedWxIds.indexOf(a.wxId)
        const bi = pinnedWxIds.indexOf(b.wxId)
        if (ai !== -1 && bi !== -1) return ai - bi
        if (ai !== -1) return -1
        if (bi !== -1) return 1
        return 0
      })
    : visibleContacts
  const contactRows = <>{loading?<div className="flex justify-center p-6"><Spinner /></div>:!orderedVisibleContacts.length?<Placeholder title={view==='directory'?t('暂无匹配的缓存记录', 'No cached matches'):chatFilter==='official'?t('暂无公众号与服务号', 'No official accounts'):t('暂无可见会话', 'No visible chats')} detail={chatFilter==='unread'?t('目前没有未读消息。', 'No unread messages.'):status?.directoryAvailable?undefined:t('联系人目录尚未加载。', 'Contact directory not loaded yet.')} />:view==='directory'?<LetterContacts contacts={orderedVisibleContacts} renderContact={renderContact} />:orderedVisibleContacts.map(renderContact)}
    <InfiniteScrollSentinel hasMore={hasMore} loading={moreBusy || loading || refreshing} onLoadMore={() => void more()} />
  </>
  const liveBadge = <ConnectionBadge state={connection} />
  if (status && !status.available && !settingsOpen) return <div className="flex h-full flex-col gap-4 bg-background p-4"><div className="flex items-center gap-2">{controls}{liveBadge}</div>{error && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}<Placeholder title={t('消息服务未连接', 'Messaging service unavailable')} detail={t('启动服务后即可收发消息，也可进入设置完成连接配置。', 'Start the service to send/receive messages, or open Settings to configure connections.')} /><div className="flex items-center gap-2"><Button variant="outline" className="rounded-xl" onClick={() => setReload(value => value + 1)}><RefreshCw /> {t('刷新', 'Refresh')}</Button>{onManage && <Button variant="secondary" className="rounded-xl" onClick={onManage}><Settings /> {t('打开设置', 'Open Settings')}</Button>}</div></div>

  const mobileBottomNav = (
    <nav
      aria-label={t('移动端导航', 'Mobile navigation')}
      className="flex shrink-0 items-center border-t border-border bg-sidebar px-2 pt-1.5 pb-[max(0.5rem,env(safe-area-inset-bottom))] md:hidden"
    >
      <button
        type="button"
        data-nav-item="chats"
        onClick={() => {onEnsureChatView?.(); setMomentsView(false); setView('chats')}}
        className={cn('relative flex flex-1 cursor-pointer select-none flex-col items-center gap-0.5 rounded-xl py-1 text-[11px] transition-all duration-150 active:scale-95', !settingsOpen && !momentsView && view === 'chats' ? 'font-medium text-primary' : 'text-muted-foreground hover:text-foreground')}
      >
        <span className="relative">
          <MessageSquare className="size-4" />
          {totalUnread > 0 && (
            <span className="absolute -right-2.5 -top-1.5 flex h-3.5 min-w-3.5 items-center justify-center rounded-full bg-primary px-1 text-[9px] font-semibold tabular-nums text-primary-foreground">
              {totalUnread > 99 ? '99+' : totalUnread}
            </span>
          )}
        </span>
        <span>{t('聊天', 'Chats')}</span>
      </button>
      <button
        type="button"
        data-nav-item="directory"
        onClick={() => {onEnsureChatView?.(); setMomentsView(false); setView('directory')}}
        className={cn('flex flex-1 cursor-pointer select-none flex-col items-center gap-0.5 rounded-xl py-1 text-[11px] transition-all duration-150 active:scale-95', !settingsOpen && !momentsView && view === 'directory' ? 'font-medium text-primary' : 'text-muted-foreground hover:text-foreground')}
      >
        <Users className="size-4" />
        <span>{t('通讯录', 'Directory')}</span>
      </button>
      <button
        type="button"
        data-nav-item="moments"
        onClick={() => {onEnsureChatView?.(); setMomentsView(true)}}
        className={cn('flex flex-1 cursor-pointer select-none flex-col items-center gap-0.5 rounded-xl py-1 text-[11px] transition-all duration-150 active:scale-95', !settingsOpen && momentsView ? 'font-medium text-primary' : 'text-muted-foreground hover:text-foreground')}
      >
        <Compass className="size-4" />
        <span>{t('朋友圈', 'Moments')}</span>
      </button>
      <button
        type="button"
        data-nav-item="settings"
        onClick={() => {setMomentsView(false); settingsOpen ? onEnsureChatView?.() : onManage?.()}}
        className={cn('flex flex-1 cursor-pointer select-none flex-col items-center gap-0.5 rounded-xl py-1 text-[11px] transition-all duration-150 active:scale-95', settingsOpen ? 'font-medium text-primary' : 'text-muted-foreground hover:text-foreground')}
      >
        <Settings className="size-4" />
        <span>{t('设置', 'Settings')}</span>
      </button>
    </nav>
  )

  const isRailNav = layout.navigation === 'rail'
  const isSidebarNav = layout.navigation === 'sidebar'
  const isTopNav = layout.navigation === 'top'
  const isRightSidebar = layout.sidebarPosition === 'right'

  const desktopTopNav = isTopNav ? (
    <header aria-label={t('顶部导航', 'Top navigation')} className="wx-top-nav hidden h-12 shrink-0 items-center justify-between gap-3 border-b border-border bg-sidebar px-4 select-none md:flex">
      <div className="flex items-center gap-3">
        <button
          type="button"
          data-nav-item="account"
          onClick={() => !status?.demo && openAccountDialog('wechat')}
          className="relative flex size-8 cursor-pointer items-center justify-center rounded-full bg-[var(--cf-ink)] text-[var(--cf-ink-foreground)] transition-opacity hover:opacity-90"
          title={status?.wechatOnline ? t('账号与连接管理', 'Accounts & Connections') : t('点击登录微信', 'Sign in to WeChat')}
          aria-label={t('账号与连接管理', 'Accounts & Connections')}
        >
          <CfBrandLogo className="size-4" />
          <span
            aria-hidden="true"
            className={cn(
              'absolute -bottom-0.5 -right-0.5 size-2.5 rounded-full ring-2 ring-sidebar',
              connection === 'connected' && status?.wechatOnline ? 'bg-success' : 'bg-warning',
            )}
          />
        </button>
        <div className="flex items-center gap-1 rounded-lg bg-foreground/[0.04] p-0.5">
          <button
            type="button"
            data-nav-item="chats"
            onClick={() => {onEnsureChatView?.(); setMomentsView(false); setView('chats'); if (focused) toggleFocus()}}
            className={cn(
              'relative flex h-7 cursor-pointer items-center gap-1.5 rounded-md px-3 text-xs font-medium transition-colors',
              !settingsOpen && !momentsView && view === 'chats'
                ? 'bg-background text-foreground shadow-xs'
                : 'text-muted-foreground hover:text-foreground',
            )}
          >
            <MessageSquare className="size-3.5" />
            <span>{t('聊天', 'Chats')}</span>
            {totalUnread > 0 && (
              <span className="ml-0.5 flex h-4 min-w-4 items-center justify-center rounded-full bg-primary px-1 text-[10px] font-semibold tabular-nums text-primary-foreground">
                {totalUnread > 99 ? '99+' : totalUnread}
              </span>
            )}
          </button>
          <button
            type="button"
            data-nav-item="directory"
            onClick={() => {onEnsureChatView?.(); setMomentsView(false); setView('directory'); if (focused) toggleFocus()}}
            className={cn(
              'flex h-7 cursor-pointer items-center gap-1.5 rounded-md px-3 text-xs font-medium transition-colors',
              !settingsOpen && !momentsView && view === 'directory'
                ? 'bg-background text-foreground shadow-xs'
                : 'text-muted-foreground hover:text-foreground',
            )}
          >
            <Users className="size-3.5" />
            <span>{t('通讯录', 'Directory')}</span>
          </button>
          <button
            type="button"
            data-nav-item="moments"
            onClick={() => {onEnsureChatView?.(); setMomentsView(true)}}
            className={cn(
              'flex h-7 cursor-pointer items-center gap-1.5 rounded-md px-3 text-xs font-medium transition-colors',
              !settingsOpen && momentsView
                ? 'bg-background text-foreground shadow-xs'
                : 'text-muted-foreground hover:text-foreground',
            )}
          >
            <Compass className="size-3.5" />
            <span>{t('朋友圈', 'Moments')}</span>
          </button>
        </div>
      </div>
      <div className="flex items-center gap-1">
        {notifications && (
          <span data-nav-item="notifications" className="inline-flex">
            <NotificationSettingsDialog notifications={notifications} />
          </span>
        )}
        <span data-nav-item="theme" className="inline-flex">
          <ThemeToggle
            theme={theme}
            onToggle={onToggleTheme}
            variant="ghost"
            size="icon"
            iconClassName="size-4"
            aria-label={t('切换主题', 'Toggle theme')}
            className="size-8 rounded-lg text-muted-foreground hover:bg-muted hover:text-foreground"
          />
        </span>
        {onManage && (
          <Button
            variant="ghost"
            size="icon"
            data-nav-item="settings"
            aria-label={t('打开管理设置', 'Open settings')}
            aria-pressed={settingsOpen}
            title={t('设置', 'Settings')}
            onClick={() => {setMomentsView(false); settingsOpen ? onEnsureChatView?.() : onManage()}}
            className={cn(
              'size-8 rounded-lg text-muted-foreground hover:bg-muted hover:text-foreground',
              settingsOpen && 'bg-primary/12 text-primary',
            )}
          >
            <Settings className="size-4" />
          </Button>
        )}
        <Button
          variant="ghost"
          size="icon"
          data-nav-item="logout"
          aria-label={t('退出登录', 'Sign out')}
          title={t('退出登录', 'Sign out')}
          onClick={handleLogout}
          className="size-8 rounded-lg text-muted-foreground hover:bg-muted hover:text-destructive"
        >
          <LogOut className="size-4" />
        </Button>
      </div>
    </header>
  ) : null

  const desktopSidebarFooter = isSidebarNav ? (
    <div className="wx-sidebar-nav hidden shrink-0 flex-col gap-1.5 border-t border-border/70 px-2.5 py-2 md:flex">
      {/* Group 1: Primary 3 views (Chats / Directory / Moments) */}
      <div className="flex items-center gap-1 rounded-[9px] bg-foreground/[0.04] p-0.5">
        <button
          type="button"
          data-nav-item="chats"
          aria-label={t('聊天列表', 'Chats')}
          title={t('聊天', 'Chats')}
          aria-pressed={!settingsOpen && !momentsView && view === 'chats'}
          onClick={() => {onEnsureChatView?.(); setMomentsView(false); setView('chats'); if (focused) toggleFocus()}}
          className={cn(
            'relative flex h-7 flex-1 cursor-pointer items-center justify-center gap-1 rounded-[7px] text-xs font-medium transition-colors',
            !settingsOpen && !momentsView && view === 'chats'
              ? 'bg-background text-foreground shadow-xs'
              : 'text-muted-foreground hover:text-foreground',
          )}
        >
          <MessageSquare className="size-3.5" />
          <span>{t('聊天', 'Chats')}</span>
          {totalUnread > 0 && (
            <span className="size-1.5 rounded-full bg-primary" />
          )}
        </button>
        <button
          type="button"
          data-nav-item="directory"
          aria-label={t('通讯录视图', 'Directory')}
          title={t('通讯录', 'Directory')}
          aria-pressed={!settingsOpen && !momentsView && view === 'directory'}
          onClick={() => {onEnsureChatView?.(); setMomentsView(false); setView('directory'); if (focused) toggleFocus()}}
          className={cn(
            'flex h-7 flex-1 cursor-pointer items-center justify-center gap-1 rounded-[7px] text-xs font-medium transition-colors',
            !settingsOpen && !momentsView && view === 'directory'
              ? 'bg-background text-foreground shadow-xs'
              : 'text-muted-foreground hover:text-foreground',
          )}
        >
          <Users className="size-3.5" />
          <span>{t('通讯录', 'Contacts')}</span>
        </button>
        <button
          type="button"
          data-nav-item="moments"
          aria-label={t('朋友圈', 'Moments')}
          title={t('朋友圈', 'Moments')}
          aria-pressed={!settingsOpen && momentsView}
          onClick={() => {onEnsureChatView?.(); setMomentsView(true)}}
          className={cn(
            'flex h-7 flex-1 cursor-pointer items-center justify-center gap-1 rounded-[7px] text-xs font-medium transition-colors',
            !settingsOpen && momentsView
              ? 'bg-background text-foreground shadow-xs'
              : 'text-muted-foreground hover:text-foreground',
          )}
        >
          <Compass className="size-3.5" />
          <span>{t('朋友圈', 'Moments')}</span>
        </button>
      </div>

      {/* Group 2: Account logo + 5 system utility icons (Notify / Theme / Palette / Settings / Logout) */}
      <div className="flex items-center justify-between gap-1 pt-0.5">
        <button
          type="button"
          data-nav-item="account"
          onClick={() => !status?.demo && openAccountDialog('wechat')}
          className="relative flex size-7 cursor-pointer items-center justify-center rounded-full bg-[var(--cf-ink)] text-[var(--cf-ink-foreground)] transition-opacity hover:opacity-90"
          title={status?.wechatOnline ? t('账号与连接管理', 'Accounts & Connections') : t('点击登录微信', 'Sign in to WeChat')}
          aria-label={t('账号与连接管理', 'Accounts & Connections')}
        >
          <CfBrandLogo className="size-3.5" />
          <span
            aria-hidden="true"
            className={cn(
              'absolute -bottom-0.5 -right-0.5 size-2 rounded-full ring-2 ring-sidebar',
              connection === 'connected' && status?.wechatOnline ? 'bg-success' : 'bg-warning',
            )}
          />
        </button>
        <div className="flex items-center gap-0.5">
          {notifications && (
            <span data-nav-item="notifications" className="inline-flex">
              <NotificationSettingsDialog notifications={notifications} />
            </span>
          )}
          <span data-nav-item="theme" className="inline-flex">
            <ThemeToggle
              theme={theme}
              onToggle={onToggleTheme}
              variant="ghost"
              size="icon"
              iconClassName="size-4"
              aria-label={t('切换主题', 'Toggle theme')}
              title={theme === 'dark' ? t('切换浅色主题', 'Switch to light mode') : t('切换深色主题', 'Switch to dark mode')}
              className="size-7 rounded-lg text-muted-foreground hover:bg-muted hover:text-foreground"
            />
          </span>
          {onManage && (
            <Button
              variant="ghost"
              size="icon"
              data-nav-item="settings"
              aria-label={t('打开管理设置', 'Open settings')}
              aria-pressed={settingsOpen}
              title={t('设置', 'Settings')}
              onClick={() => {setMomentsView(false); settingsOpen ? onEnsureChatView?.() : onManage()}}
              className={cn(
                'size-7 rounded-lg text-muted-foreground hover:bg-muted hover:text-foreground',
                settingsOpen && 'bg-primary/12 text-primary',
              )}
            >
              <Settings className="size-4" />
            </Button>
          )}
          <Button
            variant="ghost"
            size="icon"
            data-nav-item="logout"
            aria-label={t('退出登录', 'Sign out')}
            title={t('退出登录', 'Sign out')}
            onClick={handleLogout}
            className="size-7 rounded-lg text-muted-foreground hover:bg-muted hover:text-destructive"
          >
            <LogOut className="size-4" />
          </Button>
        </div>
      </div>
    </div>
  ) : null

  const desktopSidebarReturnBar = isSidebarNav ? (
    <div className="wx-sidebar hidden shrink-0 items-center justify-between border-b border-border bg-sidebar px-4 py-2 md:flex">
      <div className="flex items-center gap-2">
        <Button
          variant="ghost"
          size="sm"
          className="h-8 gap-1.5 rounded-lg px-2.5 text-xs font-medium"
          onClick={() => {onEnsureChatView?.(); setMomentsView(false)}}
        >
          <ArrowLeft className="size-3.5" />
          {t('返回消息', 'Back to Chats')}
        </Button>
        <span className="text-xs font-medium text-muted-foreground">
          {settingsOpen ? t('系统设置', 'Settings') : t('朋友圈', 'Moments')}
        </span>
      </div>
      <div className="flex items-center gap-1">
        <ThemeToggle
          theme={theme}
          onToggle={onToggleTheme}
          variant="ghost"
          size="icon"
          iconClassName="size-4"
          aria-label={t('切换主题', 'Toggle theme')}
          className="size-8 rounded-lg text-muted-foreground hover:bg-muted hover:text-foreground"
        />
        <Button
          variant="ghost"
          size="icon"
          aria-label={t('退出登录', 'Sign out')}
          title={t('退出登录', 'Sign out')}
          onClick={handleLogout}
          className="size-8 rounded-lg text-muted-foreground hover:bg-muted hover:text-destructive"
        >
          <LogOut className="size-4" />
        </Button>
      </div>
    </div>
  ) : null

  const contactsListRef = useRef<Contact[]>([])
  contactsListRef.current = contacts
  const openVisualEditor = useCallback(() => {
    ensureChatRef.current?.()
    setMomentsView(false)
    setView('chats')
    if (!activeRef.current) {
      const first = contactsListRef.current.find(c => !isOfficialOrServiceContact(c)) || contactsListRef.current[0]
      if (first) selectContact(first)
    }
    setPaletteOpen(true)
  }, [selectContact])

  useEffect(() => {
    window.addEventListener('wx2tg:open-visual-editor', openVisualEditor)
    return () => window.removeEventListener('wx2tg:open-visual-editor', openVisualEditor)
  }, [openVisualEditor])

  return <div ref={root} className="wx-stage-root flex h-full min-h-0 min-w-0 flex-col overflow-hidden bg-background" style={{'--chat-list-width':`${listWidth}px`} as CSSProperties}>
    {status?.demo && <Alert className="shrink-0 rounded-none border-x-0 border-t-0 py-2"><AlertDescription>{t('演示模式 · 示例数据预览。', 'Demo mode · Sample data preview.')}</AlertDescription></Alert>}
    <CommandPalette
      open={commandOpen}
      onOpenChange={setCommandOpen}
      token={token}
      contacts={contacts}
      themeSystem={themeSystem}
      onSelectContact={contact => {ensureChatRef.current?.(); setMomentsView(false); selectContact(contact); setView('chats'); if (isOfficialOrServiceContact(contact) && preferences.foldOfficialAccounts) setChatFilter('official'); else if (chatFilter === 'official') setChatFilter('all')}}
      onSwitchView={next => {ensureChatRef.current?.(); setMomentsView(false); setView(next); if (focused) toggleFocus()}}
      onOpenSettings={onManage}
      onOpenPalette={openVisualEditor}
    />
    <ThemePaletteDialog themeSystem={themeSystem} open={paletteOpen} onOpenChange={setPaletteOpen} trigger={false} />
    <ContactContextMenu
      state={contextMenu}
      pinned={Boolean(contextMenu && pinnedSet.has(contextMenu.contact.wxId))}
      unread={contextMenu ? (unreadByWxId[contextMenu.contact.wxId] || 0) : 0}
      blocked={Boolean(contextMenu && blockedWxIds.has(contextMenu.contact.wxId))}
      blockBusy={Boolean(contextMenu && blockBusyWxId === contextMenu.contact.wxId)}
      online={Boolean(status?.wechatOnline) && networkOnline}
      demo={status?.demo}
      onClose={() => setContextMenu(null)}
      onTogglePin={handleTogglePin}
      onToggleUnread={handleToggleUnread}
      onOpenInfo={handleOpenInfo}
      onRename={setRenameTarget}
      onCopyWxId={handleCopyWxId}
      onToggleBlock={contact => {void handleToggleBlock(contact)}}
      onRequestDanger={(contact, action) => setDangerTarget({contact, action})}
    />
    <ContactRenameDialog
      token={token}
      contact={renameTarget}
      onClose={() => setRenameTarget(null)}
      onRenamed={(wxId, newName) => {
        handleContactRenamed(wxId, newName)
        setRefreshFeedback({
          kind: 'success',
          message: tr('已更新为「{name}」', 'Updated to "{name}"', {name: newName}),
        })
      }}
      onAuthError={onAuthError}
    />
    <ContactDangerConfirmDialog
      token={token}
      target={dangerTarget}
      onClose={() => setDangerTarget(null)}
      onRemoved={(contact, action) => {
        handleContactRemoved(
          contact.wxId,
          action === 'quitGroup'
            ? tr('已退出群聊「{name}」', 'Left group "{name}"', {name: contact.name || contact.wxId})
            : tr('已删除好友「{name}」', 'Deleted friend "{name}"', {name: contact.name || contact.wxId}),
        )
      }}
      onAuthError={onAuthError}
    />
    {!status?.demo && (
      <AccountConnectDialog
        open={accountOpen}
        onOpenChange={setAccountOpen}
        initialTab={accountTab}
        token={token}
        events={events}
        onAuthError={onAuthError}
        onStatusUpdated={() => {
          events.emit({event: 'change', data: {type: 'status'}})
          events.emit({event: 'change', data: {type: 'contacts'}})
        }}
        onOpenSettings={onManage}
      />
    )}

    {desktopTopNav}
    <div className="wx-workspace-body flex min-h-0 min-w-0 flex-1 overflow-hidden">
      {/* Column 1: Primary Icon Rail (shown in 3-col 'rail' layout) */}
      {isRailNav && (
      <nav aria-label={t('主导航', 'Main navigation')} className="wx-nav-rail hidden w-[68px] shrink-0 flex-col items-center justify-between border-r border-sidebar-border bg-sidebar py-4 select-none md:flex">
        <div className="flex flex-col items-center gap-4">
          <button
            type="button"
            data-rail-brand="true"
            data-nav-item="account"
            onClick={() => !status?.demo && openAccountDialog('wechat')}
            className="relative flex size-11 cursor-pointer items-center justify-center rounded-full bg-[var(--cf-ink)] text-[var(--cf-ink-foreground)] transition-opacity hover:opacity-90"
            title={status?.wechatOnline ? t('账号与连接管理', 'Accounts & Connections') : t('点击登录微信', 'Sign in to WeChat')}
            aria-label={t('账号与连接管理', 'Accounts & Connections')}
          >
            <CfBrandLogo className="size-6" />
            <span
              aria-hidden="true"
              className={cn(
                'absolute -bottom-0.5 -right-0.5 size-3 rounded-full ring-2 ring-sidebar',
                connection === 'connected' && status?.wechatOnline ? 'bg-success' : 'bg-warning',
              )}
            />
          </button>
          <div className="flex flex-col items-center gap-2">
            <Button
              variant="ghost"
              size="icon"
              data-nav-item="chats"
              aria-label={t('聊天列表', 'Chats')}
              title={t('聊天', 'Chats')}
              aria-pressed={!settingsOpen && !momentsView && view === 'chats'}
              onClick={() => {onEnsureChatView?.(); setMomentsView(false); setView('chats'); if (focused) toggleFocus()}}
              className={cn(
                'relative size-11 rounded-[14px] border border-transparent text-muted-foreground hover:bg-muted hover:text-foreground',
                !settingsOpen && !momentsView && view === 'chats' && 'border-border bg-muted text-foreground',
              )}
            >
              {!settingsOpen && !momentsView && view === 'chats' ? <MessageSquare className="size-[21px]" /> : <CfMessagesOutlined className="size-[21px]" />}
              {totalUnread > 0 && (
                <span className="absolute -right-0.5 -top-0.5 flex h-[18px] min-w-[18px] items-center justify-center rounded-full bg-[var(--cf-ink)] px-1 text-[10px] font-semibold tabular-nums text-[var(--cf-ink-foreground)]">
                  {totalUnread > 99 ? '99+' : totalUnread}
                </span>
              )}
            </Button>
            <Button
              variant="ghost"
              size="icon"
              data-nav-item="directory"
              aria-label={t('通讯录视图', 'Directory')}
              title={t('通讯录', 'Directory')}
              aria-pressed={!settingsOpen && !momentsView && view === 'directory'}
              onClick={() => {onEnsureChatView?.(); setMomentsView(false); setView('directory'); if (focused) toggleFocus()}}
              className={cn(
                'size-11 rounded-[14px] border border-transparent text-muted-foreground hover:bg-muted hover:text-foreground',
                !settingsOpen && !momentsView && view === 'directory' && 'border-border bg-muted text-foreground',
              )}
            >
              <Users className="size-[22px]" />
            </Button>
            <Button
              variant="ghost"
              size="icon"
              data-nav-item="moments"
              aria-label={t('朋友圈', 'Moments')}
              title={t('朋友圈（含本地已保存）', 'Moments (including locally saved)')}
              aria-pressed={!settingsOpen && momentsView}
              onClick={() => {onEnsureChatView?.(); setMomentsView(true)}}
              className={cn(
                'size-11 rounded-[14px] border border-transparent text-muted-foreground hover:bg-muted hover:text-foreground',
                !settingsOpen && momentsView && 'border-border bg-muted text-foreground',
              )}
            >
              <Compass className="size-[21px]" />
            </Button>
          </div>
        </div>
        <div className="flex flex-col items-center gap-1.5">
          {notifications && (
            <span data-nav-item="notifications" className="inline-flex">
              <NotificationSettingsDialog notifications={notifications} rail />
            </span>
          )}
          <span data-nav-item="theme" className="inline-flex">
            <ThemeToggle
              theme={theme}
              onToggle={onToggleTheme}
              variant="ghost"
              size="icon"
              iconClassName="size-[19px]"
              aria-label={t('侧栏切换主题', 'Toggle theme')}
              title={theme === 'dark' ? t('切换浅色主题', 'Switch to light mode') : t('切换深色主题', 'Switch to dark mode')}
              className="size-10 rounded-[12px] text-muted-foreground hover:bg-muted hover:text-foreground"
            />
          </span>
          {onManage && (
            <Button
              variant="ghost"
              size="icon"
              data-nav-item="settings"
              aria-label={t('打开管理设置', 'Open settings')}
              aria-pressed={settingsOpen}
              title={t('设置', 'Settings')}
              onClick={() => {setMomentsView(false); settingsOpen ? onEnsureChatView?.() : onManage()}}
              className={cn(
                'size-10 rounded-[12px] border border-transparent text-muted-foreground hover:bg-muted hover:text-foreground',
                settingsOpen && 'border-border bg-muted text-foreground',
              )}
            >
              <Settings className="size-[19px]" />
            </Button>
          )}
          <Button
            variant="ghost"
            size="icon"
            data-nav-item="logout"
            aria-label={t('侧栏退出', 'Sign out')}
            title={t('退出登录', 'Sign out')}
            onClick={handleLogout}
            className="size-10 rounded-[12px] text-muted-foreground hover:bg-muted hover:text-destructive"
          >
            <LogOut className="size-[19px]" />
          </Button>
        </div>
      </nav>
      )}

      {settingsOpen && settingsPane ? (
        <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
          {desktopSidebarReturnBar}
          <div className="wx-chat-stage flex min-h-0 min-w-0 flex-1 overflow-hidden">{settingsPane}</div>
          {mobileBottomNav}
        </div>
      ) : momentsView ? (
        <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
          {desktopSidebarReturnBar}
          <div className="wx-chat-stage flex min-h-0 min-w-0 flex-1 overflow-hidden">
            <MomentsPanel token={token} contact={active} onAuthError={onAuthError} />
          </div>
          {mobileBottomNav}
        </div>
      ) : (
        <div className="wx-pane-container flex min-h-0 min-w-0 flex-1 overflow-hidden">
      {/* Column 2: Conversation List Pane */}
      <aside aria-label={t('会话侧栏', 'Chat list sidebar')} className={cn('wx-sidebar flex min-h-0 w-full shrink-0 flex-col border-r border-border bg-sidebar md:w-[var(--chat-list-width)]', active && (focused?'hidden':'hidden md:flex'))}>
        <div className={cn('flex shrink-0 flex-col gap-2 border-b border-border/60 px-3 pt-2.5', view === 'chats' && layout.contactFilterStyle === 'tabs' ? 'pb-0' : 'pb-2.5')}>
          {layout.contactHeaderStyle === 'compact' ? (
            <div className="flex items-center gap-1.5">
              <div className="flex items-center gap-1 md:hidden">
                {controls}
                {notifications && <NotificationSettingsDialog notifications={notifications} />}
              </div>
              <div className="relative flex min-w-0 flex-1 items-center">
                <Search className="pointer-events-none absolute left-2.5 size-3.5 text-muted-foreground/80" />
                <Input
                  aria-label={view==='chats'?t('搜索会话', 'Search chats'):t('搜索通讯录', 'Search directory')}
                  placeholder={t('搜索', 'Search')}
                  maxLength={100}
                  value={query}
                  onChange={e => setQuery(e.target.value)}
                  className="h-[32px] rounded-[7px] border border-border/55 bg-foreground/[0.045] pl-8 pr-3 text-[13px] shadow-none placeholder:text-muted-foreground/75 focus-visible:border-primary/40 focus-visible:bg-card focus-visible:ring-0"
                />
              </div>
              <div className="flex shrink-0 items-center">
                <CreateGroupDialog
                  token={token}
                  online={Boolean(status?.wechatOnline) && networkOnline}
                  demo={status?.demo}
                  onCreated={(roomWxId, name) => {
                    const created: Contact = {
                      wxId: roomWxId,
                      name,
                      nickname: name,
                      kind: 'group',
                      category: 'group',
                      hasAvatar: false,
                      lastActivity: Math.floor(Date.now() / 1000),
                      lastSequence: 0,
                      lastBody: '',
                      lastType: 'text',
                      unsyncedCount: 0,
                    }
                    setContacts(prev => [created, ...prev.filter(c => c.wxId !== roomWxId)])
                    selectContact(created)
                    events.emit({event: 'change', data: {type: 'contacts'}})
                  }}
                  onAuthError={onAuthError}
                />
              </div>
            </div>
          ) : (
            <>
              <div className="relative flex h-8 items-center justify-between gap-2">
                <div className="flex items-center gap-1 md:hidden">
                  {controls}
                  {notifications && <NotificationSettingsDialog notifications={notifications} />}
                </div>
                <h1 className="pointer-events-none absolute inset-x-10 truncate text-center text-[15px] font-semibold tracking-tight text-foreground">
                  {view === 'directory' ? t('通讯录', 'Contacts') : t('消息', 'Chats')}
                </h1>
                <div className="ml-auto flex shrink-0 items-center gap-1">
                  <CreateGroupDialog
                    token={token}
                    online={Boolean(status?.wechatOnline) && networkOnline}
                    demo={status?.demo}
                    onCreated={(roomWxId, name) => {
                      const created: Contact = {
                        wxId: roomWxId,
                        name,
                        nickname: name,
                        kind: 'group',
                        category: 'group',
                        hasAvatar: false,
                        lastActivity: Math.floor(Date.now() / 1000),
                        lastSequence: 0,
                        lastBody: '',
                        lastType: 'text',
                        unsyncedCount: 0,
                      }
                      setContacts(prev => [created, ...prev.filter(c => c.wxId !== roomWxId)])
                      selectContact(created)
                      events.emit({event: 'change', data: {type: 'contacts'}})
                    }}
                    onAuthError={onAuthError}
                  />
                </div>
              </div>
              <div className="relative flex items-center">
                <Search className="pointer-events-none absolute left-3 size-3.5 text-muted-foreground/80" />
                <Input
                  aria-label={view==='chats'?t('搜索会话', 'Search chats'):t('搜索通讯录', 'Search directory')}
                  placeholder={t('搜索', 'Search')}
                  maxLength={100}
                  value={query}
                  onChange={e => setQuery(e.target.value)}
                  className="h-[34px] rounded-full border border-border/55 bg-foreground/[0.04] pl-8 pr-4 text-[13px] shadow-none placeholder:text-muted-foreground/75 focus-visible:border-primary/40 focus-visible:bg-card focus-visible:ring-0"
                />
              </div>
            </>
          )}
          {view === 'chats' && layout.contactFilterStyle !== 'hidden' && (
            layout.contactFilterStyle === 'pills' ? (
              <div className="flex items-center gap-1 overflow-x-auto pb-0.5" role="tablist" aria-label={t('会话筛选', 'Filter chats')}>
                {([
                  ['all', t('全部', 'All')],
                  ['unread', t('未读', 'Unread')],
                  ['group', t('群聊', 'Groups')],
                  ['contact', t('私聊', 'Direct')],
                  ['official', t('公众号', 'Official')],
                ] as const).map(([value, label]) => {
                  const activeTab = chatFilter === value
                  return (
                    <button
                      key={value}
                      type="button"
                      role="tab"
                      data-filter-tab={value}
                      aria-selected={activeTab}
                      onClick={() => setChatFilter(value)}
                      className={cn(
                        'h-6 shrink-0 cursor-pointer rounded-full px-2.5 text-[11.5px] font-medium transition-colors',
                        activeTab
                          ? 'bg-primary text-primary-foreground'
                          : 'bg-foreground/[0.05] text-muted-foreground hover:bg-foreground/[0.09] hover:text-foreground',
                      )}
                    >
                      {label}
                    </button>
                  )
                })}
              </div>
            ) : (
              <Tabs value={chatFilter} onValueChange={v => setChatFilter(v as typeof chatFilter)} className="w-full">
                <TabsList ref={filterTabsRef} className="relative h-7 w-full gap-0.5 bg-transparent p-0" aria-label={t('会话筛选', 'Filter chats')}>
                  {([
                    ['all', t('全部', 'All')],
                    ['unread', t('未读', 'Unread')],
                    ['group', t('群聊', 'Groups')],
                    ['contact', t('私聊', 'Direct')],
                    ['official', t('公众号', 'Official')],
                  ] as const).map(([value, label]) => (
                    <TabsTrigger
                      key={value}
                      value={value}
                      data-filter-tab={value}
                      className="relative h-7 flex-1 whitespace-nowrap rounded-none bg-transparent px-1 text-[12px] font-medium text-muted-foreground shadow-none outline-none transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-0 focus-visible:ring-offset-0 data-[state=active]:bg-transparent data-[state=active]:font-semibold data-[state=active]:text-primary data-[state=active]:shadow-none"
                    >
                      {label}
                    </TabsTrigger>
                  ))}
                  {filterIndicator && (
                    <span
                      aria-hidden="true"
                      style={{
                        transform: `translate3d(${filterIndicator.left}px, 0, 0)`,
                        width: `${filterIndicator.width}px`,
                      }}
                      className="pointer-events-none absolute bottom-0 left-0 h-[2px] rounded-full bg-primary transition-[transform,width] duration-200 ease-[cubic-bezier(0.22,1,0.36,1)]"
                    />
                  )}
                </TabsList>
              </Tabs>
            )
          )}
        </div>
        {!status?.demo && !status?.wechatOnline && (
          <div className="flex items-center justify-between gap-2 border-b border-border/75 bg-warning/10 px-3 py-2 text-xs">
            <span className="truncate font-medium text-foreground">{t('微信尚未登录', 'WeChat not signed in')}</span>
            <Button size="sm" className="h-7 shrink-0 rounded-lg px-2.5 text-xs" onClick={() => openAccountDialog('wechat')}>
              <QrCode className="size-3.5" /> {t('扫码登录', 'Sign In')}
            </Button>
          </div>
        )}
        {!status?.demo && pendingFriendRequests.length > 0 && (
          <div className="border-b border-border/75 bg-primary/[0.06] px-3 py-2 text-xs">
            <button
              type="button"
              onClick={() => setFriendReqExpanded(prev => !prev)}
              className="flex w-full cursor-pointer items-center justify-between gap-2 text-left"
            >
              <span className="flex min-w-0 items-center gap-1.5 font-medium text-foreground">
                <UserPlus className="size-3.5 shrink-0 text-primary" />
                <span className="truncate">
                  {t('新的好友申请（{n}）', 'New friend requests ({n})', {n: pendingFriendRequests.length})}
                </span>
              </span>
              <span className="shrink-0 text-[11px] font-medium text-primary">
                {friendReqExpanded ? t('收起', 'Hide') : t('查看', 'Review')}
              </span>
            </button>
            {friendReqExpanded && (
              <div className="mt-2 flex max-h-48 flex-col gap-1.5 overflow-y-auto pr-0.5">
                {pendingFriendRequests.map(req => {
                  const busyReq = friendReqBusyToken === req.token
                  return (
                    <div key={req.token} className="flex flex-col gap-1 rounded-lg border border-border/70 bg-card/90 p-2">
                      <div className="flex items-center justify-between gap-2">
                        <span className="truncate font-medium text-foreground">{req.nickname || req.fromUsername}</span>
                        <div className="flex shrink-0 items-center gap-1">
                          <Button
                            type="button"
                            size="sm"
                            className="h-6 rounded-md px-2 text-[11px]"
                            disabled={Boolean(friendReqBusyToken) || !status?.wechatOnline || !networkOnline}
                            onClick={() => void handleFriendRequestAction(req, 'accept')}
                          >
                            {busyReq ? <Spinner className="size-3" /> : t('同意', 'Accept')}
                          </Button>
                          <Button
                            type="button"
                            size="sm"
                            variant="ghost"
                            className="h-6 rounded-md px-1.5 text-[11px] text-muted-foreground hover:text-foreground"
                            disabled={Boolean(friendReqBusyToken)}
                            onClick={() => void handleFriendRequestAction(req, 'dismiss')}
                          >
                            {t('忽略', 'Dismiss')}
                          </Button>
                        </div>
                      </div>
                      {req.content && (
                        <p className="line-clamp-2 break-words text-[11px] text-muted-foreground">{req.content}</p>
                      )}
                    </div>
                  )
                })}
              </div>
            )}
          </div>
        )}
        {(refreshing || refreshFeedback) && <Alert variant={refreshFeedback?.kind==='error'?'destructive':'default'} className="rounded-none border-x-0 py-2" role={refreshFeedback?.kind==='error'?'alert':'status'} aria-label={t('联系人刷新状态', 'Contact refresh status')}><AlertDescription>{refreshing?t('正在刷新列表与数量…', 'Refreshing list and counts…'):refreshFeedback?.message}</AlertDescription></Alert>}
        {error && <Alert variant="destructive" className="rounded-none border-x-0"><AlertDescription>{error}</AlertDescription></Alert>}
        <div className="wx-scroll flex min-h-0 flex-1 flex-col overflow-y-auto px-2 py-1" aria-label={t('会话列表', 'Conversations')}>
          {view==='directory'?<ContactDirectory category={category} onCategory={setCategory} counts={counts} searching={Boolean(query)} hiddenCategories={preferences.hiddenCategories}>{contactRows}</ContactDirectory>:contactRows}
        </div>

        {/* Desktop compact footer nav for 2-column 'sidebar' layout */}
        {desktopSidebarFooter}

        {/* Mobile 4-Tab Bottom Navigation (< md) */}
        {mobileBottomNav}
      </aside>

      {!(active && focused) && <div role="separator" aria-label={t('调整侧栏宽度', 'Resize sidebar')} aria-orientation="vertical" aria-valuemin={272} aria-valuemax={420} aria-valuenow={listWidth} tabIndex={0} className="wx-resize-handle hidden w-1 shrink-0 cursor-col-resize touch-none bg-transparent transition-colors hover:bg-primary/30 focus-visible:bg-primary md:block" onPointerDown={e=>e.currentTarget.setPointerCapture(e.pointerId)} onPointerMove={e=>{if(e.currentTarget.hasPointerCapture(e.pointerId)){const rect=root.current?.getBoundingClientRect();if(rect){const pad=layout.frameStyle==='floating'?10:0;const nextW=isRightSidebar?(rect.right-pad-e.clientX):(e.clientX-rect.left-pad-(isRailNav?(68+(layout.frameStyle==='floating'?10:0)):0));resizeList(nextW)}}}} onPointerUp={e=>{if(e.currentTarget.hasPointerCapture(e.pointerId))e.currentTarget.releasePointerCapture(e.pointerId)}} onKeyDown={e=>{if(['ArrowLeft','ArrowRight','Home','End'].includes(e.key)){e.preventDefault();const delta=(e.key==='ArrowLeft'?-16:16)*(isRightSidebar?-1:1);resizeList(e.key==='Home'?272:e.key==='End'?420:listWidth+delta)}}} />}

      {/* Column 3: Chat Main Stage */}
      {active ? (
        <>
          <Conversation
            key={active.wxId}
            token={token}
            events={events}
            connection={connection}
            draft={getDraft(active.wxId)}
            contact={contacts.find(contact => contact.wxId === active.wxId) || active}
            knownContacts={contacts}
            online={Boolean(status?.wechatOnline)}
            telegramEnabled={status?.telegramEnabled !== false}
            demo={status?.demo}
            onBack={back}
            onAuthError={onAuthError}
            onRenamed={handleContactRenamed}
            onRemoved={wxId => handleContactRemoved(wxId)}
            findContactByWxId={wxId => contacts.find(c => c.wxId === wxId)}
            onSelectContact={selectContact}
            focused={focused}
            onFocus={toggleFocus}
            drawerOpen={drawerOpen}
            onToggleDrawer={() => setDrawerOpen(open => !open)}
            onOpenSettings={onManage}
            controls={controls}
            networkOnline={networkOnline}
            visible={visible}
            headerStyle={layout.headerStyle}
            messageLayout={layout.messageLayout}
            timestampStyle={layout.timestampStyle}
            composerStyle={layout.composerStyle}
          />
          {drawerPresence.mounted && (
            <ChatInfoDrawer
              token={token}
              contact={contacts.find(contact => contact.wxId === active.wxId) || active}
              online={Boolean(status?.wechatOnline) && networkOnline}
              demo={status?.demo}
              phase={drawerPresence.phase}
              onClose={() => setDrawerOpen(false)}
              onRenamed={handleContactRenamed}
              onRemoved={wxId => handleContactRemoved(wxId)}
              onAuthError={onAuthError}
            />
          )}
        </>
      ) : (
        <div className="wx-chat-stage hidden flex-1 flex-col items-center justify-center gap-4 bg-background p-6 md:flex">
          {!status?.demo && !status?.wechatOnline ? (
            <div className="flex max-w-sm flex-col items-center gap-4 rounded-[10px] border border-border bg-card p-6 text-center">
              <div className="flex size-11 items-center justify-center rounded-[10px] bg-primary/10 text-primary">
                <CfWechat className="size-6" />
              </div>
              <div className="flex flex-col gap-1">
                <h2 className="text-base font-semibold">{t('登录微信开始使用', 'Sign in to WeChat to get started')}</h2>
                <p className="text-xs leading-relaxed text-muted-foreground">
                  {t('无需登录 Telegram，扫码登录微信后即可直接在 WebUI 与 MCP 中收发微信消息。', 'Scan the QR code to sign in to WeChat and message directly via WebUI & MCP—no Telegram required.')}
                </p>
              </div>
              <div className="flex flex-wrap items-center justify-center gap-2">
                <Button className="rounded-[6px]" onClick={() => openAccountDialog('wechat')}>
                  <CfWechat className="size-4" /> {t('扫码登录微信', 'WeChat QR Sign In')}
                </Button>
                <Button variant="outline" className="rounded-[6px]" onClick={() => openAccountDialog('telegram')}>
                  <Send className="size-4" /> {t('Telegram 连接', 'Telegram Setup')}
                </Button>
              </div>
            </div>
          ) : (
            <Placeholder title="wechat2tg" detail={t('从左侧选择会话，或按 ⌘K 快速搜索联系人与快捷操作。', 'Select a chat on the left, or press ⌘K to search contacts and actions.')} />
          )}
        </div>
      )}
        </div>
      )}
    </div>
  </div>
}
