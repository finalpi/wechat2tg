import {memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type CSSProperties} from 'react'
import {createRequestId} from '@/lib/request-id'
import {AlertCircle, ArrowDown, ArrowLeft, Command, RefreshCw, Search, MessageSquare, Reply, Undo2, MoreHorizontal, PanelLeftClose, PanelLeftOpen, PanelRight, Users, Settings, Sun, Moon, LogOut, QrCode, Send, Sparkles, Upload} from 'lucide-react'
import {AccountConnectDialog} from './account-connect-dialog'
import {NotificationSettingsDialog} from './notification-settings'
import {ChatInfoDialog, CreateGroupDialog} from './chat-management-dialogs'
import {ChatInfoDrawer} from './chat-info-drawer'
import {CommandPalette} from './command-palette'
import {ThemePaletteDialog} from './theme-palette'
import type {ThemeSystem} from '@/lib/theme-system'
import {
  formatNotificationContent,
  playNotificationChime,
  shouldNotifyMessage,
  type useBrowserNotifications,
} from '@/lib/browser-notifications'
import {ApiError} from '@/lib/api'
import {messagesApi, mergeMessages, messageError, type Contact, type ChatMessage, type MessageStatus, type MessageUpdates, type ContactCategory, type ContactCounts} from '@/lib/messages-api'
import {cn} from '@/lib/utils'
import {fillMessageGap} from '@/lib/message-history'
import {findLoadedMessage, revealMessage, type MessageLocation} from '@/lib/message-location'
import {trackViewportScrollDirection} from '@/lib/scroll-anchor'
import {createMessageEventHub, createRefreshQueue, startMessageEvents, type MessageEventHub, type MessageConnectionState} from '@/lib/message-events'
import {Button} from '@/components/ui/button'
import {Dialog, DialogContent, DialogHeader, DialogTitle, DialogDescription, DialogTrigger} from '@/components/ui/dialog'
import {Input} from '@/components/ui/input'
import {Badge} from '@/components/ui/badge'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Spinner} from '@/components/ui/spinner'
import {Tabs, TabsList, TabsTrigger} from '@/components/ui/tabs'
import {Empty, EmptyHeader, EmptyMedia, EmptyTitle, EmptyDescription} from '@/components/ui/empty'
import {MessageFooter,MessageGroup} from '@/components/ui/message'
import {groupChatMessages} from '@/lib/message-groups'
import {ChatMessageCard} from './chat-message-card'
import {Marker, MarkerContent} from '@/components/ui/marker'
import {MessageScrollerProvider, MessageScroller, MessageScrollerViewport, MessageScrollerContent, MessageScrollerItem, MessageScrollerButton, useMessageScroller} from '@/components/ui/message-scroller'
import {ContactAvatar, MessageBody, MessageQuoteChip, isFramelessMessage, useRefreshAvatars} from './message-content'
import {formatClock, formatConversationTime, formatMessageDividerTime, shouldShowTimeDivider} from '@/lib/wechat-time'
import {MessageComposer, type ComposerDraft} from './message-composer'
import {ContactDirectory,LetterContacts} from './contact-directory'
import {OfficialAccountMenu} from './official-account-menu'
import {isContactVisible, type ChatPreferences} from '@/lib/chat-preferences'
import {loadTelegramSDK} from '@/lib/telegram-mini-app'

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
  && prev.onSent === next.onSent
  && prev.onAuthError === next.onAuthError
  && prev.onOpenInfo === next.onOpenInfo
  && prev.onOpenSettings === next.onOpenSettings
  && prev.onContactRenamed === next.onContactRenamed,
)
const sendLabels: Record<string, string> = {received: '已接收', sending: '发送中', submitted: '已提交微信', unknown: '结果未知', failed: '发送失败'}
const syncLabels: Record<string, string> = {queued: '已排队', pending: '待同步', syncing: '同步中', synced: '已同步', failed: '同步失败', unknown: '同步未知', unverified: '待核实', excluded: '不参与同步'}
const revokeLabels: Record<string, string> = {revoking: '撤回中', revoked: '已撤回', failed: '撤回失败', unknown: '撤回结果未知'}
const time = formatClock

function Placeholder({title, detail}: {title: string; detail?: string}) {
  return (
    <Empty>
      <EmptyHeader>
        <EmptyMedia variant="icon" className="rounded-2xl bg-primary/15 text-primary ring-1 ring-primary/25">
          <MessageSquare />
        </EmptyMedia>
        <EmptyTitle className="text-foreground/90">{title}</EmptyTitle>
        {detail && <EmptyDescription>{detail}</EmptyDescription>}
      </EmptyHeader>
    </Empty>
  )
}

const connectionLabels = {connected:'实时连接',connecting:'连接中',reconnecting:'重连中',disconnected:'连接已断开'}
function ConnectionBadge({state, className}: {state: MessageConnectionState; className?: string}) {
  const tone = state === 'connected' ? 'bg-success' : state === 'disconnected' ? 'bg-destructive' : 'bg-warning'
  return <span role="status" className={cn('inline-block size-2.5 rounded-full', tone, className)} aria-label={connectionLabels[state]} title={connectionLabels[state]} />
}

function MessageActions({children}:{children:ReactNode}) {
  const [open,setOpen] = useState(false)
  return <div className="message-actions" data-open={open}>
    <Button variant="ghost" size="icon" className="message-actions-toggle size-7 rounded-lg" aria-label="消息操作" aria-expanded={open} onClick={()=>setOpen(value=>!value)}><MoreHorizontal /></Button>
    <div className="message-actions-content" onKeyDown={event=>{if(event.key==='Escape')setOpen(false)}}>{children}</div>
  </div>
}

function ConnectionDetails({state, status, onOpenAccount}: {state: MessageConnectionState; status: MessageStatus; onOpenAccount?: (tab: 'wechat' | 'telegram') => void}) {
  const tgEnabled = status.telegramEnabled !== false
  const healthy = state === 'connected' && status.wechatOnline && (!tgEnabled || Boolean(status.telegramOnline))
  const polling = status.telegramPolling
  const pollingLabel = polling && {starting:'等待首次轮询成功',healthy:'更新拉取正常',retrying:'轮询失败，正在重试',stalled:'轮询进度停滞',stopped:'轮询已停止',reconnecting:'后台重连中'}[polling.state as string]
  const stamp = (value:number|null)=>value === null ? '暂无' : new Date(value).toLocaleString()
  const dotTone = status.demo ? 'bg-info' : healthy ? 'bg-success' : state === 'connected' ? 'bg-warning' : 'bg-destructive'
  return <Dialog><DialogTrigger asChild>
    <Button variant="ghost" size="icon" className="size-8 rounded-xl" aria-label="连接状态" title={status.demo?'演示连接（未连接真实账号）':healthy?'实时连接':state==='connected'?(tgEnabled && polling && !polling.healthy?`Telegram：${pollingLabel}`:'服务离线'):connectionLabels[state]}>
      <span aria-hidden="true" className={cn('size-2.5 rounded-full', dotTone)} />
    </Button>
  </DialogTrigger><DialogContent>
    <DialogHeader><DialogTitle>连接状态</DialogTitle><DialogDescription>{status.demo?'本地演示数据，没有连接微信或 Telegram。':tgEnabled?'浏览器实时连接与 Telegram 更新轮询分别检测；微信与 Telegram 均可直接在 WebUI 登录管理。':'当前处于纯 WebUI / MCP 模式（未启用 Telegram 桥接），可独立收发微信。'}</DialogDescription></DialogHeader>
    <div className="flex flex-wrap gap-2"><ConnectionBadge state={state} />
      <Badge variant={status.wechatOnline ? 'secondary' : 'outline'}>{status.demo ? '模拟微信连接' : status.wechatOnline ? '微信在线' : '微信离线'}</Badge>
      {tgEnabled
        ? <Badge variant={status.telegramOnline ? 'secondary' : 'outline'}>{status.demo ? '模拟 Telegram 连接' : status.telegramOnline ? 'Telegram 在线' : 'Telegram 离线'}</Badge>
        : <Badge variant="secondary">独立模式（未启用 Telegram）</Badge>}
    </div>
    {!status.demo && onOpenAccount && (
      <div className="flex flex-wrap gap-2 pt-1">
        <Button size="sm" variant={status.wechatOnline ? 'outline' : 'default'} onClick={() => onOpenAccount('wechat')}>
          <QrCode className="size-3.5" /> {status.wechatOnline ? '管理微信账号' : '扫码登录微信'}
        </Button>
        <Button size="sm" variant="outline" onClick={() => onOpenAccount('telegram')}>
          <Send className="size-3.5" /> 管理 / 登录 Telegram
        </Button>
      </div>
    )}
    {polling && <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 text-sm" aria-label="Telegram 轮询详情">
      <dt className="text-muted-foreground">轮询状态</dt><dd>{pollingLabel}{polling.inFlight?' · 请求进行中':''}</dd>
      <dt className="text-muted-foreground">最近成功拉取</dt><dd>{polling.lastSuccessAt === null?'尚未成功拉取更新':stamp(polling.lastSuccessAt)}</dd>
      <dt className="text-muted-foreground">最近请求开始</dt><dd>{stamp(polling.lastAttemptAt)}</dd>
      <dt className="text-muted-foreground">最近失败</dt><dd>{stamp(polling.lastFailureAt)}{polling.lastError?` · ${polling.lastError}`:''}</dd>
      <dt className="text-muted-foreground">连续失败</dt><dd>{polling.consecutiveFailures} 次</dd>
      <dt className="text-muted-foreground">最近请求耗时</dt><dd>{polling.lastDurationMs === null?'暂无':`${(polling.lastDurationMs/1000).toFixed(1)} 秒`}</dd>
      <dt className="text-muted-foreground">请求截止时间</dt><dd>{polling.requestTimeoutMs/1000} 秒，仅 getUpdates；文件上传不受影响。</dd>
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

/** Group wrappers can grow during prepend. Keep the visible *message* anchor,
 * using the scroller's own positioning API rather than managing scrollTop. */
function GroupReadingPosition({viewport,capture,rows}:{viewport:{current:HTMLDivElement|null};capture:{current:()=>void};rows:ChatMessage[]}) {
  const {scrollToMessage} = useMessageScroller()
  const pending = useRef<{id:string;margin:number}|null>(null)
  useLayoutEffect(()=>{
    capture.current = ()=>{
      const view = viewport.current
      if(!view)return
      const top = view.getBoundingClientRect().top
      const item = [...view.querySelectorAll<HTMLElement>('[data-message-id]')].find(el=>/^\d+$/.test(el.dataset.messageId || '') && el.getBoundingClientRect().bottom>top)
      // The scroller already accounts for its content padding in scrollToMessage.
      const content = view.querySelector('[data-slot="message-scroller-content"]')
      const padding = content ? parseFloat(getComputedStyle(content).paddingTop) || 0 : 0
      if(item)pending.current = {id:item.dataset.messageId!,margin:item.getBoundingClientRect().top-top-padding}
    }
    return()=>{capture.current=()=>{};pending.current=null}
  },[capture,viewport])
  useLayoutEffect(()=>{
    const position = pending.current
    if(!position)return
    pending.current=null
    // Let the scroller process the group child-list change before restoring a
    // nested message anchor; otherwise its own prepend adjustment wins later.
    const frame=requestAnimationFrame(()=>scrollToMessage(position.id,{align:'start',scrollMargin:position.margin,behavior:'auto'}))
    return()=>cancelAnimationFrame(frame)
  },[rows,scrollToMessage])
  return null
}

function ScrollDirectionTracker({viewport}: {viewport: {current: HTMLDivElement | null}}) {
  useEffect(() => {
    const el = viewport.current
    if (!el) return
    return trackViewportScrollDirection(el)
  }, [viewport])
  return null
}

function Conversation({token, contact, online, telegramEnabled, demo, draft, events, connection, onBack, onAuthError, onRenamed, onRemoved, focused, onFocus, drawerOpen, onToggleDrawer, onOpenSettings, controls, networkOnline, visible}: {
  token: string; contact: Contact; online: boolean; telegramEnabled: boolean; demo?: boolean; draft: ComposerDraft; events: MessageEventHub; connection: MessageConnectionState; onBack: () => void; onAuthError: (error: unknown) => void; onRenamed?: (wxId: string, newName: string) => void; onRemoved?: (wxId: string) => void; focused:boolean;onFocus:()=>void;drawerOpen:boolean;onToggleDrawer:()=>void;onOpenSettings?:()=>void;controls?:ReactNode;networkOnline:boolean;visible:boolean
}) {
  const [query, setQuery] = useState('')
  const [showSearch, setShowSearch] = useState(false)
  const [rows, setRows] = useState<ChatMessage[]>([])
  const [hasMore, setHasMore] = useState(false)
  const [before, setBefore] = useState(0)
  const [loading, setLoading] = useState(true)
  const [moreBusy, setMoreBusy] = useState(false)
  const [error, setError] = useState('')
  const [quote, setQuote] = useState<ChatMessage | null>(draft.quote || null)
  useEffect(() => {draft.quote = quote}, [draft, quote])
  const [located, setLocated] = useState(false)
  const [location, setLocation] = useState<MessageLocation | null>(null)
  const [reload, setReload] = useState(0)
  const [busyIds, setBusyIds] = useState<Set<number>>(new Set())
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

  const applyPage = useCallback((page: MessageUpdates, replace: boolean, baseline: ChatMessage[]) => {
    clockOffset.current = page.serverTime * 1000 - Date.now()
    // A GET started before a send/action must not roll its result back.
    const snapshot = new Map(baseline.map(row => [row.id, row]))
    updateRows(current => {
      const protectedRows = current.filter(row => snapshot.get(row.id) !== row || actionIds.current.has(row.id))
      const protectedIds = new Set(protectedRows.map(row => row.id))
      return mergeMessages(replace ? protectedRows : current, page.messages.filter(row => !protectedIds.has(row.id)))
    })
  }, [updateRows])

  useEffect(() => {
    const controller = new AbortController()
    requests.current = controller
    const currentGeneration = ++generation.current
    contextGeneration.current++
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
        applyPage(page, true, baseline); setBefore(page.before); setHasMore(page.hasMore); setLoading(false); setError('')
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
        applyPage({...update, messages: update.messages.filter(row => !removed.has(row.id))}, false, baseline)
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
      refreshHistory.current()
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

  const action = async (row: ChatMessage, kind: 'sync' | 'revoke' | 'resend') => {
    if (actionIds.current.has(row.id)) return
    const uncertain = ['unknown', 'unverified'].includes(row.revokeStatus === 'revoked' ? (row.revokeTelegramStatus || 'none') : row.telegramStatus)
    const uncertainRecall = row.revokeStatus === 'unknown'
    if (kind === 'revoke' && !window.confirm(uncertainRecall ? '上次撤回结果未知，确认再次尝试撤回？' : '撤回这条微信消息？')) return
    if (kind === 'sync' && uncertain && !window.confirm('上次同步结果未知，重试可能产生重复消息。继续？')) return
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
  const sent = useCallback((row: ChatMessage) => {
    events.emit({event: 'change', data: {type: 'messages', wxId: contact.wxId, ids: [row.id]}})
    if (!mounted.current) return
    if (queryRef.current || locating.current) {setQuery(''); setReload(value => value + 1)}
    else updateRows(current => mergeMessages(current, [row]))
  }, [events, contact.wxId, updateRows])
  const clearQuote = useCallback(() => setQuote(null), [])
  const openInfoRef = useRef(onToggleDrawer)
  openInfoRef.current = onToggleDrawer
  const openSettingsRef = useRef(onOpenSettings)
  openSettingsRef.current = onOpenSettings
  const contactRenamedRef = useRef(onRenamed)
  contactRenamedRef.current = onRenamed
  const handleOpenInfo = useCallback(() => openInfoRef.current(), [])
  const handleOpenSettings = useCallback(() => openSettingsRef.current?.(), [])
  const handleContactRenamed = useCallback((wxId: string, newName: string) => contactRenamedRef.current?.(wxId, newName), [])
  const publication = contact.category==='official' || contact.category==='service'
  const messageGroups = useMemo(()=>groupChatMessages(rows,publication,contact.kind==='group'),[rows,publication,contact.kind])
  const dragDepth = useRef(0)
  const dropSeq = useRef(0)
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
    className="chat-stage-ambient relative flex h-full min-h-0 min-w-0 flex-1 flex-col bg-background"
    aria-label={`与 ${contact.name} 的会话`}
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
      <div className="pointer-events-none absolute inset-3 z-30 flex flex-col items-center justify-center gap-3 rounded-2xl border-2 border-dashed border-primary/70 bg-background/88 p-6 text-center shadow-lg backdrop-blur-sm">
        <div className="flex size-14 items-center justify-center rounded-2xl bg-primary/15 text-primary">
          <Upload className="size-7" />
        </div>
        <div className="flex flex-col gap-1">
          <p className="text-base font-semibold text-foreground">
            松开鼠标添加到发送区 · {contact.name || contact.wxId}
          </p>
          <p className="text-xs text-muted-foreground">
            支持拖拽图片、视频或任意文件（单文件最大 50 MB，可一次拖入最多 9 个）
          </p>
        </div>
      </div>
    )}
    <header className="flex h-14 shrink-0 items-center gap-2 border-b border-border/75 bg-card/75 px-3 backdrop-blur-md md:gap-3 md:px-5">
      {focused && <div className="hidden md:block">{controls}</div>}
      <Button variant="ghost" size="icon" className="rounded-xl md:hidden" aria-label="返回会话列表" onClick={onBack}><ArrowLeft /></Button>
      <div className="flex min-w-0 flex-1 items-center gap-2.5">
        <ContactAvatar token={token} wxId={contact.wxId} name={contact.name} available={contact.hasAvatar} group={contact.kind === 'group'} className="size-8 rounded-xl" />
        <div className="flex min-w-0 flex-col">
          <h2 className="truncate text-sm font-semibold tracking-tight text-foreground" title={contact.name || contact.wxId}>{contact.name || contact.wxId}</h2>
          <span className="truncate text-[11px] text-muted-foreground">
            {contact.kind === 'group' ? '微信群聊' : online ? '在线' : '离线'}
          </span>
        </div>
      </div>
      {connection !== 'connected' && <ConnectionBadge state={connection} className="md:hidden" />}
      <Button variant="ghost" size="icon" className={cn('size-8 rounded-xl text-muted-foreground hover:bg-accent hover:text-foreground', (showSearch || query) && 'bg-primary/15 text-primary')} aria-label="展开消息搜索" aria-expanded={showSearch || Boolean(query)} onClick={() => setShowSearch(value => !value)}><Search className="size-4" /></Button>
      <Button variant="ghost" size="icon" className="hidden size-8 rounded-xl text-muted-foreground hover:bg-accent hover:text-foreground md:inline-flex" aria-label={focused?'显示会话列表':'专注当前会话'} aria-pressed={focused} onClick={onFocus}>{focused?<PanelLeftOpen className="size-4" />:<PanelLeftClose className="size-4" />}</Button>
      <Button variant="ghost" size="icon" className="size-8 rounded-xl text-muted-foreground hover:bg-accent hover:text-foreground" aria-label="刷新消息" onClick={() => refreshHistory.current()}><RefreshCw className="size-4" /></Button>
      <Button variant="ghost" size="icon" className={cn('hidden size-8 rounded-xl text-muted-foreground hover:bg-accent hover:text-foreground lg:inline-flex', drawerOpen && 'bg-primary/15 text-primary ring-1 ring-primary/25')} aria-label={drawerOpen ? '关闭信息抽屉' : '打开信息抽屉'} aria-pressed={drawerOpen} title="会话信息" onClick={onToggleDrawer}><PanelRight className="size-4" /></Button>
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
    </header>
    <div className={cn('shrink-0 items-center gap-2 border-b border-border/75 bg-card/75 px-3 py-2 backdrop-blur-md md:px-5', showSearch || query ? 'flex' : 'hidden')}>
      <Search className="size-4 shrink-0 text-muted-foreground" /><Input aria-label="搜索消息" placeholder="搜索此会话的消息" maxLength={100} value={query} onChange={e => setQuery(e.target.value)} className="h-8 rounded-xl bg-background/60" />
      {(located || query) && <Button variant="outline" size="sm" className="rounded-xl" onClick={() => {setQuery(''); setReload(value => value + 1)}}>返回最新</Button>}
    </div>
    {error && <Alert variant="destructive" className="shrink-0 rounded-none border-x-0"><AlertDescription>{error}</AlertDescription></Alert>}
    {loading ? <div className="flex flex-1 items-center justify-center"><Spinner /></div> : !rows.length ? <Placeholder title={query ? '未找到消息' : '暂无消息'} detail="此处显示已保存的消息记录。" /> : (
      <MessageScrollerProvider key={`${contact.wxId}:${query}:${reload}`} defaultScrollPosition="end" autoScroll={!located && visible}>
        <MessageScroller className="flex-1 bg-transparent">
          <MessageScrollerViewport ref={messageViewport} className="wx-scroll [overflow-anchor:none]" aria-label="消息记录"><MessageScrollerContent className="w-full gap-3 px-4 py-4 md:px-5 md:py-4">
            {hasMore && <MessageScrollerItem messageId="load-older"><div className="flex justify-center"><Button variant="ghost" size="sm" className="h-7 rounded-full text-xs text-muted-foreground hover:text-foreground" disabled={moreBusy} onClick={more}>{moreBusy && <Spinner className="size-3" />} 查看更早消息</Button></div></MessageScrollerItem>}
            {messageGroups.map((group,groupIndex)=>{
              const first = group.messages[0]
              const prevGroup = groupIndex > 0 ? messageGroups[groupIndex - 1] : undefined
              const prevTimestamp = prevGroup?.messages[prevGroup.messages.length - 1]?.timestamp
              const showGroupTime = shouldShowTimeDivider(prevTimestamp, first.timestamp)
              const groupOutgoing = first.direction === 'outgoing'
              const isNoticeGroup = group.messages.length === 1 && (['system', 'revoke_notice'].includes(first.type) || first.revokeStatus === 'revoked')

              if (isNoticeGroup) {
                return <MessageScrollerItem key={group.id} messageId={group.id} className="message-run">
                  {showGroupTime && <Marker variant="separator" className="mb-3 mt-1"><MarkerContent>{formatMessageDividerTime(first.timestamp)}</MarkerContent></Marker>}
                  <MessageScrollerItem messageId={String(first.id)}>
                    <div className="flex justify-center py-0.5">
                      <span data-message-card className="max-w-[85%] rounded-full border border-border/70 bg-card/75 px-3 py-0.5 text-center text-xs leading-snug text-muted-foreground">
                        {first.revokeStatus === 'revoked'
                          ? (first.body || (groupOutgoing ? '你撤回了一条消息' : '对方撤回了一条消息'))
                          : (first.body || `[${first.type}]`)}
                      </span>
                      {telegramEnabled && first.revokeStatus === 'revoked' && ['failed', 'unknown'].includes(first.revokeTelegramStatus || '') && (
                        <Button variant="ghost" size="sm" className="h-6 text-xs" disabled={busyIds.has(first.id)} onClick={() => void action(first,'sync')}>重新同步撤回</Button>
                      )}
                    </div>
                  </MessageScrollerItem>
                </MessageScrollerItem>
              }

              const showAvatarRail = !publication
              return <MessageScrollerItem key={group.id} messageId={group.id} className="message-run">
                {showGroupTime && <Marker variant="separator" className="mb-3 mt-1"><MarkerContent>{formatMessageDividerTime(first.timestamp)}</MarkerContent></Marker>}
                <MessageGroup className="chat-message-group flex-row gap-2.5" data-sender={first.senderId || ''} data-outgoing={groupOutgoing}>
                  {showAvatarRail && <div className="chat-avatar-rail"><div className="chat-sticky-avatar" data-slot="message-avatar">
                    <ContactAvatar
                      token={token}
                      wxId={first.senderId || (!groupOutgoing ? contact.wxId : '')}
                      name={groupOutgoing ? '我' : (first.senderDisplayName || first.senderName || contact.name)}
                      available={groupOutgoing
                        ? Boolean(first.senderId && first.senderHasAvatar)
                        : (first.senderHasAvatar || contact.hasAvatar || (contact.kind === 'group' && Boolean(first.senderId)))}
                      roomId={!groupOutgoing && contact.kind === 'group' ? contact.wxId : undefined}
                      className={groupOutgoing && !first.senderHasAvatar ? 'bg-primary/15 font-semibold text-primary ring-primary/25' : undefined}
                    />
                  </div></div>}
                  <div className="chat-group-messages">
                  {group.messages.map((row,index)=>{
              const outgoing = row.direction === 'outgoing'
              const revoked = row.revokeStatus === 'revoked'
              const canQuote = !revoked && ['received', 'submitted'].includes(row.status) && Boolean(row.remoteId)
              const canSync = telegramEnabled && Boolean(row.telegramTracked) && ['failed', 'unknown', 'unverified', 'pending'].includes(row.telegramStatus) && ['received', 'submitted'].includes(row.status)
              const canRevoke = Boolean(row.canRevoke) && (!row.revokeDeadline || row.revokeDeadline * 1000 > now + clockOffset.current)
              const showInlineTime = index > 0 && shouldShowTimeDivider(group.messages[index - 1].timestamp, row.timestamp)
              const frameless = !publication && isFramelessMessage(row)
              const failedSend = outgoing && ['failed', 'unknown'].includes(row.status)
              const canResend = outgoing && row.status === 'failed' && row.type === 'text' && Boolean(row.body?.trim())
              const failedSync = Boolean(row.telegramTracked) && ['failed', 'unknown'].includes(row.telegramStatus)
              const asideControls = (
                <>
                  {outgoing && row.status === 'sending' && <Spinner className="size-3.5 text-muted-foreground" aria-label="发送中" />}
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
                      重发
                    </Button>
                  )}
                  {(failedSend || failedSync) && (
                    <span
                      title={failedSend ? (sendLabels[row.status] || row.status) : (syncLabels[row.telegramStatus] || row.telegramStatus)}
                      className="inline-flex items-center text-destructive"
                    >
                      <AlertCircle className="size-4" />
                    </span>
                  )}
                  {Boolean(row.revokeStatus && revokeLabels[row.revokeStatus]) && (
                    <Badge variant="secondary" className="h-5 px-1.5 text-[10px]">{revokeLabels[row.revokeStatus!]}</Badge>
                  )}
                  <MessageActions>
                    {!revoked && <Button variant="ghost" size="icon" className="size-6 rounded-lg text-muted-foreground hover:bg-primary/12 hover:text-primary" aria-label="问 AI" title="针对这条消息问 AI（看图/读文档/起草回复）" onClick={() => askAiAboutMessage(row)}><Sparkles className="size-3.5" /></Button>}
                    {canQuote && <Button variant="ghost" size="icon" className="size-6 rounded-lg text-muted-foreground hover:bg-accent hover:text-foreground" aria-label="引用回复" title="引用回复" onClick={() => setQuote(row)}><Reply className="size-3.5" /></Button>}
                    {canRevoke && <Button variant="ghost" size="icon" className="size-6 rounded-lg text-muted-foreground hover:bg-accent hover:text-foreground" aria-label="撤回" title="撤回" disabled={busyIds.has(row.id)} onClick={() => action(row, 'revoke')}><Undo2 className="size-3.5" /></Button>}
                    {canSync && <Button variant="ghost" size="icon" className="size-6 rounded-lg text-muted-foreground hover:bg-accent hover:text-foreground" aria-label="同步 Telegram" title="同步到 Telegram" disabled={busyIds.has(row.id)} onClick={() => action(row, 'sync')}><RefreshCw className="size-3.5" /></Button>}
                  </MessageActions>
                  <time dateTime={new Date(row.timestamp * 1000).toISOString()} className="wx-hover-time select-none text-[11px] tabular-nums text-muted-foreground">
                    {time(row.timestamp)}
                  </time>
                </>
              )
              return <MessageScrollerItem key={row.id} messageId={String(row.id)}>
                {showInlineTime && <Marker variant="separator" className="my-2"><MarkerContent>{formatMessageDividerTime(row.timestamp)}</MarkerContent></Marker>}
                <ChatMessageCard
                  outgoing={outgoing}
                  publication={!outgoing && publication}
                  frameless={frameless}
                  showAuthor={index===0 && contact.kind==='group'}
                  first={index===0}
                  last={index===group.messages.length-1}
                  author={outgoing?'我':row.senderDisplayName || row.senderName || row.senderId || contact.name}
                  avatar={<ContactAvatar token={token} wxId={row.senderId || (!outgoing?contact.wxId:'')} name={outgoing?'我':row.senderDisplayName || row.senderName || contact.name} available={row.senderHasAvatar || (!outgoing && contact.hasAvatar) || (contact.kind==='group' && Boolean(row.senderId))} roomId={contact.kind==='group'?contact.wxId:undefined} />}
                  quote={!publication && row.details?.replyTo ? <MessageQuoteChip quote={row.details.replyTo} onLocate={locate} /> : undefined}
                  aside={!publication ? asideControls : undefined}
                  footer={publication ? <MessageFooter className="w-full flex-wrap justify-end gap-x-3 gap-y-2 px-0">
                      <time dateTime={new Date(row.timestamp * 1000).toISOString()}>{time(row.timestamp)}</time>
                      {Boolean(row.telegramTracked) && ['failed','unknown'].includes(row.telegramStatus) && <span className="text-destructive">{syncLabels[row.telegramStatus]}</span>}
                      <MessageActions>
                      {Boolean(row.telegramTracked) && syncLabels[row.telegramStatus] && !['failed','unknown'].includes(row.telegramStatus) && <span>{syncLabels[row.telegramStatus]}</span>}
                      {!revoked && <Button variant="ghost" size="icon" className="size-6" aria-label="问 AI" title="针对这条消息问 AI" onClick={() => askAiAboutMessage(row)}><Sparkles className="size-3.5" /></Button>}
                      {canQuote && <Button variant="ghost" size="icon" className="size-6" aria-label="引用回复" onClick={() => setQuote(row)}><Reply /></Button>}
                      {canSync && <Button variant="ghost" size="sm" disabled={busyIds.has(row.id)} onClick={() => action(row, 'sync')}><RefreshCw /> 同步 Telegram</Button>}
                      </MessageActions>
                    </MessageFooter> : undefined}
                >
                  <MessageBody token={token} message={row} onLocate={locate} hideQuote={!publication} />
                </ChatMessageCard>
              </MessageScrollerItem>
                  })}
                  </div>
                </MessageGroup>
              </MessageScrollerItem>
            })}
          </MessageScrollerContent></MessageScrollerViewport>
          {!located ? <MessageScrollerButton /> : !showSearch && !query && <Button variant="secondary" size="sm"
            className="absolute bottom-4 left-1/2 -translate-x-1/2 gap-2 rounded-full border bg-background shadow-sm"
            onClick={() => {setQuery(''); setReload(value => value + 1)}}><ArrowDown className="size-4" />返回最新</Button>}
          <JumpToMessage location={location} viewport={messageViewport} />
          <GroupReadingPosition viewport={messageViewport} capture={captureReadingPosition} rows={rows} />
          <ScrollDirectionTracker viewport={messageViewport} />
        </MessageScroller>
      </MessageScrollerProvider>
    )}
    <OfficialAccountMenu token={token} contact={contact} events={events} onAuthError={onAuthError} />
    <StableMessageComposer
      token={token}
      contact={contact}
      online={online && networkOnline}
      offlineReason={networkOnline?undefined:'网络已断开，草稿已保留；恢复后请手动发送。'}
      draft={draft}
      droppedBatch={droppedBatch}
      focusAiRequest={focusAiRequest}
      quote={quote}
      onClearQuote={clearQuote}
      onSent={sent}
      onAuthError={onAuthError}
      onOpenInfo={handleOpenInfo}
      onOpenSettings={onOpenSettings ? handleOpenSettings : undefined}
      onContactRenamed={handleContactRenamed}
    />
  </section>
}

export function MessagesPanel({
  token,
  drafts,
  onLogout,
  visible = true,
  miniApp = false,
  controls,
  preferences = {hiddenCategories: []},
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
  const {theme, toggleTheme: onToggleTheme} = themeSystem
  const [status, setStatus] = useState<MessageStatus | null>(null)
  const [contacts, setContacts] = useState<Contact[]>([])
  const [active, setActive] = useState<Contact | null>(null)
  const [unreadByWxId, setUnreadByWxId] = useState<Record<string, number>>({})
  const [focused,setFocused] = useState(()=>localStorage.getItem('webui-chat-focus')==='true')
  const [drawerOpen, setDrawerOpen] = useState(false)
  const [commandOpen, setCommandOpen] = useState(false)
  const [paletteOpen, setPaletteOpen] = useState(false)
  const [chatFilter, setChatFilter] = useState<'all' | 'unread' | 'group' | 'contact'>('all')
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
  const [accountOpen, setAccountOpen] = useState(false)
  const [accountTab, setAccountTab] = useState<'wechat' | 'telegram'>('wechat')
  const openAccountDialog = useCallback((nextTab: 'wechat' | 'telegram' = 'wechat') => {
    setAccountTab(nextTab)
    setAccountOpen(true)
  }, [])
  const logout = useRef(onLogout)
  logout.current = onLogout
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
    const resume=()=>{if(visible && document.visibilityState==='visible')events.emit({event:'ready'})}
    const online=()=>{setNetworkOnline(navigator.onLine);if(navigator.onLine)resume()}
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

  // Sync total unread count to browser tab title
  const totalUnread = useMemo(() => Object.values(unreadByWxId).reduce((sum, n) => sum + n, 0), [unreadByWxId])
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
    if (!status?.available) return
    const controller = new AbortController()
    contactRequests.current = controller
    const generation = ++contactGeneration.current
    const directory = order === 'letter'
    const cached = directory ? directoryCache.current.get(kind) : undefined
    const collapsed = directory && kind === 'all'
    setLoading(!cached && !collapsed); setContacts(cached?.contacts || []); setError(''); setHasMore(cached?.hasMore || false); setMoreBusy(false)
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
        setOffset(page.offset);contactOffset.current=page.offset;setHasMore(page.hasMore);setLoading(false)
        if (directory && revision === directoryRevision.current) directoryCache.current.set(kind, {contacts, offset:page.offset, hasMore:page.hasMore})
        setError('')
        if(manual){refreshAvatars();setRefreshFeedback({kind:'success',message:`已重新读取服务端缓存（${new Date().toLocaleTimeString()}）`})}
      } catch(e) {
        if(current() && (!request.signal.aborted || timedOut)) {
          const detail=timedOut?'请求超过 30 秒，请稍后重试。':messageError(e)
          if(manual)setRefreshFeedback({kind:'error',message:`刷新失败：${detail} 已保留原列表。`})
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

  const renderContact = (contact:Contact)=>{
    const isSelected = active?.wxId===contact.wxId
    const unread = unreadByWxId[contact.wxId] || 0
    return (
      <button
        key={contact.wxId}
        type="button"
        aria-pressed={isSelected}
        aria-label={contact.name || contact.wxId}
        className={cn(
          'flex w-full cursor-pointer select-none items-center gap-3 rounded-xl px-2.5 py-2.5 text-left transition-all duration-150 active:scale-[0.985]',
          isSelected
            ? 'bg-primary/15 text-foreground ring-1 ring-primary/25'
            : 'text-foreground hover:bg-sidebar-accent/80',
        )}
        onClick={()=>selectContact(contact)}
      >
        <ContactAvatar token={token} wxId={contact.wxId} name={contact.name} available={contact.hasAvatar} group={contact.kind==='group'} className="size-10 rounded-xl" />
        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="flex items-center justify-between gap-2">
            <span className="truncate text-sm font-medium text-foreground">{contact.name || contact.wxId}</span>
            {view==='chats' && contact.lastActivity>0 && <span className="shrink-0 text-[11px] tabular-nums text-muted-foreground">{formatConversationTime(contact.lastActivity)}</span>}
          </span>
          {view==='chats' && (
            <span className="flex items-center justify-between gap-2">
              <span className="truncate text-xs text-muted-foreground">{contact.lastBody || contact.nickname || contact.wxId}</span>
              {unread > 0 && (
                <span
                  aria-label={`${unread} 条未读消息`}
                  className="flex h-[18px] min-w-[18px] shrink-0 items-center justify-center rounded-full bg-primary px-1.5 text-[10px] font-semibold leading-none tabular-nums text-primary-foreground"
                >
                  {unread > 99 ? '99+' : unread}
                </span>
              )}
            </span>
          )}
        </span>
      </button>
    )
  }
  const visibleContacts = contacts.filter(contact => {
    if (!isContactVisible(contact, preferences)) return false
    if (view !== 'chats') return true
    if (chatFilter === 'unread') return (unreadByWxId[contact.wxId] || 0) > 0
    if (chatFilter === 'group') return contact.kind === 'group'
    if (chatFilter === 'contact') return contact.kind !== 'group'
    return true
  })
  const contactRows = <>{loading?<div className="flex justify-center p-6"><Spinner /></div>:!visibleContacts.length?<Placeholder title={view==='directory'?'暂无匹配的缓存记录':'暂无可见会话'} detail={chatFilter==='unread'?'目前没有未读消息。':status?.directoryAvailable?undefined:'联系人目录尚未加载。'} />:view==='directory'?<LetterContacts contacts={visibleContacts} renderContact={renderContact} />:visibleContacts.map(renderContact)}
    {hasMore && <Button variant="ghost" size="sm" className="rounded-xl" disabled={moreBusy || loading || refreshing} onClick={more}>{moreBusy && <Spinner />} 更多会话</Button>}
  </>
  const liveBadge = <ConnectionBadge state={connection} />
  if (!status?.available && !settingsOpen) return <div className="flex h-full flex-col gap-4 bg-background p-4"><div className="flex items-center gap-2">{controls}{liveBadge}</div>{error && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}{!status && !error?<div className="flex flex-1 items-center justify-center"><Spinner /></div>:<Placeholder title="消息服务未连接" detail="启动服务后即可收发消息，也可进入设置完成连接配置。" />}<div className="flex items-center gap-2"><Button variant="outline" className="rounded-xl" onClick={() => setReload(value => value + 1)}><RefreshCw /> 刷新</Button>{onManage && <Button variant="secondary" className="rounded-xl" onClick={onManage}><Settings /> 打开设置</Button>}</div></div>

  const mobileBottomNav = (
    <nav
      aria-label="移动端导航"
      className="grid shrink-0 grid-cols-4 border-t border-border/80 bg-card/85 px-2 pt-1.5 pb-[max(0.5rem,env(safe-area-inset-bottom))] backdrop-blur-md md:hidden"
    >
      <button
        type="button"
        onClick={() => {onEnsureChatView?.(); setView('chats')}}
        className={cn('relative flex cursor-pointer select-none flex-col items-center gap-0.5 rounded-xl py-1 text-[11px] transition-all duration-150 active:scale-95', !settingsOpen && view === 'chats' ? 'font-medium text-primary' : 'text-muted-foreground hover:text-foreground')}
      >
        <span className="relative">
          <MessageSquare className="size-4" />
          {totalUnread > 0 && (
            <span className="absolute -right-2.5 -top-1.5 flex h-3.5 min-w-3.5 items-center justify-center rounded-full bg-primary px-1 text-[9px] font-semibold tabular-nums text-primary-foreground">
              {totalUnread > 99 ? '99+' : totalUnread}
            </span>
          )}
        </span>
        <span>聊天</span>
      </button>
      <button
        type="button"
        onClick={() => {onEnsureChatView?.(); setView('directory')}}
        className={cn('flex cursor-pointer select-none flex-col items-center gap-0.5 rounded-xl py-1 text-[11px] transition-all duration-150 active:scale-95', !settingsOpen && view === 'directory' ? 'font-medium text-primary' : 'text-muted-foreground hover:text-foreground')}
      >
        <Users className="size-4" />
        <span>通讯录</span>
      </button>
      <button
        type="button"
        onClick={() => setCommandOpen(true)}
        className="flex cursor-pointer select-none flex-col items-center gap-0.5 rounded-xl py-1 text-[11px] text-muted-foreground transition-all duration-150 hover:text-foreground active:scale-95"
      >
        <Search className="size-4" />
        <span>搜索</span>
      </button>
      <button
        type="button"
        onClick={() => settingsOpen ? onEnsureChatView?.() : onManage?.()}
        className={cn('flex cursor-pointer select-none flex-col items-center gap-0.5 rounded-xl py-1 text-[11px] transition-all duration-150 active:scale-95', settingsOpen ? 'font-medium text-primary' : 'text-muted-foreground hover:text-foreground')}
      >
        <Settings className="size-4" />
        <span>设置</span>
      </button>
    </nav>
  )

  return <div ref={root} className="flex h-full min-h-0 min-w-0 flex-col overflow-hidden bg-background" style={{'--chat-list-width':`${listWidth}px`} as CSSProperties}>
    {status?.demo && <Alert className="shrink-0 rounded-none border-x-0 border-t-0 py-2"><AlertDescription>演示模式 · 示例数据预览。</AlertDescription></Alert>}
    <CommandPalette
      open={commandOpen}
      onOpenChange={setCommandOpen}
      token={token}
      contacts={contacts}
      themeSystem={themeSystem}
      onSelectContact={contact => {ensureChatRef.current?.(); selectContact(contact); setView('chats')}}
      onSwitchView={next => {ensureChatRef.current?.(); setView(next); if (focused) toggleFocus()}}
      onOpenSettings={onManage}
      onOpenPalette={() => setPaletteOpen(true)}
    />
    <ThemePaletteDialog themeSystem={themeSystem} open={paletteOpen} onOpenChange={setPaletteOpen} trigger={false} />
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

    <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
      {/* Column 1: Slim Icon Rail (w-16, desktop only) */}
      <nav aria-label="主导航" className="hidden w-16 shrink-0 flex-col items-center justify-between border-r border-sidebar-border bg-sidebar py-3.5 select-none md:flex">
        <div className="flex flex-col items-center gap-3">
          <button
            type="button"
            onClick={() => !status?.demo && openAccountDialog('wechat')}
            className="relative flex size-10 cursor-pointer items-center justify-center rounded-2xl bg-primary text-primary-foreground shadow-xs transition-transform duration-150 hover:scale-105 active:scale-95"
            title={status?.wechatOnline ? '账号与连接管理' : '点击登录微信'}
            aria-label="账号与连接管理"
          >
            <MessageSquare className="size-5" />
            <span
              aria-hidden="true"
              className={cn(
                'absolute -bottom-0.5 -right-0.5 size-2.5 rounded-full ring-2 ring-sidebar',
                connection === 'connected' && status?.wechatOnline ? 'bg-success' : 'bg-warning',
              )}
            />
          </button>
          <div className="mt-1 flex flex-col items-center gap-1.5">
            <Button
              variant="ghost"
              size="icon"
              aria-label="聊天列表"
              title="聊天"
              onClick={() => {onEnsureChatView?.(); setView('chats'); if (focused) toggleFocus()}}
              className={cn(
                'relative size-10 rounded-xl text-muted-foreground hover:bg-sidebar-accent hover:text-foreground',
                !settingsOpen && view === 'chats' && 'bg-primary/15 text-primary ring-1 ring-primary/25 hover:bg-primary/20 hover:text-primary',
              )}
            >
              <MessageSquare className="size-[19px]" />
              {totalUnread > 0 && (
                <span className="absolute -right-0.5 -top-0.5 flex h-4 min-w-4 items-center justify-center rounded-full bg-primary px-1 text-[9px] font-semibold tabular-nums text-primary-foreground">
                  {totalUnread > 99 ? '99+' : totalUnread}
                </span>
              )}
            </Button>
            <Button
              variant="ghost"
              size="icon"
              aria-label="通讯录视图"
              title="通讯录"
              onClick={() => {onEnsureChatView?.(); setView('directory'); if (focused) toggleFocus()}}
              className={cn(
                'size-10 rounded-xl text-muted-foreground hover:bg-sidebar-accent hover:text-foreground',
                !settingsOpen && view === 'directory' && 'bg-primary/15 text-primary ring-1 ring-primary/25 hover:bg-primary/20 hover:text-primary',
              )}
            >
              <Users className="size-[19px]" />
            </Button>
            {notifications && <NotificationSettingsDialog notifications={notifications} rail />}
          </div>
        </div>
        <div className="flex flex-col items-center gap-1.5">
          <Button
            variant="ghost"
            size="icon"
            aria-label="全局命令面板"
            title="全局搜索 (⌘K)"
            onClick={() => setCommandOpen(true)}
            className="size-10 rounded-xl text-muted-foreground hover:bg-sidebar-accent hover:text-foreground"
          >
            <Command className="size-[18px]" />
          </Button>
          <Button
            variant="ghost"
            size="icon"
            aria-label="侧栏切换主题"
            title={theme === 'dark' ? '切换浅色主题' : '切换深色主题'}
            onClick={onToggleTheme}
            className="size-10 rounded-xl text-muted-foreground hover:bg-sidebar-accent hover:text-foreground"
          >
            {theme === 'dark' ? <Sun className="size-[18px]" /> : <Moon className="size-[18px]" />}
          </Button>
          <ThemePaletteDialog themeSystem={themeSystem} />
          {onManage && (
            <Button
              variant="ghost"
              size="icon"
              aria-label="打开管理设置"
              aria-pressed={settingsOpen}
              title="设置"
              onClick={() => settingsOpen ? onEnsureChatView?.() : onManage()}
              className={cn(
                'size-10 rounded-xl text-muted-foreground hover:bg-sidebar-accent hover:text-foreground',
                settingsOpen && 'bg-primary/15 text-primary ring-1 ring-primary/25 hover:bg-primary/20 hover:text-primary',
              )}
            >
              <Settings className="size-[18px]" />
            </Button>
          )}
          <Button
            variant="ghost"
            size="icon"
            aria-label="侧栏退出"
            title="退出登录"
            onClick={onLogout}
            className="size-10 rounded-xl text-muted-foreground hover:bg-sidebar-accent hover:text-destructive"
          >
            <LogOut className="size-[18px]" />
          </Button>
        </div>
      </nav>

      {settingsOpen && settingsPane ? (
        <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden md:flex-row">
          <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">{settingsPane}</div>
          {mobileBottomNav}
        </div>
      ) : (
        <>
      {/* Column 2: Conversation List Pane */}
      <aside aria-label="会话侧栏" className={cn('flex min-h-0 w-full shrink-0 flex-col border-r border-border/80 bg-sidebar/60 md:w-[var(--chat-list-width)]', active && (focused?'hidden':'hidden md:flex'))}>
        <div className="flex shrink-0 flex-col gap-2.5 border-b border-border/75 p-3">
          <h1 className="sr-only">消息</h1>
          <div className="flex items-center gap-1.5">
            <div className="flex items-center gap-1">
              {controls}
              <span className="md:hidden">
                {notifications && <NotificationSettingsDialog notifications={notifications} />}
              </span>
            </div>
            <div className="relative flex flex-1 items-center">
              <Search className="pointer-events-none absolute left-2.5 size-3.5 text-muted-foreground" />
              <Input
                aria-label={view==='chats'?'搜索会话':'搜索通讯录'}
                placeholder="搜索联系人、群聊"
                maxLength={100}
                value={query}
                onChange={e => setQuery(e.target.value)}
                className="h-9 rounded-xl border-border/75 bg-background/50 pl-8 pr-11 text-xs focus-visible:bg-background"
              />
              <button
                type="button"
                onClick={() => setCommandOpen(true)}
                aria-label="打开全局命令面板"
                title="全局搜索与命令 (⌘K)"
                className="absolute right-1.5 hidden cursor-pointer rounded-md border border-border/80 bg-muted/80 px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground transition-all duration-150 hover:bg-accent hover:text-foreground active:scale-95 sm:inline"
              >
                ⌘K
              </button>
            </div>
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
            <Button variant="ghost" size="icon" className="size-8 shrink-0 rounded-xl text-muted-foreground hover:text-foreground" aria-label={view==='directory'?'刷新通讯录':'刷新会话'} title="重新读取服务端缓存" aria-busy={refreshing} disabled={refreshing || moreBusy} onClick={()=>refreshContacts.current?.()}>{refreshing?<Spinner />:<RefreshCw className="size-4" />}</Button>
          </div>
          {view === 'chats' ? (
            <div className="flex items-center gap-1">
              <Tabs value={chatFilter} onValueChange={v => setChatFilter(v as typeof chatFilter)} className="min-w-0 flex-1">
                <TabsList className="h-8 w-full rounded-xl bg-muted/70 p-0.5" aria-label="会话筛选">
                  <TabsTrigger value="all" className="h-7 flex-1 rounded-lg text-xs">全部</TabsTrigger>
                  <TabsTrigger value="unread" className="h-7 flex-1 rounded-lg text-xs">未读</TabsTrigger>
                  <TabsTrigger value="group" className="h-7 flex-1 rounded-lg text-xs">群聊</TabsTrigger>
                  <TabsTrigger value="contact" className="h-7 flex-1 rounded-lg text-xs">私聊</TabsTrigger>
                </TabsList>
              </Tabs>
              {status && <ConnectionDetails state={connection} status={status} onOpenAccount={openAccountDialog} />}
            </div>
          ) : (
            <div className="flex items-center justify-between px-1 text-xs text-muted-foreground">
              <span className="font-medium text-foreground">通讯录</span>
              {status && <ConnectionDetails state={connection} status={status} onOpenAccount={openAccountDialog} />}
            </div>
          )}
        </div>
        {!status?.demo && !status?.wechatOnline && (
          <div className="flex items-center justify-between gap-2 border-b border-border/75 bg-warning/10 px-3 py-2 text-xs">
            <span className="truncate font-medium text-foreground">微信尚未登录</span>
            <Button size="sm" className="h-7 shrink-0 rounded-lg px-2.5 text-xs" onClick={() => openAccountDialog('wechat')}>
              <QrCode className="size-3.5" /> 扫码登录
            </Button>
          </div>
        )}
        {(refreshing || refreshFeedback) && <Alert variant={refreshFeedback?.kind==='error'?'destructive':'default'} className="rounded-none border-x-0 py-2" role={refreshFeedback?.kind==='error'?'alert':'status'} aria-label="联系人刷新状态"><AlertDescription>{refreshing?'正在刷新列表与数量…':refreshFeedback?.message}</AlertDescription></Alert>}
        {error && <Alert variant="destructive" className="rounded-none border-x-0"><AlertDescription>{error}</AlertDescription></Alert>}
        <div className="wx-scroll flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto p-2" aria-label="会话列表">
          {view==='directory'?<ContactDirectory category={category} onCategory={setCategory} counts={counts} searching={Boolean(query)} hiddenCategories={preferences.hiddenCategories}>{contactRows}</ContactDirectory>:contactRows}
        </div>

        {/* Mobile 4-Tab Bottom Navigation (< md) */}
        {mobileBottomNav}
      </aside>

      {!(active && focused) && <div role="separator" aria-label="调整侧栏宽度" aria-orientation="vertical" aria-valuemin={272} aria-valuemax={420} aria-valuenow={listWidth} tabIndex={0} className="hidden w-1 shrink-0 cursor-col-resize touch-none bg-transparent transition-colors hover:bg-primary/30 focus-visible:bg-primary md:block" onPointerDown={e=>e.currentTarget.setPointerCapture(e.pointerId)} onPointerMove={e=>{if(e.currentTarget.hasPointerCapture(e.pointerId))resizeList(e.clientX-(root.current?.getBoundingClientRect().left || 0)-64)}} onPointerUp={e=>{if(e.currentTarget.hasPointerCapture(e.pointerId))e.currentTarget.releasePointerCapture(e.pointerId)}} onKeyDown={e=>{if(['ArrowLeft','ArrowRight','Home','End'].includes(e.key)){e.preventDefault();resizeList(e.key==='Home'?272:e.key==='End'?420:listWidth+(e.key==='ArrowLeft'?-16:16))}}} />}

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
            online={Boolean(status?.wechatOnline)}
            telegramEnabled={status?.telegramEnabled !== false}
            demo={status?.demo}
            onBack={back}
            onAuthError={onAuthError}
            onRenamed={(wxId, newName) => {
              setContacts(prev => prev.map(c => c.wxId === wxId ? {...c, name: newName} : c))
              setActive(prev => prev && prev.wxId === wxId ? {...prev, name: newName} : prev)
              events.emit({event: 'change', data: {type: 'contacts'}})
            }}
            onRemoved={wxId => {
              setContacts(prev => prev.filter(c => c.wxId !== wxId))
              setActive(prev => prev?.wxId === wxId ? null : prev)
              events.emit({event: 'change', data: {type: 'contacts'}})
            }}
            focused={focused}
            onFocus={toggleFocus}
            drawerOpen={drawerOpen}
            onToggleDrawer={() => setDrawerOpen(open => !open)}
            onOpenSettings={onManage}
            controls={controls}
            networkOnline={networkOnline}
            visible={visible}
          />
          {drawerOpen && (
            <ChatInfoDrawer
              token={token}
              contact={contacts.find(contact => contact.wxId === active.wxId) || active}
              online={Boolean(status?.wechatOnline) && networkOnline}
              demo={status?.demo}
              onClose={() => setDrawerOpen(false)}
              onRenamed={(wxId, newName) => {
                setContacts(prev => prev.map(c => c.wxId === wxId ? {...c, name: newName} : c))
                setActive(prev => prev && prev.wxId === wxId ? {...prev, name: newName} : prev)
                events.emit({event: 'change', data: {type: 'contacts'}})
              }}
              onRemoved={wxId => {
                setContacts(prev => prev.filter(c => c.wxId !== wxId))
                setActive(prev => prev?.wxId === wxId ? null : prev)
                setDrawerOpen(false)
                events.emit({event: 'change', data: {type: 'contacts'}})
              }}
              onAuthError={onAuthError}
            />
          )}
        </>
      ) : (
        <div className="chat-stage-ambient hidden flex-1 flex-col items-center justify-center gap-4 bg-background p-6 md:flex">
          {!status?.demo && !status?.wechatOnline ? (
            <div className="flex max-w-sm flex-col items-center gap-4 rounded-2xl border border-border/80 bg-card/90 p-6 text-center shadow-xs">
              <div className="flex size-12 items-center justify-center rounded-2xl bg-primary/10 text-primary">
                <QrCode className="size-6" />
              </div>
              <div className="flex flex-col gap-1">
                <h2 className="text-base font-semibold">登录微信开始使用</h2>
                <p className="text-xs leading-relaxed text-muted-foreground">
                  无需登录 Telegram，扫码登录微信后即可直接在 WebUI 与 MCP 中收发微信消息。
                </p>
              </div>
              <div className="flex flex-wrap items-center justify-center gap-2">
                <Button className="rounded-xl" onClick={() => openAccountDialog('wechat')}>
                  <QrCode className="size-4" /> 扫码登录微信
                </Button>
                <Button variant="outline" className="rounded-xl" onClick={() => openAccountDialog('telegram')}>
                  <Send className="size-4" /> Telegram 连接
                </Button>
              </div>
            </div>
          ) : (
            <Placeholder title="wechat2tg" detail="从左侧选择会话，或按 ⌘K 快速搜索联系人与快捷操作。" />
          )}
        </div>
      )}
        </>
      )}
    </div>
  </div>
}
