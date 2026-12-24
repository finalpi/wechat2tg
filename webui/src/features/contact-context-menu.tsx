import {useEffect, useLayoutEffect, useRef, useState, type ReactNode} from 'react'
import {createPortal} from 'react-dom'
import {
  AlertTriangle,
  Bell,
  BellOff,
  CheckCheck,
  Copy,
  Info,
  LogOut,
  MessageSquareDot,
  Pencil,
  Pin,
  PinOff,
  Trash2,
} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle} from '@/components/ui/dialog'
import {Input} from '@/components/ui/input'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Spinner} from '@/components/ui/spinner'
import {messagesApi, messageError, type Contact} from '@/lib/messages-api'
import {isOfficialOrServiceContact} from '@/lib/chat-preferences'
import {useI18n} from '@/lib/i18n'
import {CLOSE_OTHER_CONTEXT_MENUS_EVENT, closeGlobalContextMenu} from '@/lib/context-menu'
import {usePresence} from '@/lib/motion'
import {cn} from '@/lib/utils'

const SYSTEM_WXIDS = new Set([
  'filehelper',
  'weixin',
  'fmessage',
  'medianote',
  'floatbottle',
  'qmessage',
  'qqmail',
])

export function isManageableGroupContact(contact: Contact): boolean {
  return contact.kind === 'group' && contact.wxId.endsWith('@chatroom')
}

export function isRegularFriendContact(contact: Contact): boolean {
  return contact.kind === 'contact'
    && !contact.wxId.endsWith('@chatroom')
    && !contact.wxId.endsWith('@im.chatroom')
    && !contact.wxId.endsWith('@openim')
    && !contact.wxId.startsWith('gh_')
    && !['official', 'service'].includes(contact.category || '')
    && !SYSTEM_WXIDS.has(contact.wxId)
}

export function blacklistKindForContact(contact: Contact): number {
  if (contact.kind === 'group') return 1
  if (isOfficialOrServiceContact(contact)) return 2
  return 0
}

export interface ContactContextMenuState {
  contact: Contact
  x: number
  y: number
}

interface MenuItemProps {
  icon: ReactNode
  label: string
  hint?: string
  danger?: boolean
  disabled?: boolean
  title?: string
  onSelect: () => void
}

function ContextMenuItem({icon, label, hint, danger, disabled, title, onSelect}: MenuItemProps) {
  return (
    <button
      type="button"
      role="menuitem"
      disabled={disabled}
      title={title}
      onClick={onSelect}
      className={cn(
        'flex w-full cursor-pointer items-center gap-2.5 rounded-[8px] px-2.5 py-1.5 text-left text-[13px] leading-snug transition-colors outline-none',
        disabled
          ? 'cursor-not-allowed opacity-45'
          : danger
            ? 'text-destructive hover:bg-destructive/10 focus-visible:bg-destructive/10'
            : 'text-popover-foreground hover:bg-foreground/[0.06] focus-visible:bg-foreground/[0.06]',
      )}
    >
      <span className={cn('flex size-4 shrink-0 items-center justify-center', danger ? 'text-destructive' : 'text-muted-foreground')}>
        {icon}
      </span>
      <span className="min-w-0 flex-1 truncate font-medium">{label}</span>
      {hint && (
        <span className="shrink-0 text-[11px] font-normal text-muted-foreground">
          {hint}
        </span>
      )}
    </button>
  )
}

export function ContactContextMenu({
  state,
  pinned,
  unread,
  blocked,
  blockBusy,
  online,
  demo,
  onClose,
  onTogglePin,
  onToggleUnread,
  onOpenInfo,
  onRename,
  onCopyWxId,
  onToggleBlock,
  onRequestDanger,
}: {
  state: ContactContextMenuState | null
  pinned: boolean
  unread: number
  blocked: boolean
  blockBusy: boolean
  online: boolean
  demo?: boolean
  onClose: () => void
  onTogglePin: (contact: Contact) => void
  onToggleUnread: (contact: Contact) => void
  onOpenInfo: (contact: Contact) => void
  onRename: (contact: Contact) => void
  onCopyWxId: (contact: Contact) => void
  onToggleBlock: (contact: Contact) => void
  onRequestDanger: (contact: Contact, action: 'quitGroup' | 'deleteFriend') => void
}) {
  const {t} = useI18n()
  const lastStateRef = useRef<ContactContextMenuState | null>(null)
  if (state) lastStateRef.current = state
  const {mounted, phase} = usePresence(Boolean(state), 135)
  const displayState = state || (mounted ? lastStateRef.current : null)
  const menuRef = useRef<HTMLDivElement>(null)
  const [pos, setPos] = useState<{left: number; top: number; origin: string} | null>(null)

  useLayoutEffect(() => {
    if (!state) return
    const el = menuRef.current
    const margin = 8
    const width = el?.offsetWidth || 232
    const height = el?.offsetHeight || 280
    const maxLeft = Math.max(margin, window.innerWidth - width - margin)
    const maxTop = Math.max(margin, window.innerHeight - height - margin)
    const flipX = state.x + width + margin > window.innerWidth
    const flipY = state.y + height + margin > window.innerHeight
    const left = flipX
      ? Math.max(margin, state.x - width)
      : Math.min(maxLeft, Math.max(margin, state.x))
    const top = flipY
      ? Math.max(margin, state.y - height)
      : Math.min(maxTop, Math.max(margin, state.y))
    setPos({left, top, origin: `${flipX ? 'right' : 'left'} ${flipY ? 'bottom' : 'top'}`})
  }, [state])

  useEffect(() => {
    if (!state) return
    closeGlobalContextMenu()
    const onPointerDown = (event: PointerEvent) => {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) {
        onClose()
      }
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        onClose()
        return
      }
      if (!menuRef.current) return
      if (event.key === 'ArrowDown' || event.key === 'ArrowUp' || event.key === 'Home' || event.key === 'End') {
        const items = [...menuRef.current.querySelectorAll<HTMLButtonElement>('button[role="menuitem"]:not(:disabled)')]
        if (!items.length) return
        event.preventDefault()
        const idx = items.indexOf(document.activeElement as HTMLButtonElement)
        let next = 0
        if (event.key === 'Home') next = 0
        else if (event.key === 'End') next = items.length - 1
        else if (event.key === 'ArrowDown') next = idx < 0 ? 0 : (idx + 1) % items.length
        else next = idx <= 0 ? items.length - 1 : idx - 1
        items[next]?.focus()
      }
    }
    const onScroll = (event: Event) => {
      if (menuRef.current && event.target instanceof Node && menuRef.current.contains(event.target)) return
      onClose()
    }
    const onResize = () => onClose()
    const onExternalClose = () => onClose()

    document.addEventListener('pointerdown', onPointerDown, true)
    document.addEventListener('keydown', onKeyDown)
    window.addEventListener('scroll', onScroll, true)
    window.addEventListener('resize', onResize)
    window.addEventListener(CLOSE_OTHER_CONTEXT_MENUS_EVENT, onExternalClose)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true)
      document.removeEventListener('keydown', onKeyDown)
      window.removeEventListener('scroll', onScroll, true)
      window.removeEventListener('resize', onResize)
      window.removeEventListener(CLOSE_OTHER_CONTEXT_MENUS_EVENT, onExternalClose)
    }
  }, [state, onClose])

  if (!mounted || !displayState || typeof document === 'undefined') return null

  const {contact} = displayState
  const isGroup = isManageableGroupContact(contact)
  const isFriend = isRegularFriendContact(contact)
  const canEditWechat = online && !demo
  const editDisabledHint = demo
    ? t('演示模式只读', 'Read-only in demo mode')
    : !online
      ? t('微信未在线', 'WeChat offline')
      : undefined
  const canRename = isGroup || isFriend
  const hasDanger = isGroup || isFriend

  const run = (fn: () => void) => {
    onClose()
    fn()
  }

  return createPortal(
    <div
      ref={menuRef}
      role="menu"
      data-phase={phase}
      aria-label={t('会话操作菜单', 'Conversation actions')}
      onContextMenu={e => e.preventDefault()}
      style={{
        left: pos ? `${pos.left}px` : `${displayState.x}px`,
        top: pos ? `${pos.top}px` : `${displayState.y}px`,
        transformOrigin: pos?.origin || 'left top',
        visibility: pos ? 'visible' : 'hidden',
      }}
      className="wx-menu-motion wx-popover-surface fixed z-50 min-w-[224px] max-w-[268px] select-none rounded-[12px] border border-border/80 bg-popover p-1.5 text-popover-foreground shadow-xl"
    >
      <div className="mb-1 flex items-center justify-between gap-2 border-b border-border/60 px-2.5 pb-1.5 pt-1">
        <span className="min-w-0 flex-1 truncate text-[12px] font-semibold text-foreground/90">
          {contact.name || contact.wxId}
        </span>
        {blocked && (
          <span className="inline-flex shrink-0 items-center gap-0.5 rounded-[4px] bg-destructive/10 px-1.5 py-0.5 text-[10px] font-medium text-destructive">
            <BellOff className="size-2.5" />
            {t('已屏蔽', 'Blocked')}
          </span>
        )}
      </div>

      <ContextMenuItem
        icon={pinned ? <PinOff className="size-4" /> : <Pin className="size-4" />}
        label={pinned ? t('取消置顶', 'Unpin chat') : t('置顶会话', 'Pin chat')}
        onSelect={() => run(() => onTogglePin(contact))}
      />

      <ContextMenuItem
        icon={unread > 0 ? <CheckCheck className="size-4" /> : <MessageSquareDot className="size-4" />}
        label={unread > 0 ? t('标为已读', 'Mark as read') : t('标为未读', 'Mark as unread')}
        onSelect={() => run(() => onToggleUnread(contact))}
      />

      <div role="separator" className="my-1 h-px bg-border/60" />

      <ContextMenuItem
        icon={<Info className="size-4" />}
        label={t('查看会话信息', 'Chat info')}
        onSelect={() => run(() => onOpenInfo(contact))}
      />

      {canRename && (
        <ContextMenuItem
          icon={<Pencil className="size-4" />}
          label={isGroup ? t('修改群名称', 'Rename group') : t('修改备注', 'Edit remark')}
          disabled={!canEditWechat}
          title={editDisabledHint}
          onSelect={() => run(() => onRename(contact))}
        />
      )}

      <ContextMenuItem
        icon={<Copy className="size-4" />}
        label={t('复制 wxId', 'Copy wxId')}
        onSelect={() => run(() => onCopyWxId(contact))}
      />

      <div role="separator" className="my-1 h-px bg-border/60" />

      <ContextMenuItem
        icon={blocked ? <Bell className="size-4" /> : <BellOff className="size-4" />}
        label={blocked ? t('取消屏蔽消息', 'Unblock messages') : t('屏蔽消息', 'Block messages')}
        hint={blockBusy ? t('处理中…', 'Saving…') : blocked ? undefined : t('不转发/静音', 'Mute & block')}
        disabled={Boolean(demo) || blockBusy}
        title={demo ? t('演示模式只读', 'Read-only in demo mode') : t('加入黑名单：停止转发到 Telegram 并静音 WebUI 通知', 'Add to blacklist: stop Telegram forwarding and silence WebUI alerts')}
        onSelect={() => run(() => onToggleBlock(contact))}
      />

      {hasDanger && (
        <>
          <div role="separator" className="my-1 h-px bg-border/60" />
          {isGroup ? (
            <ContextMenuItem
              icon={<LogOut className="size-4" />}
              label={t('退出群聊', 'Leave group')}
              danger
              disabled={!canEditWechat}
              title={editDisabledHint}
              onSelect={() => run(() => onRequestDanger(contact, 'quitGroup'))}
            />
          ) : (
            <ContextMenuItem
              icon={<Trash2 className="size-4" />}
              label={t('删除好友', 'Delete friend')}
              danger
              disabled={!canEditWechat}
              title={editDisabledHint}
              onSelect={() => run(() => onRequestDanger(contact, 'deleteFriend'))}
            />
          )}
        </>
      )}
    </div>,
    document.body,
  )
}

export function ContactRenameDialog({
  token,
  contact,
  onClose,
  onRenamed,
  onAuthError,
}: {
  token: string
  contact: Contact | null
  onClose: () => void
  onRenamed: (wxId: string, newName: string) => void
  onAuthError: (error: unknown) => void
}) {
  const {t} = useI18n()
  const [value, setValue] = useState('')
  const [busy, setBusy] = useState(false)
  const [err, setErr] = useState('')

  useEffect(() => {
    if (!contact) return
    const isGroup = isManageableGroupContact(contact)
    setValue(isGroup ? (contact.name || '') : (contact.name && contact.name !== contact.nickname ? contact.name : ''))
    setErr('')
    setBusy(false)
  }, [contact])

  if (!contact) return null
  const isGroup = isManageableGroupContact(contact)

  const submit = async () => {
    const trimmed = value.trim()
    if (isGroup && !trimmed) {
      setErr(t('群名称不能为空。', 'Group name cannot be empty.'))
      return
    }
    setBusy(true)
    setErr('')
    try {
      if (isGroup) {
        const res = await messagesApi.renameGroup(token, contact.wxId, trimmed)
        onRenamed(contact.wxId, res.name)
      } else {
        await messagesApi.setRemark(token, contact.wxId, trimmed)
        onRenamed(contact.wxId, trimmed || contact.nickname || contact.wxId)
      }
      onClose()
    } catch (error) {
      onAuthError(error)
      setErr(messageError(error))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open={Boolean(contact)} onOpenChange={open => {if (!open && !busy) onClose()}}>
      <DialogContent className="sm:max-w-[400px]">
        <DialogHeader>
          <DialogTitle>{isGroup ? t('修改群名称', 'Rename group') : t('修改备注', 'Edit remark')}</DialogTitle>
          <DialogDescription>
            {isGroup
              ? t('同步修改微信群名称（仅群主或管理员有效）。', 'Update the WeChat group name (group owner or admin only).')
              : t('留空保存将清除备注并恢复显示微信昵称。', 'Leave empty to clear the remark and show the WeChat nickname.')}
          </DialogDescription>
        </DialogHeader>
        <form
          className="flex flex-col gap-3"
          onSubmit={e => {
            e.preventDefault()
            void submit()
          }}
        >
          <div className="rounded-[8px] border border-border/70 bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
            <div className="truncate font-medium text-foreground">{contact.name || contact.wxId}</div>
            <div className="truncate font-mono text-[11px]">{contact.wxId}</div>
          </div>
          <Input
            autoFocus
            maxLength={64}
            value={value}
            onChange={e => setValue(e.target.value)}
            placeholder={isGroup ? t('输入新的群名称', 'Enter new group name') : t('输入备注名（留空则清除）', 'Enter remark (leave empty to clear)')}
            disabled={busy}
          />
          {err && (
            <Alert variant="destructive" className="py-2">
              <AlertDescription className="text-xs">{err}</AlertDescription>
            </Alert>
          )}
          <div className="flex justify-end gap-2 pt-1">
            <Button type="button" variant="outline" size="sm" disabled={busy} onClick={onClose}>
              {t('取消', 'Cancel')}
            </Button>
            <Button type="submit" size="sm" disabled={busy || (isGroup && !value.trim())}>
              {busy && <Spinner />}
              {t('保存', 'Save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  )
}

export function ContactDangerConfirmDialog({
  token,
  target,
  onClose,
  onRemoved,
  onAuthError,
}: {
  token: string
  target: {contact: Contact; action: 'quitGroup' | 'deleteFriend'} | null
  onClose: () => void
  onRemoved: (contact: Contact, action: 'quitGroup' | 'deleteFriend') => void
  onAuthError: (error: unknown) => void
}) {
  const {t} = useI18n()
  const [busy, setBusy] = useState(false)
  const [err, setErr] = useState('')

  useEffect(() => {
    setBusy(false)
    setErr('')
  }, [target])

  if (!target) return null
  const {contact, action} = target
  const isQuit = action === 'quitGroup'

  const confirm = async () => {
    setBusy(true)
    setErr('')
    try {
      if (isQuit) {
        await messagesApi.quitGroup(token, contact.wxId)
      } else {
        await messagesApi.deleteFriend(token, contact.wxId)
      }
      onRemoved(contact, action)
      onClose()
    } catch (error) {
      onAuthError(error)
      setErr(messageError(error))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open={Boolean(target)} onOpenChange={open => {if (!open && !busy) onClose()}}>
      <DialogContent className="sm:max-w-[400px]">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2 text-destructive">
            <AlertTriangle className="size-4 shrink-0" />
            <span>{isQuit ? t('确认退出群聊', 'Leave group chat?') : t('确认删除好友', 'Delete friend?')}</span>
          </DialogTitle>
          <DialogDescription>
            {isQuit
              ? t('退出后将离开该微信群并解绑同步，无法再收到群内新消息。此操作不可撤销。', 'You will leave this WeChat group and stop receiving new messages. This cannot be undone.')
              : t('将从微信通讯录中永久删除该好友并解除绑定。此操作不可撤销。', 'This friend will be permanently removed from your WeChat contacts and unbound. This cannot be undone.')}
          </DialogDescription>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <div className="rounded-[8px] border border-destructive/25 bg-destructive/5 px-3 py-2 text-xs">
            <div className="truncate font-semibold text-foreground">{contact.name || contact.wxId}</div>
            <div className="truncate font-mono text-[11px] text-muted-foreground">{contact.wxId}</div>
          </div>
          {err && (
            <Alert variant="destructive" className="py-2">
              <AlertDescription className="text-xs">{err}</AlertDescription>
            </Alert>
          )}
          <div className="flex justify-end gap-2 pt-1">
            <Button type="button" variant="outline" size="sm" disabled={busy} onClick={onClose}>
              {t('取消', 'Cancel')}
            </Button>
            <Button type="button" variant="destructive" size="sm" disabled={busy} onClick={() => void confirm()}>
              {busy && <Spinner />}
              {isQuit ? t('确认退出群聊', 'Leave Group') : t('确认删除好友', 'Delete Friend')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  )
}
