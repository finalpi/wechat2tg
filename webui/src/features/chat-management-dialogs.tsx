import {useEffect, useMemo, useState} from 'react'
import {Lock, Megaphone, ShieldCheck} from 'lucide-react'
import {
  CfAdd as Plus,
  CfCheck as Check,
  CfContacts as Users,
  CfLogout as LogOut,
  CfMenuDots as MoreHorizontal,
  CfPersonAdd as UserPlus,
  CfRemove as X,
  CfSearch as Search,
  CfTrash as Trash2,
} from '@/components/campfire-icons'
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
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

function isSelectableFriend(c: Contact, excluded?: Set<string>): boolean {
  if (c.kind !== 'contact') return false
  if (c.category && !['person', 'enterprise', 'unknown'].includes(c.category)) return false
  if (c.wxId.endsWith('@chatroom') || c.wxId.startsWith('gh_')) return false
  if (['filehelper', 'weixin', 'fmessage', 'medianote', 'floatbottle', 'qmessage', 'qqmail'].includes(c.wxId)) return false
  if (excluded?.has(c.wxId)) return false
  return true
}

export function FriendPickerList({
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
  const {t} = useI18n()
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
          aria-label={t('搜索好友', 'Search friends')}
          placeholder={t('搜索好友昵称或备注', 'Search friend name or remark')}
          value={query}
          maxLength={60}
          onChange={e => setQuery(e.target.value)}
          className="h-8 rounded-xl bg-background/60 pl-8 text-xs"
        />
      </div>
      {error && <Alert variant="destructive" className="py-2"><AlertDescription className="text-xs">{error}</AlertDescription></Alert>}
      <div className="wx-scroll flex max-h-64 min-h-[160px] flex-col overflow-y-auto rounded-md border bg-background">
        {loading ? (
          <div className="flex flex-1 items-center justify-center py-8"><Spinner /></div>
        ) : !visible.length ? (
          <p className="py-8 text-center text-xs text-muted-foreground">{t('未找到可选好友', 'No selectable friends found')}</p>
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
                    checked ? 'border-primary bg-primary text-primary-foreground' : 'border-muted-foreground/40 bg-transparent',
                  )}
                >
                  {checked && <Check className="size-3" />}
                </span>
                <ContactAvatar token={token} wxId={contact.wxId} name={contact.name} available={contact.hasAvatar} className="size-8 rounded-xl" />
                <span className="min-w-0 flex-1 truncate text-[13.5px]">{contact.name || contact.wxId}</span>
              </button>
            )
          })
        )}
        {hasMore && (
          <Button variant="ghost" size="sm" className="mx-auto my-1 text-xs" disabled={moreBusy} onClick={loadMore}>
            {moreBusy && <Spinner className="size-3" />} {t('加载更多好友', 'Load more friends')}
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
  const {t} = useI18n()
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
      onCreated(res.roomWxId, res.name || groupName.trim() || t('新建群聊', 'New Group'))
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
          className="size-8 shrink-0 rounded-full bg-transparent text-muted-foreground hover:bg-transparent hover:text-foreground"
          aria-label={t('发起群聊', 'New group chat')}
          title={t('发起群聊', 'New group chat')}
          disabled={!online || Boolean(demo)}
        >
          <Plus className="size-4" />
        </Button>
      </DialogTrigger>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2 text-base">
            <Users className="size-4 text-primary" /> {t('发起微信群聊', 'Create WeChat Group')}
          </DialogTitle>
          <DialogDescription>{t('至少选择 2 位微信好友（含自己共 3 人）即可创建群聊，群名可留空后续修改。', 'Select at least 2 friends to create a group. Group name is optional.')}</DialogDescription>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          {selected.size > 0 && (
            <div className="flex flex-wrap gap-1.5">
              {Array.from(selected.values()).map(item => (
                <Badge key={item.wxId} variant="secondary" className="gap-1 pr-1 text-xs font-normal">
                  <span className="max-w-[100px] truncate">{item.name || item.wxId}</span>
                  <button type="button" aria-label={t('移除 {name}', 'Remove {name}', {name: item.name})} onClick={() => toggle(item)} className="rounded hover:bg-accent">
                    <X className="size-3" />
                  </button>
                </Badge>
              ))}
            </div>
          )}
          <FriendPickerList token={token} open={open} selected={selected} onToggle={toggle} onAuthError={onAuthError} />
          <div className="flex flex-col gap-1">
            <label htmlFor="create-group-name" className="text-xs text-muted-foreground">{t('群名称（可选，创建后自动设置）', 'Group name (optional)')}</label>
            <Input
              id="create-group-name"
              placeholder={t('留空则使用微信默认群名', 'Leave empty for default WeChat name')}
              maxLength={64}
              value={groupName}
              onChange={e => setGroupName(e.target.value)}
              className="h-8 text-[13px]"
            />
          </div>
          {error && <Alert variant="destructive" className="py-2"><AlertDescription className="text-xs">{error}</AlertDescription></Alert>}
          <div className="flex items-center justify-end gap-2 pt-1">
            <Button variant="outline" size="sm" disabled={busy} onClick={() => setOpen(false)}>{t('取消', 'Cancel')}</Button>
            <Button
              size="sm"
              className="rounded-xl"
              disabled={busy || selected.size < 2 || !online}
              onClick={submit}
            >
              {busy ? <Spinner className="size-3.5" /> : t('创建群聊 ({n})', 'Create Group ({n})', {n: selected.size})}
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
  onChanged,
  onAuthError,
}: {
  token: string
  contact: Contact
  online: boolean
  demo?: boolean
  onRenamed?: (newName: string) => void
  onRemoved?: () => void
  onChanged?: () => void
  onAuthError: (error: unknown) => void
}) {
  const {t} = useI18n()
  const isGroup = contact.kind === 'group' && contact.wxId.endsWith('@chatroom')
  const isDeletableFriend = contact.kind === 'contact'
    && !contact.wxId.endsWith('@chatroom')
    && !contact.wxId.endsWith('@im.chatroom')
    && !contact.wxId.endsWith('@openim')
    && !contact.wxId.startsWith('gh_')
    && !['official', 'service'].includes(contact.category || '')
    && !['filehelper', 'weixin', 'fmessage', 'medianote', 'floatbottle', 'qmessage', 'qqmail'].includes(contact.wxId)

  const [open, setOpen] = useState(false)
  const [subView, setSubView] = useState<'main' | 'invite'>('main')
  const [info, setInfo] = useState<RoomManagementInfo | null>(null)
  const [members, setMembers] = useState<Member[]>([])
  const [loading, setLoading] = useState(false)
  const [nameInput, setNameInput] = useState(contact.name || '')
  const [remarkInput, setRemarkInput] = useState(contact.name && contact.name !== contact.nickname ? contact.name : '')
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
      setRemarkInput(contact.name && contact.name !== contact.nickname ? contact.name : '')
    }
  }

  const saveFriendRemark = async (clear = false) => {
    if (busyAction) return
    const nextRemark = clear ? '' : remarkInput.trim()
    setBusyAction('remark')
    setFeedback(null)
    try {
      await messagesApi.setRemark(token, contact.wxId, nextRemark)
      setRemarkInput(nextRemark)
      onRenamed?.(nextRemark || contact.nickname || contact.wxId)
      setFeedback({kind: 'ok', text: nextRemark ? t('备注已更新为「{name}」', 'Remark updated to "{name}"', {name: nextRemark}) : t('备注已清空', 'Remark cleared')})
      onChanged?.()
    } catch (err) {
      setFeedback({kind: 'err', text: messageError(err)})
      onAuthError(err)
    } finally {
      setBusyAction('')
    }
  }

  const saveGroupName = async () => {
    if (!nameInput.trim() || busyAction) return
    setBusyAction('name')
    setFeedback(null)
    try {
      const res = await messagesApi.renameGroup(token, contact.wxId, nameInput.trim())
      setInfo(prev => prev ? {...prev, name: res.name} : prev)
      setFeedback({kind: 'ok', text: t('群名称已更新为「{name}」', 'Group renamed to "{name}"', {name: res.name})})
      onRenamed?.(res.name)
      onChanged?.()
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
      setFeedback({kind: 'ok', text: res.announcement ? t('群公告已发布', 'Announcement published') : t('群公告已清空', 'Announcement cleared')})
      onChanged?.()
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
          ? t('已直接拉入 {n} 位好友进群', 'Added {n} friends to the group', {n: res.memberWxIds.length})
          : t('已向 {n} 位好友发送入群邀请', 'Sent group invitations to {n} friends', {n: res.memberWxIds.length}),
      })
      onChanged?.()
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
          className="size-8 rounded-lg text-muted-foreground hover:bg-accent hover:text-foreground"
          aria-label={isGroup ? t('群聊管理', 'Group management') : t('好友信息', 'Friend info')}
          title={isGroup ? t('群聊信息与管理', 'Group info & settings') : t('好友信息与管理', 'Friend info & settings')}
        >
          <MoreHorizontal className="size-[18px]" />
        </Button>
      </DialogTrigger>
      <DialogContent className="max-h-[88dvh] overflow-y-auto sm:max-w-md">
        {subView === 'invite' && isGroup ? (
          <>
            <DialogHeader>
              <DialogTitle className="flex items-center gap-2 text-base">
                <UserPlus className="size-4 text-primary" /> {t('邀请好友进群', 'Invite Friends')}
              </DialogTitle>
              <DialogDescription>{t('超过 40 人或开启群主确认的群将自动发送入群邀请。', 'Groups over 40 members or with approval enabled receive invite links automatically.')}</DialogDescription>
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
                <Button variant="outline" size="sm" disabled={Boolean(busyAction)} onClick={() => setSubView('main')}>{t('返回', 'Back')}</Button>
                <Button
                  size="sm"
                  className="rounded-xl"
                  disabled={Boolean(busyAction) || !inviteSelected.size || !online}
                  onClick={submitInvite}
                >
                  {busyAction === 'invite' ? <Spinner className="size-3.5" /> : t('确认邀请 ({n})', 'Invite ({n})', {n: inviteSelected.size})}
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
                  <Badge variant={info.isAdmin ? 'default' : 'secondary'} className="shrink-0 text-[11px]">
                    {info.isOwner ? t('群主', 'Owner') : info.isAdmin ? t('群管理员', 'Admin') : t('普通成员', 'Member')}
                  </Badge>
                )}
              </DialogTitle>
              <DialogDescription className="text-xs">
                {info ? t('共 {n} 位成员 · {id}', '{n} members · {id}', {n: info.memberCount || members.length, id: contact.wxId}) : contact.wxId}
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
                    <span>{t('群成员', 'Members')}</span>
                    <span>{t('{n} 人', '{n}', {n: info?.memberCount || members.length})}</span>
                  </div>
                  <div className="grid grid-cols-5 gap-2.5 rounded-xl border border-border/70 bg-background/45 p-3">
                    {members.slice(0, 9).map(member => (
                      <div key={member.wxId} className="flex flex-col items-center gap-1">
                        <ContactAvatar token={token} wxId={member.wxId} name={member.displayName || member.name} available={member.hasAvatar} roomId={contact.wxId} className="size-10 rounded-xl" />
                        <span className="w-full truncate text-center text-[11px] text-muted-foreground">{member.displayName || member.name}</span>
                      </div>
                    ))}
                    <button
                      type="button"
                      disabled={!online || Boolean(demo)}
                      onClick={() => {setFeedback(null); setSubView('invite')}}
                      className="flex flex-col items-center gap-1 disabled:opacity-40"
                    >
                      <span className="flex size-10 items-center justify-center rounded-xl border border-dashed border-muted-foreground/45 text-muted-foreground transition-colors hover:border-primary hover:text-primary">
                        <Plus className="size-4" />
                      </span>
                      <span className="text-[11px] text-muted-foreground">{t('邀请', 'Invite')}</span>
                    </button>
                  </div>
                </div>

                {/* Group Name (Admin-only) */}
                <div className="flex flex-col gap-1.5">
                  <div className="flex items-center justify-between">
                    <label htmlFor="wx-group-name-edit" className="flex items-center gap-1.5 text-xs font-medium text-foreground">
                      <ShieldCheck className="size-3.5 text-primary" /> {t('群聊名称', 'Group Name')}
                    </label>
                    {!info?.isAdmin && (
                      <span className="flex items-center gap-1 text-[11px] text-muted-foreground"><Lock className="size-3" /> {t('仅群主/管理员可修改', 'Owner / Admin only')}</span>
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
                      className="h-8 rounded-xl px-3 text-xs"
                      disabled={!canManageAdminSettings || !nameInput.trim() || nameInput.trim() === (info?.name || '') || Boolean(busyAction)}
                      onClick={saveGroupName}
                    >
                      {busyAction === 'name' ? <Spinner className="size-3" /> : t('保存', 'Save')}
                    </Button>
                  </div>
                </div>

                {/* Group Announcement (Admin-only) */}
                <div className="flex flex-col gap-1.5">
                  <div className="flex items-center justify-between">
                    <label htmlFor="wx-group-announce-edit" className="flex items-center gap-1.5 text-xs font-medium text-foreground">
                      <Megaphone className="size-3.5 text-primary" /> {t('群公告', 'Announcement')}
                    </label>
                    {!info?.isAdmin && (
                      <span className="flex items-center gap-1 text-[11px] text-muted-foreground"><Lock className="size-3" /> {t('仅群主/管理员可修改', 'Owner / Admin only')}</span>
                    )}
                  </div>
                  <Textarea
                    id="wx-group-announce-edit"
                    value={announceInput}
                    maxLength={2000}
                    rows={3}
                    placeholder={info?.isAdmin ? t('输入群公告内容…', 'Enter group announcement…') : t('暂无群公告', 'No announcement')}
                    disabled={!canManageAdminSettings || Boolean(busyAction)}
                    onChange={e => setAnnounceInput(e.target.value)}
                    className="resize-none text-[13px]"
                  />
                  {info?.isAdmin && (
                    <div className="flex justify-end gap-2">
                      {info.announcement && (
                        <Button variant="outline" size="sm" className="h-7 text-xs" disabled={!canManageAdminSettings || Boolean(busyAction)} onClick={() => void saveAnnouncement(true)}>
                          {t('清空公告', 'Clear')}
                        </Button>
                      )}
                      <Button
                        size="sm"
                        className="h-7 rounded-xl px-3 text-xs"
                        disabled={!canManageAdminSettings || announceInput.trim() === (info?.announcement || '') || Boolean(busyAction)}
                        onClick={() => void saveAnnouncement(false)}
                      >
                        {busyAction === 'announce' ? <Spinner className="size-3" /> : t('发布公告', 'Publish')}
                      </Button>
                    </div>
                  )}
                </div>

                {/* Danger zone: Quit Group */}
                <div className="border-t pt-3">
                  {confirmDanger ? (
                    <div className="flex flex-col gap-2 rounded-md border border-destructive/30 bg-destructive/5 p-3">
                      <p className="text-xs text-destructive">{t('确认退出微信群「{name}」？退出后不可撤销，本地绑定将同步解除。', 'Leave WeChat group "{name}"? This cannot be undone and removes local bindings.', {name: info?.name || contact.name})}</p>
                      <div className="flex justify-end gap-2">
                        <Button variant="outline" size="sm" className="h-7 text-xs" disabled={Boolean(busyAction)} onClick={() => setConfirmDanger(false)}>{t('取消', 'Cancel')}</Button>
                        <Button variant="destructive" size="sm" className="h-7 text-xs" disabled={Boolean(busyAction)} onClick={executeDangerAction}>
                          {busyAction === 'danger' ? <Spinner className="size-3" /> : t('确认退出群聊', 'Leave Group')}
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
                      <LogOut className="size-4" /> {t('退出群聊', 'Leave Group')}
                    </Button>
                  )}
                </div>
              </div>
            )}
          </>
        ) : (
          <>
            <DialogHeader>
              <DialogTitle className="text-base">{t('好友信息', 'Friend Info')}</DialogTitle>
              <DialogDescription className="text-xs">{t('管理当前微信好友', 'Manage this WeChat friend')}</DialogDescription>
            </DialogHeader>
            <div className="flex flex-col gap-4">
              <div className="flex items-center gap-3 rounded-xl border border-border/70 bg-background/45 p-3">
                <ContactAvatar token={token} wxId={contact.wxId} name={contact.name} available={contact.hasAvatar} className="size-12 rounded-xl" />
                <div className="min-w-0 flex-1">
                  <p className="truncate text-[15px] font-medium text-foreground">{contact.name || contact.wxId}</p>
                  {contact.nickname && contact.nickname !== contact.name && (
                    <p className="truncate text-xs text-muted-foreground">{t('昵称：{name}', 'Nickname: {name}', {name: contact.nickname})}</p>
                  )}
                  <p className="truncate text-[11px] text-muted-foreground">{t('微信 ID：{id}', 'WeChat ID: {id}', {id: contact.wxId})}</p>
                </div>
              </div>
              {feedback && (
                <Alert variant={feedback.kind === 'err' ? 'destructive' : 'default'} className="py-2">
                  <AlertDescription className="text-xs">{feedback.text}</AlertDescription>
                </Alert>
              )}
              <div className="flex flex-col gap-1.5">
                <label htmlFor="wx-friend-remark-dialog" className="text-xs font-medium text-foreground">{t('备注名称', 'Remark')}</label>
                <div className="flex gap-2">
                  <Input
                    id="wx-friend-remark-dialog"
                    value={remarkInput}
                    maxLength={100}
                    placeholder={contact.nickname || t('输入好友备注…', 'Enter remark…')}
                    disabled={!online || Boolean(demo) || Boolean(busyAction)}
                    onChange={e => setRemarkInput(e.target.value)}
                    onKeyDown={e => {if (e.key === 'Enter') {e.preventDefault(); void saveFriendRemark(false)}}}
                    className="h-8 flex-1 text-[13px]"
                  />
                  <Button
                    size="sm"
                    className="h-8 rounded-full px-3 text-xs"
                    disabled={!online || Boolean(demo) || Boolean(busyAction)}
                    onClick={() => void saveFriendRemark(false)}
                  >
                    {busyAction === 'remark' ? <Spinner className="size-3" /> : t('保存', 'Save')}
                  </Button>
                </div>
              </div>
              <div className="border-t pt-3">
                {confirmDanger ? (
                  <div className="flex flex-col gap-2 rounded-md border border-destructive/30 bg-destructive/5 p-3">
                    <p className="text-xs text-destructive">{t('确认删除微信好友「{name}」？删除后不可撤销，本地缓存与绑定会一并解除。', 'Delete WeChat friend "{name}"? This cannot be undone and clears local cache and bindings.', {name: contact.name || contact.wxId})}</p>
                    <div className="flex justify-end gap-2">
                      <Button variant="outline" size="sm" className="h-7 text-xs" disabled={Boolean(busyAction)} onClick={() => setConfirmDanger(false)}>{t('取消', 'Cancel')}</Button>
                      <Button variant="destructive" size="sm" className="h-7 text-xs" disabled={Boolean(busyAction)} onClick={executeDangerAction}>
                        {busyAction === 'danger' ? <Spinner className="size-3" /> : t('确认删除好友', 'Delete Friend')}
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
                    <Trash2 className="size-4" /> {t('删除好友', 'Delete Friend')}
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
