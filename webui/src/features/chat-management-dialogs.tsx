import {useEffect, useMemo, useState} from 'react'
import {
  Check,
  Lock,
  LogOut,
  Megaphone,
  MoreHorizontal,
  Plus,
  Search,
  ShieldCheck,
  Trash2,
  UserPlus,
  Users,
  X,
} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, DialogTrigger} from '@/components/ui/dialog'
import {Input} from '@/components/ui/input'
import {Textarea} from '@/components/ui/textarea'
import {Badge} from '@/components/ui/badge'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Spinner} from '@/components/ui/spinner'
import {ContactAvatar} from './message-content'
import {
  messagesApi,
  messageError,
  type Contact,
  type Member,
  type RoomManagementInfo,
} from '@/lib/messages-api'
import {cn} from '@/lib/utils'

function isSelectableFriend(c: Contact, excluded?: Set<string>): boolean {
  if (c.kind !== 'contact') return false
  if (c.category && !['person', 'enterprise', 'unknown'].includes(c.category)) return false
  if (c.wxId.endsWith('@chatroom') || c.wxId.startsWith('gh_')) return false
  if (['filehelper', 'weixin', 'fmessage', 'medianote', 'floatbottle', 'qmessage', 'qqmail'].includes(c.wxId)) return false
  if (excluded?.has(c.wxId)) return false
  return true
}

function FriendPickerList({
  token,
  open,
  excluded,
  selected,
  onToggle,
  onAuthError,
}: {
  token: string
  open: boolean
  excluded?: Set<string>
  selected: Map<string, Contact>
  onToggle: (contact: Contact) => void
  onAuthError: (error: unknown) => void
}) {
  const [query, setQuery] = useState('')
  const [rows, setRows] = useState<Contact[]>([])
  const [offset, setOffset] = useState(0)
  const [hasMore, setHasMore] = useState(false)
  const [loading, setLoading] = useState(false)
  const [moreBusy, setMoreBusy] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    if (!open) return
    const controller = new AbortController()
    setLoading(true)
    setError('')
    const timer = window.setTimeout(() => {
      messagesApi.contacts(token, query, 'person', 0, controller.signal, 'letter').then(page => {
        if (controller.signal.aborted) return
        setRows(page.contacts)
        setOffset(page.offset)
        setHasMore(page.hasMore)
      }).catch(err => {
        if (!controller.signal.aborted) {
          setError(messageError(err))
          onAuthError(err)
        }
      }).finally(() => {
        if (!controller.signal.aborted) setLoading(false)
      })
    }, query ? 220 : 0)
    return () => {
      window.clearTimeout(timer)
      controller.abort()
    }
  }, [open, token, query, onAuthError])

  const loadMore = async () => {
    if (moreBusy || !hasMore) return
    setMoreBusy(true)
    try {
      const page = await messagesApi.contacts(token, query, 'person', offset, undefined, 'letter')
      setRows(prev => [...new Map([...prev, ...page.contacts].map(c => [c.wxId, c])).values()])
      setOffset(page.offset)
      setHasMore(page.hasMore)
    } catch (err) {
      setError(messageError(err))
      onAuthError(err)
    } finally {
      setMoreBusy(false)
    }
  }

  const visible = useMemo(() => rows.filter(c => isSelectableFriend(c, excluded)), [rows, excluded])

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2">
      <div className="relative">
        <Search className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" />
        <Input
          aria-label="搜索好友"
          placeholder="搜索好友昵称或备注"
          value={query}
          maxLength={60}
          onChange={e => setQuery(e.target.value)}
          className="h-8 bg-black/[0.04] pl-8 text-[13px] dark:bg-white/[0.06]"
        />
      </div>
      {error && <Alert variant="destructive" className="py-2"><AlertDescription className="text-xs">{error}</AlertDescription></Alert>}
      <div className="wx-scroll flex max-h-64 min-h-[160px] flex-col overflow-y-auto rounded-md border bg-background">
        {loading ? (
          <div className="flex flex-1 items-center justify-center py-8"><Spinner /></div>
        ) : !visible.length ? (
          <p className="py-8 text-center text-xs text-muted-foreground">未找到可选好友</p>
        ) : (
          visible.map(contact => {
            const checked = selected.has(contact.wxId)
            return (
              <button
                key={contact.wxId}
                type="button"
                onClick={() => onToggle(contact)}
                className="flex w-full items-center gap-2.5 px-3 py-2 text-left transition-colors hover:bg-accent/60"
              >
                <span
                  className={cn(
                    'flex size-4 shrink-0 items-center justify-center rounded-full border transition-colors',
                    checked ? 'border-[#07C160] bg-[#07C160] text-white' : 'border-muted-foreground/40 bg-transparent',
                  )}
                >
                  {checked && <Check className="size-3" />}
                </span>
                <ContactAvatar token={token} wxId={contact.wxId} name={contact.name} available={contact.hasAvatar} className="size-8 rounded-[4px]" />
                <span className="min-w-0 flex-1 truncate text-[13.5px]">{contact.name || contact.wxId}</span>
              </button>
            )
          })
        )}
        {hasMore && (
          <Button variant="ghost" size="sm" className="mx-auto my-1 text-xs" disabled={moreBusy} onClick={loadMore}>
            {moreBusy && <Spinner className="size-3" />} 加载更多好友
          </Button>
        )}
      </div>
    </div>
  )
}

/** WeChat Desktop "+" button dialog for creating a new group chat. */
export function CreateGroupDialog({
  token,
  online,
  demo,
  onCreated,
  onAuthError,
}: {
  token: string
  online: boolean
  demo?: boolean
  onCreated: (roomWxId: string, name: string) => void
  onAuthError: (error: unknown) => void
}) {
  const [open, setOpen] = useState(false)
  const [selected, setSelected] = useState<Map<string, Contact>>(new Map())
  const [groupName, setGroupName] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  const toggle = (contact: Contact) => {
    setSelected(prev => {
      const next = new Map(prev)
      if (next.has(contact.wxId)) next.delete(contact.wxId)
      else if (next.size < 40) next.set(contact.wxId, contact)
      return next
    })
  }

  const handleOpenChange = (next: boolean) => {
    setOpen(next)
    if (next) {
      setSelected(new Map())
      setGroupName('')
      setError('')
    }
  }

  const submit = async () => {
    if (busy || selected.size < 2) return
    setBusy(true)
    setError('')
    try {
      const res = await messagesApi.createGroup(token, Array.from(selected.keys()), groupName)
      setOpen(false)
      onCreated(res.roomWxId, res.name || groupName.trim() || '新建群聊')
    } catch (err) {
      setError(messageError(err))
      onAuthError(err)
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open={open} onOpenChange={handleOpenChange}>
      <DialogTrigger asChild>
        <Button
          variant="ghost"
          size="icon"
          className="size-8 shrink-0 rounded-md bg-black/[0.05] text-foreground/75 hover:bg-black/[0.09] hover:text-foreground dark:bg-white/[0.08] dark:hover:bg-white/[0.14]"
          aria-label="发起群聊"
          title="发起群聊"
          disabled={!online || Boolean(demo)}
        >
          <Plus className="size-4" />
        </Button>
      </DialogTrigger>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2 text-base">
            <Users className="size-4 text-[#07C160]" /> 发起微信群聊
          </DialogTitle>
          <DialogDescription>至少选择 2 位微信好友（含自己共 3 人）即可创建群聊，群名可留空后续修改。</DialogDescription>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          {selected.size > 0 && (
            <div className="flex flex-wrap gap-1.5">
              {Array.from(selected.values()).map(item => (
                <Badge key={item.wxId} variant="secondary" className="gap-1 pr-1 text-xs font-normal">
                  <span className="max-w-[100px] truncate">{item.name || item.wxId}</span>
                  <button type="button" aria-label={`移除 ${item.name}`} onClick={() => toggle(item)} className="rounded hover:bg-black/10 dark:hover:bg-white/10">
                    <X className="size-3" />
                  </button>
                </Badge>
              ))}
            </div>
          )}
          <FriendPickerList token={token} open={open} selected={selected} onToggle={toggle} onAuthError={onAuthError} />
          <div className="flex flex-col gap-1">
            <label htmlFor="create-group-name" className="text-xs text-muted-foreground">群名称（可选，创建后自动设置）</label>
            <Input
              id="create-group-name"
              placeholder="留空则使用微信默认群名"
              maxLength={64}
              value={groupName}
              onChange={e => setGroupName(e.target.value)}
              className="h-8 text-[13px]"
            />
          </div>
          {error && <Alert variant="destructive" className="py-2"><AlertDescription className="text-xs">{error}</AlertDescription></Alert>}
          <div className="flex items-center justify-end gap-2 pt-1">
            <Button variant="outline" size="sm" disabled={busy} onClick={() => setOpen(false)}>取消</Button>
            <Button
              size="sm"
              className="bg-[#07C160] text-white hover:bg-[#06AD56]"
              disabled={busy || selected.size < 2 || !online}
              onClick={submit}
            >
              {busy ? <Spinner className="size-3.5" /> : `创建群聊 (${selected.size})`}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  )
}

/** WeChat Desktop top-right "..." dialog for Group Management (name, announcement, invite, quit) & Friend Deletion. */
export function ChatInfoDialog({
  token,
  contact,
  online,
  demo,
  onRenamed,
  onRemoved,
  onAuthError,
}: {
  token: string
  contact: Contact
  online: boolean
  demo?: boolean
  onRenamed?: (newName: string) => void
  onRemoved?: () => void
  onAuthError: (error: unknown) => void
}) {
  const isGroup = contact.kind === 'group' && contact.wxId.endsWith('@chatroom')
  const isDeletableFriend = contact.kind === 'contact'
    && !contact.wxId.endsWith('@chatroom')
    && !contact.wxId.startsWith('gh_')
    && !['official', 'service'].includes(contact.category || '')
    && !['filehelper', 'weixin', 'fmessage', 'medianote', 'floatbottle', 'qmessage', 'qqmail'].includes(contact.wxId)

  const [open, setOpen] = useState(false)
  const [subView, setSubView] = useState<'main' | 'invite'>('main')
  const [info, setInfo] = useState<RoomManagementInfo | null>(null)
  const [members, setMembers] = useState<Member[]>([])
  const [loading, setLoading] = useState(false)
  const [nameInput, setNameInput] = useState(contact.name || '')
  const [announceInput, setAnnounceInput] = useState('')
  const [inviteSelected, setInviteSelected] = useState<Map<string, Contact>>(new Map())
  const [confirmDanger, setConfirmDanger] = useState(false)
  const [busyAction, setBusyAction] = useState<string>('')
  const [feedback, setFeedback] = useState<{kind: 'ok' | 'err'; text: string} | null>(null)

  useEffect(() => {
    if (!open || !isGroup) return
    const controller = new AbortController()
    setLoading(true)
    setFeedback(null)
    Promise.all([
      messagesApi.groupInfo(token, contact.wxId, controller.signal),
      messagesApi.members(token, contact.wxId, '', 0, false, controller.signal).catch(() => ({members: [], total: 0, hasMore: false, offset: 0})),
    ]).then(([roomInfo, memberPage]) => {
      if (controller.signal.aborted) return
      setInfo(roomInfo)
      setNameInput(roomInfo.name || contact.name || '')
      setAnnounceInput(roomInfo.announcement || '')
      setMembers(memberPage.members)
    }).catch(err => {
      if (!controller.signal.aborted) {
        setFeedback({kind: 'err', text: messageError(err)})
        onAuthError(err)
      }
    }).finally(() => {
      if (!controller.signal.aborted) setLoading(false)
    })
    return () => controller.abort()
  }, [open, isGroup, token, contact.wxId, contact.name, onAuthError])

  if (!isGroup && !isDeletableFriend) return null

  const existingMemberSet = new Set(members.map(m => m.wxId))
  const handleOpenChange = (next: boolean) => {
    setOpen(next)
    if (next) {
      setSubView('main')
      setConfirmDanger(false)
      setFeedback(null)
      setInviteSelected(new Map())
    }
  }

  const saveGroupName = async () => {
    if (!nameInput.trim() || busyAction) return
    setBusyAction('name')
    setFeedback(null)
    try {
      const res = await messagesApi.renameGroup(token, contact.wxId, nameInput.trim())
      setInfo(prev => prev ? {...prev, name: res.name} : prev)
      setFeedback({kind: 'ok', text: `群名称已更新为「${res.name}」`})
      onRenamed?.(res.name)
    } catch (err) {
      setFeedback({kind: 'err', text: messageError(err)})
      onAuthError(err)
    } finally {
      setBusyAction('')
    }
  }

  const saveAnnouncement = async (clear = false) => {
    if (busyAction) return
    setBusyAction('announce')
    setFeedback(null)
    try {
      const value = clear ? '-' : announceInput.trim()
      const res = await messagesApi.setGroupAnnouncement(token, contact.wxId, value)
      setAnnounceInput(res.announcement)
      setInfo(prev => prev ? {...prev, announcement: res.announcement} : prev)
      setFeedback({kind: 'ok', text: res.announcement ? '群公告已发布' : '群公告已清空'})
    } catch (err) {
      setFeedback({kind: 'err', text: messageError(err)})
      onAuthError(err)
    } finally {
      setBusyAction('')
    }
  }

  const submitInvite = async () => {
    if (busyAction || !inviteSelected.size) return
    setBusyAction('invite')
    setFeedback(null)
    try {
      const res = await messagesApi.inviteGroupMembers(token, contact.wxId, Array.from(inviteSelected.keys()))
      const refreshed = await messagesApi.members(token, contact.wxId, '', 0, true).catch(() => null)
      if (refreshed) setMembers(refreshed.members)
      setInviteSelected(new Map())
      setSubView('main')
      setFeedback({
        kind: 'ok',
        text: res.mode === 'added'
          ? `已直接拉入 ${res.memberWxIds.length} 位好友进群`
          : `已向 ${res.memberWxIds.length} 位好友发送入群邀请`,
      })
    } catch (err) {
      setFeedback({kind: 'err', text: messageError(err)})
      onAuthError(err)
    } finally {
      setBusyAction('')
    }
  }

  const executeDangerAction = async () => {
    if (busyAction) return
    setBusyAction('danger')
    setFeedback(null)
    try {
      if (isGroup) await messagesApi.quitGroup(token, contact.wxId)
      else await messagesApi.deleteFriend(token, contact.wxId)
      setOpen(false)
      onRemoved?.()
    } catch (err) {
      setFeedback({kind: 'err', text: messageError(err)})
      onAuthError(err)
    } finally {
      setBusyAction('')
    }
  }

  const canManageAdminSettings = Boolean(info?.isAdmin) && online && !demo

  return (
    <Dialog open={open} onOpenChange={handleOpenChange}>
      <DialogTrigger asChild>
        <Button
          variant="ghost"
          size="icon"
          className="size-8 rounded-md text-foreground/70 hover:bg-black/[0.06] hover:text-foreground dark:hover:bg-white/[0.08]"
          aria-label={isGroup ? '群聊管理' : '好友信息'}
          title={isGroup ? '群聊信息与管理' : '好友信息与管理'}
        >
          <MoreHorizontal className="size-[18px]" />
        </Button>
      </DialogTrigger>
      <DialogContent className="max-h-[88dvh] overflow-y-auto sm:max-w-md">
        {subView === 'invite' && isGroup ? (
          <>
            <DialogHeader>
              <DialogTitle className="flex items-center gap-2 text-base">
                <UserPlus className="size-4 text-[#07C160]" /> 邀请好友进群
              </DialogTitle>
              <DialogDescription>超过 40 人或开启群主确认的群将自动发送入群邀请。</DialogDescription>
            </DialogHeader>
            <div className="flex flex-col gap-3">
              <FriendPickerList
                token={token}
                open={open && subView === 'invite'}
                excluded={existingMemberSet}
                selected={inviteSelected}
                onToggle={c => setInviteSelected(prev => {
                  const next = new Map(prev)
                  if (next.has(c.wxId)) next.delete(c.wxId)
                  else if (next.size < 40) next.set(c.wxId, c)
                  return next
                })}
                onAuthError={onAuthError}
              />
              {feedback && (
                <Alert variant={feedback.kind === 'err' ? 'destructive' : 'default'} className="py-2">
                  <AlertDescription className="text-xs">{feedback.text}</AlertDescription>
                </Alert>
              )}
              <div className="flex justify-end gap-2">
                <Button variant="outline" size="sm" disabled={Boolean(busyAction)} onClick={() => setSubView('main')}>返回</Button>
                <Button
                  size="sm"
                  className="bg-[#07C160] text-white hover:bg-[#06AD56]"
                  disabled={Boolean(busyAction) || !inviteSelected.size || !online}
                  onClick={submitInvite}
                >
                  {busyAction === 'invite' ? <Spinner className="size-3.5" /> : `确认邀请 (${inviteSelected.size})`}
                </Button>
              </div>
            </div>
          </>
        ) : isGroup ? (
          <>
            <DialogHeader>
              <DialogTitle className="flex items-center justify-between gap-2 pr-6 text-base">
                <span className="truncate">{info?.name || contact.name || contact.wxId}</span>
                {info && (
                  <Badge variant={info.isAdmin ? 'default' : 'secondary'} className={cn('shrink-0 text-[11px]', info.isAdmin && 'bg-[#07C160] hover:bg-[#07C160]')}>
                    {info.isOwner ? '群主' : info.isAdmin ? '群管理员' : '普通成员'}
                  </Badge>
                )}
              </DialogTitle>
              <DialogDescription className="text-xs">
                {info ? `共 ${info.memberCount || members.length} 位成员 · ${contact.wxId}` : contact.wxId}
              </DialogDescription>
            </DialogHeader>
            {loading ? (
              <div className="flex justify-center py-8"><Spinner /></div>
            ) : (
              <div className="flex flex-col gap-4">
                {feedback && (
                  <Alert variant={feedback.kind === 'err' ? 'destructive' : 'default'} className="py-2">
                    <AlertDescription className="text-xs">{feedback.text}</AlertDescription>
                  </Alert>
                )}

                {/* WeChat-style member avatar grid with dashed "+" invite tile */}
                <div>
                  <div className="mb-2 flex items-center justify-between text-xs text-muted-foreground">
                    <span>群成员</span>
                    <span>{info?.memberCount || members.length} 人</span>
                  </div>
                  <div className="grid grid-cols-5 gap-2.5 rounded-lg bg-black/[0.03] p-3 dark:bg-white/[0.04]">
                    {members.slice(0, 9).map(member => (
                      <div key={member.wxId} className="flex flex-col items-center gap-1">
                        <ContactAvatar token={token} wxId={member.wxId} name={member.displayName || member.name} available={member.hasAvatar} roomId={contact.wxId} className="size-10 rounded-[4px]" />
                        <span className="w-full truncate text-center text-[11px] text-muted-foreground">{member.displayName || member.name}</span>
                      </div>
                    ))}
                    <button
                      type="button"
                      disabled={!online || Boolean(demo)}
                      onClick={() => {setFeedback(null); setSubView('invite')}}
                      className="flex flex-col items-center gap-1 disabled:opacity-40"
                    >
                      <span className="flex size-10 items-center justify-center rounded-[4px] border border-dashed border-muted-foreground/45 text-muted-foreground transition-colors hover:border-[#07C160] hover:text-[#07C160]">
                        <Plus className="size-4" />
                      </span>
                      <span className="text-[11px] text-muted-foreground">邀请</span>
                    </button>
                  </div>
                </div>

                {/* Group Name (Admin-only) */}
                <div className="flex flex-col gap-1.5">
                  <div className="flex items-center justify-between">
                    <label htmlFor="wx-group-name-edit" className="flex items-center gap-1.5 text-xs font-medium text-foreground">
                      <ShieldCheck className="size-3.5 text-[#07C160]" /> 群聊名称
                    </label>
                    {!info?.isAdmin && (
                      <span className="flex items-center gap-1 text-[11px] text-muted-foreground"><Lock className="size-3" /> 仅群主/管理员可修改</span>
                    )}
                  </div>
                  <div className="flex gap-2">
                    <Input
                      id="wx-group-name-edit"
                      value={nameInput}
                      maxLength={64}
                      disabled={!canManageAdminSettings || Boolean(busyAction)}
                      onChange={e => setNameInput(e.target.value)}
                      className="h-8 flex-1 text-[13px]"
                    />
                    <Button
                      size="sm"
                      className="h-8 bg-[#07C160] px-3 text-xs text-white hover:bg-[#06AD56]"
                      disabled={!canManageAdminSettings || !nameInput.trim() || nameInput.trim() === (info?.name || '') || Boolean(busyAction)}
                      onClick={saveGroupName}
                    >
                      {busyAction === 'name' ? <Spinner className="size-3" /> : '保存'}
                    </Button>
                  </div>
                </div>

                {/* Group Announcement (Admin-only) */}
                <div className="flex flex-col gap-1.5">
                  <div className="flex items-center justify-between">
                    <label htmlFor="wx-group-announce-edit" className="flex items-center gap-1.5 text-xs font-medium text-foreground">
                      <Megaphone className="size-3.5 text-[#07C160]" /> 群公告
                    </label>
                    {!info?.isAdmin && (
                      <span className="flex items-center gap-1 text-[11px] text-muted-foreground"><Lock className="size-3" /> 仅群主/管理员可修改</span>
                    )}
                  </div>
                  <Textarea
                    id="wx-group-announce-edit"
                    value={announceInput}
                    maxLength={2000}
                    rows={3}
                    placeholder={info?.isAdmin ? '输入群公告内容…' : '暂无群公告'}
                    disabled={!canManageAdminSettings || Boolean(busyAction)}
                    onChange={e => setAnnounceInput(e.target.value)}
                    className="resize-none text-[13px]"
                  />
                  {info?.isAdmin && (
                    <div className="flex justify-end gap-2">
                      {info.announcement && (
                        <Button variant="outline" size="sm" className="h-7 text-xs" disabled={!canManageAdminSettings || Boolean(busyAction)} onClick={() => void saveAnnouncement(true)}>
                          清空公告
                        </Button>
                      )}
                      <Button
                        size="sm"
                        className="h-7 bg-[#07C160] px-3 text-xs text-white hover:bg-[#06AD56]"
                        disabled={!canManageAdminSettings || announceInput.trim() === (info?.announcement || '') || Boolean(busyAction)}
                        onClick={() => void saveAnnouncement(false)}
                      >
                        {busyAction === 'announce' ? <Spinner className="size-3" /> : '发布公告'}
                      </Button>
                    </div>
                  )}
                </div>

                {/* Danger zone: Quit Group */}
                <div className="border-t pt-3">
                  {confirmDanger ? (
                    <div className="flex flex-col gap-2 rounded-md border border-destructive/30 bg-destructive/5 p-3">
                      <p className="text-xs text-destructive">确认退出微信群「{info?.name || contact.name}」？退出后不可撤销，本地绑定将同步解除。</p>
                      <div className="flex justify-end gap-2">
                        <Button variant="outline" size="sm" className="h-7 text-xs" disabled={Boolean(busyAction)} onClick={() => setConfirmDanger(false)}>取消</Button>
                        <Button variant="destructive" size="sm" className="h-7 text-xs" disabled={Boolean(busyAction)} onClick={executeDangerAction}>
                          {busyAction === 'danger' ? <Spinner className="size-3" /> : '确认退出群聊'}
                        </Button>
                      </div>
                    </div>
                  ) : (
                    <Button
                      variant="ghost"
                      className="w-full justify-center gap-1.5 text-destructive hover:bg-destructive/10 hover:text-destructive"
                      disabled={!online || Boolean(demo)}
                      onClick={() => setConfirmDanger(true)}
                    >
                      <LogOut className="size-4" /> 退出群聊
                    </Button>
                  )}
                </div>
              </div>
            )}
          </>
        ) : (
          <>
            <DialogHeader>
              <DialogTitle className="text-base">好友信息</DialogTitle>
              <DialogDescription className="text-xs">管理当前微信好友</DialogDescription>
            </DialogHeader>
            <div className="flex flex-col gap-4">
              <div className="flex items-center gap-3 rounded-lg bg-black/[0.03] p-3 dark:bg-white/[0.04]">
                <ContactAvatar token={token} wxId={contact.wxId} name={contact.name} available={contact.hasAvatar} className="size-12 rounded-[5px]" />
                <div className="min-w-0 flex-1">
                  <p className="truncate text-[15px] font-medium text-foreground">{contact.name || contact.wxId}</p>
                  {contact.nickname && contact.nickname !== contact.name && (
                    <p className="truncate text-xs text-muted-foreground">昵称：{contact.nickname}</p>
                  )}
                  <p className="truncate text-[11px] text-muted-foreground">微信 ID：{contact.wxId}</p>
                </div>
              </div>
              {feedback && (
                <Alert variant={feedback.kind === 'err' ? 'destructive' : 'default'} className="py-2">
                  <AlertDescription className="text-xs">{feedback.text}</AlertDescription>
                </Alert>
              )}
              <div className="border-t pt-3">
                {confirmDanger ? (
                  <div className="flex flex-col gap-2 rounded-md border border-destructive/30 bg-destructive/5 p-3">
                    <p className="text-xs text-destructive">确认删除微信好友「{contact.name || contact.wxId}」？删除后不可撤销，本地缓存与绑定会一并解除。</p>
                    <div className="flex justify-end gap-2">
                      <Button variant="outline" size="sm" className="h-7 text-xs" disabled={Boolean(busyAction)} onClick={() => setConfirmDanger(false)}>取消</Button>
                      <Button variant="destructive" size="sm" className="h-7 text-xs" disabled={Boolean(busyAction)} onClick={executeDangerAction}>
                        {busyAction === 'danger' ? <Spinner className="size-3" /> : '确认删除好友'}
                      </Button>
                    </div>
                  </div>
                ) : (
                  <Button
                    variant="ghost"
                    className="w-full justify-center gap-1.5 text-destructive hover:bg-destructive/10 hover:text-destructive"
                    disabled={!online || Boolean(demo)}
                    onClick={() => setConfirmDanger(true)}
                  >
                    <Trash2 className="size-4" /> 删除好友
                  </Button>
                )}
              </div>
            </div>
          </>
        )}
      </DialogContent>
    </Dialog>
  )
}
