import {useEffect, useState} from 'react'
import {Megaphone, Users, X} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Badge} from '@/components/ui/badge'
import {Spinner} from '@/components/ui/spinner'
import {messagesApi, type Contact, type Member, type RoomManagementInfo} from '@/lib/messages-api'
import {useI18n} from '@/lib/i18n'
import {ContactAvatar} from './message-content'
import {ChatInfoDialog} from './chat-management-dialogs'

export function ChatInfoDrawer({
  token,
  contact,
  online,
  demo,
  onClose,
  onRenamed,
  onRemoved,
  onAuthError,
}: {
  token: string
  contact: Contact
  online: boolean
  demo?: boolean
  onClose: () => void
  onRenamed?: (wxId: string, newName: string) => void
  onRemoved?: (wxId: string) => void
  onAuthError: (error: unknown) => void
}) {
  const {t} = useI18n()
  const [info, setInfo] = useState<RoomManagementInfo | null>(null)
  const [members, setMembers] = useState<Member[]>([])
  const [loading, setLoading] = useState(false)
  const [refreshTick, setRefreshTick] = useState(0)

  const isManageableGroup = contact.kind === 'group' && contact.wxId.endsWith('@chatroom')
  const isDeletableFriend = contact.kind === 'contact'
    && !contact.wxId.endsWith('@chatroom')
    && !contact.wxId.endsWith('@im.chatroom')
    && !contact.wxId.endsWith('@openim')
    && !contact.wxId.startsWith('gh_')
    && !['official', 'service'].includes(contact.category || '')
    && !['filehelper', 'weixin', 'fmessage', 'medianote', 'floatbottle', 'qmessage', 'qqmail'].includes(contact.wxId)
  const canManage = isManageableGroup || isDeletableFriend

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
        setMembers(memberPage?.members || [])
      })
      .finally(() => {
        if (!controller.signal.aborted) setLoading(false)
      })
    return () => controller.abort()
  }, [token, contact.wxId, isManageableGroup, refreshTick, onAuthError])

  return (
    <aside
      aria-label={t('会话信息抽屉', 'Chat info drawer')}
      className="hidden w-72 shrink-0 flex-col border-l border-border/80 bg-sidebar/70 lg:flex"
    >
      <header className="flex h-14 shrink-0 items-center justify-between gap-2 border-b border-border/75 px-4">
        <span className="truncate text-sm font-medium text-foreground">
          {contact.kind === 'group' ? t('群聊信息', 'Group Info') : t('联系人信息', 'Contact Info')}
        </span>
        <Button
          variant="ghost"
          size="icon"
          aria-label={t('关闭信息抽屉', 'Close info drawer')}
          onClick={onClose}
          className="size-8 rounded-xl text-muted-foreground hover:text-foreground"
        >
          <X className="size-4" />
        </Button>
      </header>

      <div className="wx-scroll flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-4">
        {/* Identity Card */}
        <div className="flex flex-col items-center gap-2.5 rounded-2xl border border-border/70 bg-card/85 p-4 text-center">
          <ContactAvatar
            token={token}
            wxId={contact.wxId}
            name={contact.name}
            available={contact.hasAvatar}
            group={contact.kind === 'group'}
            className="size-14 rounded-2xl text-base"
          />
          <div className="flex min-w-0 max-w-full flex-col gap-0.5">
            <span className="truncate text-sm font-semibold text-foreground">{contact.name || contact.wxId}</span>
            <span className="truncate text-[11px] text-muted-foreground">{contact.wxId}</span>
          </div>
          {(info?.isOwner || info?.isAdmin) && (
            <Badge variant="secondary" className="bg-primary/15 text-primary">
              {info.isOwner ? t('群主', 'Owner') : t('群管理员', 'Admin')}
            </Badge>
          )}
        </div>

        {/* Group Announcement */}
        {isManageableGroup && (
          <div className="flex flex-col gap-2 rounded-xl border border-border/70 bg-background/45 p-3">
            <div className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
              <Megaphone className="size-3.5" />
              <span>{t('群公告', 'Announcement')}</span>
            </div>
            <p className="whitespace-pre-wrap break-words text-xs leading-relaxed text-foreground/90">
              {info?.announcement?.trim() || t('暂无群公告', 'No announcement')}
            </p>
          </div>
        )}

        {/* Group Member Grid */}
        {isManageableGroup && (
          <div className="flex flex-col gap-2.5 rounded-xl border border-border/70 bg-background/45 p-3">
            <div className="flex items-center justify-between text-xs font-medium text-muted-foreground">
              <span className="flex items-center gap-1.5">
                <Users className="size-3.5" />
                {t('群成员', 'Members')}
              </span>
              <span className="tabular-nums">{t('{n} 人', '{n}', {n: info?.memberCount || members.length})}</span>
            </div>
            {loading ? (
              <div className="flex justify-center py-4">
                <Spinner className="size-4" />
              </div>
            ) : (
              <div className="grid grid-cols-4 gap-2">
                {members.slice(0, 16).map(member => (
                  <div key={member.wxId} className="flex min-w-0 flex-col items-center gap-1">
                    <ContactAvatar
                      token={token}
                      wxId={member.wxId}
                      name={member.displayName || member.name}
                      available={member.hasAvatar}
                      roomId={contact.wxId}
                      className="size-10 rounded-xl"
                    />
                    <span className="w-full truncate text-center text-[10px] text-muted-foreground">
                      {member.displayName || member.name || member.wxId}
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}

        {/* Full Management Dialog Entry */}
        {canManage && (
          <div className="flex items-center justify-between rounded-xl border border-border/70 bg-background/45 px-3 py-2.5">
            <span className="text-xs text-muted-foreground">
              {isManageableGroup ? t('管理群名称、公告与成员', 'Manage group name, notice & members') : t('联系人管理', 'Manage contact')}
            </span>
            <ChatInfoDialog
              token={token}
              contact={contact}
              online={online}
              demo={demo}
              onRenamed={newName => onRenamed?.(contact.wxId, newName)}
              onRemoved={() => onRemoved?.(contact.wxId)}
              onChanged={() => setRefreshTick(t => t + 1)}
              onAuthError={onAuthError}
            />
          </div>
        )}
      </div>
    </aside>
  )
}
