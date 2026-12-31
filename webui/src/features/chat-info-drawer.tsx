import {useEffect, useState} from 'react'
import {copyTextToClipboard} from '@/lib/context-menu'
import {Archive, Lock, Megaphone} from 'lucide-react'
import {
  CfAdd as Plus,
  CfCheck as Check,
  CfCopy as Copy,
  CfContacts as Users,
  CfGlobe as Compass,
  CfLogout as LogOut,
  CfPersonAdd as UserPlus,
  CfRemove as X,
  CfTrash as Trash2,
} from '@/components/campfire-icons'
import {Button} from '@/components/ui/button'
import {Input} from '@/components/ui/input'
import {Textarea} from '@/components/ui/textarea'
import {Switch} from '@/components/ui/switch'
import {Badge} from '@/components/ui/badge'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle} from '@/components/ui/dialog'
import {Spinner} from '@/components/ui/spinner'
import {messagesApi, messageError, type Contact, type ContactProfileInfo, type Member, type RoomManagementInfo} from '@/lib/messages-api'
import {useI18n} from '@/lib/i18n'
import {ContactAvatar} from './message-content'
import {FriendPickerList} from './chat-management-dialogs'
import {MomentsDialog} from './moments-dialog'

export function ChatInfoDrawer({
  token,
  contact,
  online,
  demo,
  phase = 'enter',
  onClose,
  onRenamed,
  onRemoved,
  onAuthError,
}: {
  token: string
  contact: Contact
  online: boolean
  demo?: boolean
  phase?: 'enter' | 'exit'
  onClose: () => void
  onRenamed?: (wxId: string, newName: string) => void
  onRemoved?: (wxId: string) => void
  onAuthError: (error: unknown) => void
}) {
  const {t} = useI18n()
  const [info, setInfo] = useState<RoomManagementInfo | null>(null)
  const [profile, setProfile] = useState<ContactProfileInfo | null>(null)
  const [members, setMembers] = useState<Member[]>([])
  const [loading, setLoading] = useState(false)
  const [refreshTick, setRefreshTick] = useState(0)
  const [showAllMembers, setShowAllMembers] = useState(false)

  const [remarkInput, setRemarkInput] = useState('')
  const [groupNameInput, setGroupNameInput] = useState('')
  const [groupNickInput, setGroupNickInput] = useState('')
  const [announceInput, setAnnounceInput] = useState('')

  const [busyAction, setBusyAction] = useState('')
  const [feedback, setFeedback] = useState<{kind: 'ok' | 'err'; text: string} | null>(null)
  const [confirmDanger, setConfirmDanger] = useState(false)
  const [copiedId, setCopiedId] = useState(false)
  const [inviteOpen, setInviteOpen] = useState(false)
  const [inviteSelected, setInviteSelected] = useState<Map<string, Contact>>(new Map())
  const [momentsOpen, setMomentsOpen] = useState(false)

  const isManageableGroup = contact.kind === 'group' && contact.wxId.endsWith('@chatroom')
  const isRegularFriend = contact.kind === 'contact'
    && !contact.wxId.endsWith('@chatroom')
    && !contact.wxId.endsWith('@im.chatroom')
    && !contact.wxId.endsWith('@openim')
    && !contact.wxId.startsWith('gh_')
    && !['official', 'service'].includes(contact.category || '')
    && !['filehelper', 'weixin', 'fmessage', 'medianote', 'floatbottle', 'qmessage', 'qqmail'].includes(contact.wxId)
  const canEdit = online && !demo
  const canManageAdminSettings = Boolean(info?.isAdmin) && canEdit

  useEffect(() => {
    setProfile(null)
    setRemarkInput(contact.name && contact.name !== contact.nickname ? contact.name : '')
    setGroupNameInput(contact.name || '')
    setGroupNickInput('')
    setAnnounceInput('')
    setFeedback(null)
    setConfirmDanger(false)
    setShowAllMembers(false)
    setInviteOpen(false)
    setInviteSelected(new Map())
  }, [contact.wxId])

  useEffect(() => {
    if (!isRegularFriend) return
    const controller = new AbortController()
    messagesApi.contactProfile(token, contact.wxId, controller.signal)
      .then(data => {
        if (controller.signal.aborted) return
        setProfile(data)
        if (data.remark) setRemarkInput(data.remark)
      })
      .catch(() => undefined)
    return () => controller.abort()
  }, [token, contact.wxId, isRegularFriend])

  useEffect(() => {
    if (!isManageableGroup) {
      setInfo(null)
      setMembers([])
      setLoading(false)
      return
    }
    const controller = new AbortController()
    setLoading(true)
    Promise.all([
      messagesApi.groupInfo(token, contact.wxId, controller.signal).catch(err => {
        if (!controller.signal.aborted) onAuthError(err)
        return null
      }),
      messagesApi.members(token, contact.wxId, '', 0, refreshTick > 0, controller.signal).catch(err => {
        if (!controller.signal.aborted) onAuthError(err)
        return null
      }),
    ])
      .then(([roomInfo, memberPage]) => {
        if (controller.signal.aborted) return
        setInfo(roomInfo)
        if (roomInfo) {
          setGroupNameInput(roomInfo.name || contact.name || '')
          setAnnounceInput(roomInfo.announcement || '')
        }
        setMembers(memberPage?.members || [])
      })
      .finally(() => {
        if (!controller.signal.aborted) setLoading(false)
      })
    return () => controller.abort()
  }, [token, contact.wxId, contact.name, isManageableGroup, refreshTick, onAuthError])

  const copyWxId = () => {
    void copyTextToClipboard(contact.wxId, '').then(ok => {
      if (!ok) return
      setCopiedId(true)
      window.setTimeout(() => setCopiedId(false), 1600)
    })
  }

  const saveRemark = async (clear = false) => {
    if (!canEdit || busyAction) return
    const nextRemark = clear ? '' : remarkInput.trim()
    setBusyAction('remark')
    setFeedback(null)
    try {
      await messagesApi.setRemark(token, contact.wxId, nextRemark)
      setRemarkInput(nextRemark)
      onRenamed?.(contact.wxId, nextRemark || contact.nickname || info?.name || contact.wxId)
      setFeedback({
        kind: 'ok',
        text: nextRemark
          ? t('备注已保存为「{name}」', 'Remark saved as "{name}"', {name: nextRemark})
          : t('备注已清空', 'Remark cleared'),
      })
    } catch (err) {
      setFeedback({kind: 'err', text: messageError(err)})
      onAuthError(err)
    } finally {
      setBusyAction('')
    }
  }

  const saveGroupName = async () => {
    if (!canManageAdminSettings || !groupNameInput.trim() || busyAction) return
    setBusyAction('groupName')
    setFeedback(null)
    try {
      const res = await messagesApi.renameGroup(token, contact.wxId, groupNameInput.trim())
      setInfo(prev => prev ? {...prev, name: res.name} : prev)
      onRenamed?.(contact.wxId, res.name)
      setFeedback({kind: 'ok', text: t('群名称已更新为「{name}」', 'Group renamed to "{name}"', {name: res.name})})
      setRefreshTick(n => n + 1)
    } catch (err) {
      setFeedback({kind: 'err', text: messageError(err)})
      onAuthError(err)
    } finally {
      setBusyAction('')
    }
  }

  const saveGroupNick = async () => {
    if (!canEdit || !groupNickInput.trim() || busyAction) return
    setBusyAction('groupNick')
    setFeedback(null)
    try {
      await messagesApi.setGroupNickname(token, contact.wxId, groupNickInput.trim())
      setFeedback({kind: 'ok', text: t('群内昵称已更新为「{name}」', 'Group nickname updated to "{name}"', {name: groupNickInput.trim()})})
      setRefreshTick(n => n + 1)
    } catch (err) {
      setFeedback({kind: 'err', text: messageError(err)})
      onAuthError(err)
    } finally {
      setBusyAction('')
    }
  }

  const saveAnnouncement = async (clear = false) => {
    if (!canManageAdminSettings || busyAction) return
    setBusyAction('announce')
    setFeedback(null)
    try {
      const value = clear ? '-' : announceInput.trim()
      const res = await messagesApi.setGroupAnnouncement(token, contact.wxId, value)
      setAnnounceInput(res.announcement)
      setInfo(prev => prev ? {...prev, announcement: res.announcement} : prev)
      setFeedback({kind: 'ok', text: res.announcement ? t('群公告已发布', 'Announcement published') : t('群公告已清空', 'Announcement cleared')})
    } catch (err) {
      setFeedback({kind: 'err', text: messageError(err)})
      onAuthError(err)
    } finally {
      setBusyAction('')
    }
  }

  const submitInvite = async () => {
    if (!canEdit || busyAction || !inviteSelected.size) return
    setBusyAction('invite')
    setFeedback(null)
    try {
      const res = await messagesApi.inviteGroupMembers(token, contact.wxId, Array.from(inviteSelected.keys()))
      setInviteSelected(new Map())
      setInviteOpen(false)
      setFeedback({
        kind: 'ok',
        text: res.mode === 'added'
          ? t('已拉入 {n} 位好友进群', 'Added {n} friends to the group', {n: res.memberWxIds.length})
          : t('已向 {n} 位好友发送入群邀请', 'Sent invites to {n} friends', {n: res.memberWxIds.length}),
      })
      setRefreshTick(n => n + 1)
    } catch (err) {
      setFeedback({kind: 'err', text: messageError(err)})
      onAuthError(err)
    } finally {
      setBusyAction('')
    }
  }

  const archiveFriendMoments = async () => {
    if (!canEdit || !isRegularFriend || busyAction) return
    setBusyAction('archiveMoments')
    setFeedback(null)
    try {
      const res = await messagesApi.archiveMoments(token, contact.wxId)
      setProfile(prev => prev ? {...prev, savedMomentsCount: res.total} : prev)
      setFeedback({
        kind: 'ok',
        text: t('已归档朋友圈：新增 {added} 条（共 {total} 条），保存 {photos} 张本地照片',
          'Archived Moments: {added} new ({total} total), {photos} local photos saved',
          {added: res.added, total: res.total, photos: res.savedPhotos}),
      })
    } catch (err) {
      setFeedback({kind: 'err', text: messageError(err)})
      onAuthError(err)
    } finally {
      setBusyAction('')
    }
  }

  const toggleDailyMoments = async (enabled: boolean) => {
    if (!isRegularFriend || busyAction) return
    setBusyAction('dailyMoments')
    setFeedback(null)
    try {
      await messagesApi.setMomentsDaily(token, contact.wxId, enabled)
      setProfile(prev => prev ? {...prev, dailyMomentsEnabled: enabled} : prev)
      setFeedback({
        kind: 'ok',
        text: enabled ? t('已开启每日自动归档朋友圈', 'Daily Moments archive enabled') : t('已关闭每日自动归档朋友圈', 'Daily Moments archive disabled'),
      })
    } catch (err) {
      setFeedback({kind: 'err', text: messageError(err)})
      onAuthError(err)
    } finally {
      setBusyAction('')
    }
  }

  const executeDangerAction = async () => {
    if (!canEdit || busyAction) return
    setBusyAction('danger')
    setFeedback(null)
    try {
      if (isManageableGroup) await messagesApi.quitGroup(token, contact.wxId)
      else await messagesApi.deleteFriend(token, contact.wxId)
      onRemoved?.(contact.wxId)
      onClose()
    } catch (err) {
      setFeedback({kind: 'err', text: messageError(err)})
      onAuthError(err)
    } finally {
      setBusyAction('')
    }
  }

  const existingMemberSet = new Set(members.map(m => m.wxId))
  const visibleMembers = showAllMembers ? members : members.slice(0, 11)

  return (
    <aside
      data-phase={phase}
      aria-label={t('会话信息抽屉', 'Chat info drawer')}
      className="wx-drawer-right wx-info-drawer hidden w-80 shrink-0 flex-col border-l border-border bg-background lg:flex"
    >
      <header className="flex h-12 shrink-0 items-center justify-between gap-2 border-b border-border px-4">
        <span className="truncate text-sm font-semibold text-foreground">
          {contact.kind === 'group' ? t('群聊信息', 'Group Info') : t('联系人信息', 'Contact Info')}
        </span>
        <Button
          variant="ghost"
          size="icon"
          aria-label={t('关闭信息抽屉', 'Close info drawer')}
          onClick={onClose}
          className="size-8 rounded-full text-muted-foreground hover:bg-muted hover:text-foreground"
        >
          <X className="size-4" />
        </Button>
      </header>

      <div className="wx-scroll flex min-h-0 flex-1 flex-col overflow-y-auto px-4">
        {/* Identity Section — clean borderless profile header */}
        <div className="flex flex-col gap-2.5 py-4">
          <div className="flex items-center gap-3">
            <ContactAvatar
              token={token}
              wxId={contact.wxId}
              name={contact.name}
              available={contact.hasAvatar}
              group={contact.kind === 'group'}
              className="size-11 shrink-0 rounded-full text-base"
            />
            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
              <div className="flex items-center gap-1.5">
                <span className="truncate text-[15px] font-semibold leading-tight text-foreground">{contact.name || contact.wxId}</span>
                {(info?.isOwner || info?.isAdmin) && (
                  <Badge variant="secondary" className="h-4 shrink-0 rounded-full px-1.5 text-[10px]">
                    {info.isOwner ? t('群主', 'Owner') : t('管理', 'Admin')}
                  </Badge>
                )}
              </div>
              {contact.nickname && contact.nickname !== contact.name && (
                <span className="truncate text-xs text-muted-foreground">
                  {t('昵称：{name}', 'Nickname: {name}', {name: contact.nickname})}
                </span>
              )}
              <button
                type="button"
                onClick={copyWxId}
                title={t('点击复制微信 ID', 'Copy WeChat ID')}
                className="inline-flex w-fit max-w-full cursor-pointer items-center gap-1 font-mono text-[11px] text-muted-foreground transition-colors hover:text-foreground"
              >
                <span className="truncate">{contact.wxId}</span>
                {copiedId ? <Check className="size-3 shrink-0 text-success" /> : <Copy className="size-3 shrink-0 opacity-65" />}
              </button>
            </div>
          </div>
          {isRegularFriend && profile?.signature && (
            <p className="whitespace-pre-wrap break-words text-xs leading-relaxed text-muted-foreground">
              {profile.signature}
            </p>
          )}
        </div>

        {feedback && (
          <Alert variant={feedback.kind === 'err' ? 'destructive' : 'default'} className="mb-3 rounded-[10px] py-2">
            <AlertDescription className="text-xs">{feedback.text}</AlertDescription>
          </Alert>
        )}

        {/* Friend Basic Details (Alias / Region) — clean hairline rows, no nested box */}
        {isRegularFriend && profile && (profile.alias || profile.region) && (
          <dl className="flex flex-col gap-2 border-t border-border/60 py-3.5 text-xs">
            {profile.alias && (
              <div className="flex items-center justify-between gap-3">
                <dt className="shrink-0 text-muted-foreground">{t('微信号', 'WeChat ID')}</dt>
                <dd className="truncate font-mono text-foreground">{profile.alias}</dd>
              </div>
            )}
            {profile.region && (
              <div className="flex items-center justify-between gap-3">
                <dt className="shrink-0 text-muted-foreground">{t('地区', 'Region')}</dt>
                <dd className="truncate text-foreground">{profile.region}</dd>
              </div>
            )}
          </dl>
        )}

        {/* Friend Direct Management: Remark + Moments — flat hairline sections */}
        {isRegularFriend && (
          <>
            <div className="flex flex-col gap-2 border-t border-border/60 py-3.5">
              <div className="flex items-center justify-between">
                <label htmlFor="drawer-friend-remark" className="text-xs font-medium text-muted-foreground">
                  {t('备注名', 'Remark')}
                </label>
                {remarkInput && (
                  <button
                    type="button"
                    disabled={!canEdit || Boolean(busyAction)}
                    onClick={() => void saveRemark(true)}
                    className="text-[11px] text-muted-foreground transition-colors hover:text-foreground disabled:opacity-40"
                  >
                    {t('清空', 'Clear')}
                  </button>
                )}
              </div>
              <div className="flex items-center gap-1.5">
                <Input
                  id="drawer-friend-remark"
                  value={remarkInput}
                  maxLength={100}
                  placeholder={contact.nickname || t('设置备注名称…', 'Set remark name…')}
                  disabled={!canEdit || Boolean(busyAction)}
                  onChange={e => setRemarkInput(e.target.value)}
                  onKeyDown={e => {if (e.key === 'Enter') {e.preventDefault(); void saveRemark(false)}}}
                  className="h-8 flex-1 rounded-full border-border bg-background px-3 text-xs"
                />
                <Button
                  size="sm"
                  className="h-8 shrink-0 rounded-full bg-[var(--cf-ink)] px-3.5 text-xs text-[var(--cf-ink-foreground)] hover:opacity-90"
                  disabled={!canEdit || Boolean(busyAction)}
                  onClick={() => void saveRemark(false)}
                >
                  {busyAction === 'remark' ? <Spinner className="size-3" /> : t('保存', 'Save')}
                </Button>
              </div>
            </div>

            <div className="flex flex-col gap-2.5 border-t border-border/60 py-3.5">
              <div className="flex items-center justify-between">
                <span className="text-xs font-medium text-muted-foreground">
                  {t('朋友圈', 'Moments')}
                </span>
                {profile && profile.savedMomentsCount > 0 && (
                  <span className="font-mono text-[11px] tabular-nums text-muted-foreground">
                    {t('已存 {n} 条', '{n} saved', {n: profile.savedMomentsCount})}
                  </span>
                )}
              </div>
              <div className="grid grid-cols-2 gap-2">
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="h-8 rounded-full border-border bg-background text-xs hover:bg-muted"
                  onClick={() => setMomentsOpen(true)}
                >
                  <Compass className="size-3.5" /> {t('查看朋友圈', 'View')}
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="h-8 rounded-full border-border bg-background text-xs hover:bg-muted"
                  title={t('立即拉取该好友可见朋友圈（文字、照片、视频）保存到本地', 'Fetch and save this friend’s visible Moments locally now')}
                  disabled={!canEdit || Boolean(busyAction)}
                  onClick={() => void archiveFriendMoments()}
                >
                  {busyAction === 'archiveMoments' ? <Spinner className="size-3" /> : <Archive className="size-3.5" />}
                  {t('立即备份', 'Back Up Now')}
                </Button>
              </div>
              <label htmlFor="drawer-daily-moments" className="flex cursor-pointer items-center justify-between gap-2 pt-0.5 text-xs text-foreground/85">
                <span>{t('每日自动归档', 'Daily auto-archive')}</span>
                <Switch
                  id="drawer-daily-moments"
                  checked={Boolean(profile?.dailyMomentsEnabled)}
                  disabled={Boolean(busyAction)}
                  onCheckedChange={checked => void toggleDailyMoments(checked)}
                />
              </label>
            </div>
          </>
        )}

        {/* Group Direct Management */}
        {isManageableGroup && (
          <div className="flex flex-col gap-4 border-t border-border/60 py-3.5">
            {/* Group Members Grid + Invite */}
            <div className="flex flex-col gap-2">
              <div className="flex items-center justify-between text-xs font-medium text-foreground">
                <span className="flex items-center gap-1.5">
                  <Users className="size-3.5 text-muted-foreground" />
                  {t('群成员', 'Members')}
                </span>
                <span className="font-mono text-[11px] font-normal tabular-nums text-muted-foreground">
                  {t('{n} 人', '{n}', {n: info?.memberCount || members.length})}
                </span>
              </div>
              {loading ? (
                <div className="flex justify-center py-4"><Spinner className="size-4" /></div>
              ) : (
                <div className="grid grid-cols-4 gap-2 rounded-[12px] bg-[var(--cf-message-bg)] p-3">
                  {visibleMembers.map(member => (
                    <div key={member.wxId} className="flex min-w-0 flex-col items-center gap-1">
                      <ContactAvatar
                        token={token}
                        wxId={member.wxId}
                        name={member.displayName || member.name}
                        available={member.hasAvatar}
                        roomId={contact.wxId}
                        className="size-9 rounded-full"
                      />
                      <span className="w-full truncate text-center text-[10px] text-muted-foreground">
                        {member.displayName || member.name || member.wxId}
                      </span>
                    </div>
                  ))}
                  <button
                    type="button"
                    disabled={!canEdit}
                    onClick={() => {setInviteSelected(new Map()); setInviteOpen(true)}}
                    className="flex cursor-pointer flex-col items-center gap-1 disabled:cursor-not-allowed disabled:opacity-40"
                  >
                    <span className="flex size-9 items-center justify-center rounded-full border border-dashed border-muted-foreground/50 bg-background text-muted-foreground transition-colors hover:border-foreground hover:text-foreground">
                      <Plus className="size-4" />
                    </span>
                    <span className="text-[10px] text-muted-foreground">{t('邀请', 'Invite')}</span>
                  </button>
                </div>
              )}
              {members.length > 11 && (
                <button
                  type="button"
                  onClick={() => setShowAllMembers(v => !v)}
                  className="self-center text-[11px] text-muted-foreground transition-colors hover:text-foreground"
                >
                  {showAllMembers ? t('收起成员', 'Show fewer') : t('展开全部 {n} 位成员', 'Show all {n} members', {n: members.length})}
                </button>
              )}
            </div>

            {/* Group Name (Admin/Owner) */}
            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between gap-2">
                <label htmlFor="drawer-group-name" className="text-xs font-medium text-foreground">
                  {t('群聊名称', 'Group Name')}
                </label>
                {!info?.isAdmin && (
                  <span className="inline-flex items-center gap-1 text-[10px] text-muted-foreground">
                    <Lock className="size-2.5" /> {t('仅管理员', 'Admin only')}
                  </span>
                )}
              </div>
              <div className="flex items-center gap-1.5">
                <Input
                  id="drawer-group-name"
                  value={groupNameInput}
                  maxLength={64}
                  disabled={!canManageAdminSettings || Boolean(busyAction)}
                  onChange={e => setGroupNameInput(e.target.value)}
                  onKeyDown={e => {if (e.key === 'Enter') {e.preventDefault(); void saveGroupName()}}}
                  className="h-8 flex-1 rounded-[8px] border-border bg-background text-xs"
                />
                {info?.isAdmin && (
                  <Button
                    size="sm"
                    className="h-8 shrink-0 rounded-full bg-[var(--cf-ink)] px-3 text-xs text-[var(--cf-ink-foreground)] hover:opacity-90"
                    disabled={!canManageAdminSettings || !groupNameInput.trim() || groupNameInput.trim() === (info?.name || '') || Boolean(busyAction)}
                    onClick={() => void saveGroupName()}
                  >
                    {busyAction === 'groupName' ? <Spinner className="size-3" /> : t('保存', 'Save')}
                  </Button>
                )}
              </div>
            </div>

            {/* Group Remark (Anyone) */}
            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between">
                <label htmlFor="drawer-group-remark" className="text-xs font-medium text-foreground">
                  {t('群备注（仅自己可见）', 'Group Remark')}
                </label>
                {remarkInput && (
                  <button
                    type="button"
                    disabled={!canEdit || Boolean(busyAction)}
                    onClick={() => void saveRemark(true)}
                    className="text-[11px] text-muted-foreground transition-colors hover:text-foreground disabled:opacity-40"
                  >
                    {t('清空', 'Clear')}
                  </button>
                )}
              </div>
              <div className="flex items-center gap-1.5">
                <Input
                  id="drawer-group-remark"
                  value={remarkInput}
                  maxLength={100}
                  placeholder={t('设置群备注…', 'Set group remark…')}
                  disabled={!canEdit || Boolean(busyAction)}
                  onChange={e => setRemarkInput(e.target.value)}
                  onKeyDown={e => {if (e.key === 'Enter') {e.preventDefault(); void saveRemark(false)}}}
                  className="h-8 flex-1 rounded-[8px] border-border bg-background text-xs"
                />
                <Button
                  size="sm"
                  className="h-8 shrink-0 rounded-full bg-[var(--cf-ink)] px-3 text-xs text-[var(--cf-ink-foreground)] hover:opacity-90"
                  disabled={!canEdit || Boolean(busyAction)}
                  onClick={() => void saveRemark(false)}
                >
                  {busyAction === 'remark' ? <Spinner className="size-3" /> : t('保存', 'Save')}
                </Button>
              </div>
            </div>

            {/* My Nickname in Group */}
            <div className="flex flex-col gap-1.5">
              <label htmlFor="drawer-group-nick" className="text-xs font-medium text-foreground">
                {t('我在本群的昵称', 'My Group Nickname')}
              </label>
              <div className="flex items-center gap-1.5">
                <Input
                  id="drawer-group-nick"
                  value={groupNickInput}
                  maxLength={64}
                  placeholder={t('输入新的群内昵称…', 'Enter new nickname…')}
                  disabled={!canEdit || Boolean(busyAction)}
                  onChange={e => setGroupNickInput(e.target.value)}
                  onKeyDown={e => {if (e.key === 'Enter') {e.preventDefault(); void saveGroupNick()}}}
                  className="h-8 flex-1 rounded-[8px] border-border bg-background text-xs"
                />
                <Button
                  size="sm"
                  className="h-8 shrink-0 rounded-full bg-[var(--cf-ink)] px-3 text-xs text-[var(--cf-ink-foreground)] hover:opacity-90"
                  disabled={!canEdit || !groupNickInput.trim() || Boolean(busyAction)}
                  onClick={() => void saveGroupNick()}
                >
                  {busyAction === 'groupNick' ? <Spinner className="size-3" /> : t('保存', 'Save')}
                </Button>
              </div>
            </div>

            {/* Group Announcement */}
            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between gap-2">
                <label htmlFor="drawer-group-announce" className="flex items-center gap-1.5 text-xs font-medium text-foreground">
                  <Megaphone className="size-3.5 text-muted-foreground" /> {t('群公告', 'Announcement')}
                </label>
                {!info?.isAdmin && (
                  <span className="inline-flex items-center gap-1 text-[10px] text-muted-foreground">
                    <Lock className="size-2.5" /> {t('仅管理员', 'Admin only')}
                  </span>
                )}
              </div>
              {info?.isAdmin ? (
                <>
                  <Textarea
                    id="drawer-group-announce"
                    value={announceInput}
                    maxLength={2000}
                    rows={3}
                    placeholder={t('输入群公告内容…', 'Enter group announcement…')}
                    disabled={!canManageAdminSettings || Boolean(busyAction)}
                    onChange={e => setAnnounceInput(e.target.value)}
                    className="resize-none rounded-[8px] border-border bg-background text-xs"
                  />
                  <div className="flex justify-end gap-1.5">
                    {info.announcement && (
                      <Button variant="outline" size="sm" className="h-7 rounded-full text-xs" disabled={!canManageAdminSettings || Boolean(busyAction)} onClick={() => void saveAnnouncement(true)}>
                        {t('清空', 'Clear')}
                      </Button>
                    )}
                    <Button
                      size="sm"
                      className="h-7 rounded-full bg-[var(--cf-ink)] px-3 text-xs text-[var(--cf-ink-foreground)] hover:opacity-90"
                      disabled={!canManageAdminSettings || announceInput.trim() === (info?.announcement || '') || Boolean(busyAction)}
                      onClick={() => void saveAnnouncement(false)}
                    >
                      {busyAction === 'announce' ? <Spinner className="size-3" /> : t('发布', 'Publish')}
                    </Button>
                  </div>
                </>
              ) : (
                <p className="whitespace-pre-wrap break-words rounded-[10px] bg-[var(--cf-message-bg)] p-3 text-xs leading-relaxed text-foreground/90">
                  {info?.announcement?.trim() || t('暂无群公告', 'No announcement')}
                </p>
              )}
            </div>
          </div>
        )}

        {/* Danger Zone: Delete Friend / Leave Group */}
        {(isRegularFriend || isManageableGroup) && (
          <div className="mt-auto border-t border-border/60 py-3.5">
            {confirmDanger ? (
              <div className="flex flex-col gap-2 rounded-[10px] border border-destructive/30 bg-destructive/5 p-3">
                <p className="text-xs leading-relaxed text-destructive">
                  {isManageableGroup
                    ? t('确认退出微信群「{name}」？退出后不可撤销，本地绑定将同步解除。', 'Leave WeChat group "{name}"? This cannot be undone.', {name: info?.name || contact.name})
                    : t('确认删除微信好友「{name}」？删除后不可撤销，本地缓存与绑定会一并解除。', 'Delete WeChat friend "{name}"? This cannot be undone.', {name: contact.name || contact.wxId})}
                </p>
                <div className="flex justify-end gap-1.5">
                  <Button variant="outline" size="sm" className="h-7 rounded-full text-xs" disabled={Boolean(busyAction)} onClick={() => setConfirmDanger(false)}>
                    {t('取消', 'Cancel')}
                  </Button>
                  <Button variant="destructive" size="sm" className="h-7 rounded-full text-xs" disabled={Boolean(busyAction)} onClick={() => void executeDangerAction()}>
                    {busyAction === 'danger' ? <Spinner className="size-3" /> : isManageableGroup ? t('确认退群', 'Leave') : t('确认删除', 'Delete')}
                  </Button>
                </div>
              </div>
            ) : (
              <Button
                variant="ghost"
                className="w-full justify-center gap-1.5 rounded-full text-xs text-destructive hover:bg-destructive/10 hover:text-destructive"
                disabled={!canEdit}
                onClick={() => setConfirmDanger(true)}
              >
                {isManageableGroup ? <LogOut className="size-3.5" /> : <Trash2 className="size-3.5" />}
                {isManageableGroup ? t('退出群聊', 'Leave Group') : t('删除好友', 'Delete Friend')}
              </Button>
            )}
          </div>
        )}
      </div>

      {/* Invite Friends Dialog for Groups */}
      {isManageableGroup && (
        <Dialog open={inviteOpen} onOpenChange={setInviteOpen}>
          <DialogContent className="max-h-[85dvh] overflow-y-auto rounded-[12px] sm:max-w-md">
            <DialogHeader>
              <DialogTitle className="flex items-center gap-2 text-base">
                <UserPlus className="size-4" /> {t('邀请好友进群', 'Invite Friends')}
              </DialogTitle>
              <DialogDescription className="text-xs">
                {t('超过 40 人或开启群主确认的群将自动发送入群邀请。', 'Groups over 40 members or with approval enabled receive invite links automatically.')}
              </DialogDescription>
            </DialogHeader>
            <div className="flex flex-col gap-3">
              <FriendPickerList
                token={token}
                open={inviteOpen}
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
              <div className="flex justify-end gap-2">
                <Button variant="outline" size="sm" className="rounded-full" disabled={Boolean(busyAction)} onClick={() => setInviteOpen(false)}>
                  {t('取消', 'Cancel')}
                </Button>
                <Button
                  size="sm"
                  className="rounded-full bg-[var(--cf-ink)] text-[var(--cf-ink-foreground)] hover:opacity-90"
                  disabled={Boolean(busyAction) || !inviteSelected.size || !canEdit}
                  onClick={() => void submitInvite()}
                >
                  {busyAction === 'invite' ? <Spinner className="size-3.5" /> : t('确认邀请 ({n})', 'Invite ({n})', {n: inviteSelected.size})}
                </Button>
              </div>
            </div>
          </DialogContent>
        </Dialog>
      )}

      {/* Friend's Moments Dialog */}
      {isRegularFriend && (
        <MomentsDialog
          open={momentsOpen}
          onOpenChange={setMomentsOpen}
          token={token}
          contact={contact}
          initialScope="contact"
          onAuthError={onAuthError}
        />
      )}
    </aside>
  )
}
