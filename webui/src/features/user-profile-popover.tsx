import {useCallback, useEffect, useLayoutEffect, useRef, useState} from 'react'
import {createPortal} from 'react-dom'
import {AtSign, Check, Compass, Copy, MapPin, MessageSquare, RefreshCw, X} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Badge} from '@/components/ui/badge'
import {Spinner} from '@/components/ui/spinner'
import {messagesApi, type Contact, type ContactProfileInfo} from '@/lib/messages-api'
import {copyTextToClipboard} from '@/lib/context-menu'
import {usePresence} from '@/lib/motion'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'
import {ContactAvatar} from './message-content'
import {MomentsDialog} from './moments-dialog'

export interface AvatarProfileTarget {
  wxId: string
  displayName: string
  senderName?: string
  available: boolean
  roomId?: string
  outgoing?: boolean
  rect: {left: number; top: number; right: number; bottom: number; width: number; height: number}
}

interface ProfileCacheEntry {
  data: ContactProfileInfo
  fetchedAt: number
}

const PROFILE_CACHE_TTL_MS = 5 * 60 * 1000
const profileCache = new Map<string, ProfileCacheEntry>()

const SYSTEM_WXIDS = new Set([
  'filehelper',
  'weixin',
  'fmessage',
  'medianote',
  'floatbottle',
  'qmessage',
  'qqmail',
])

function isPersonalAccount(wxId: string): boolean {
  if (!wxId) return false
  if (wxId.endsWith('@chatroom') || wxId.endsWith('@im.chatroom') || wxId.endsWith('@openim')) return false
  if (wxId.startsWith('gh_')) return false
  if (SYSTEM_WXIDS.has(wxId)) return false
  return true
}

export function UserProfilePopover({
  token,
  target,
  matchedContact,
  isGroupChat,
  online,
  onClose,
  onMention,
  onOpenChat,
  onAuthError,
}: {
  token: string
  target: AvatarProfileTarget | null
  matchedContact?: Contact | null
  isGroupChat: boolean
  online: boolean
  onClose: () => void
  onMention?: (wxId: string, name: string) => void
  onOpenChat?: (contact: Contact) => void
  onAuthError?: (error: unknown) => void
}) {
  const {t} = useI18n()
  const lastTargetRef = useRef<AvatarProfileTarget | null>(null)
  if (target) lastTargetRef.current = target
  const {mounted, phase} = usePresence(Boolean(target), 145)
  const displayTarget = target || (mounted ? lastTargetRef.current : null)

  const cardRef = useRef<HTMLDivElement>(null)
  const [pos, setPos] = useState<{left: number; top: number; origin: string} | null>(null)
  const [profile, setProfile] = useState<ContactProfileInfo | null>(null)
  const [loading, setLoading] = useState(false)
  const [copiedField, setCopiedField] = useState<'alias' | 'wxId' | null>(null)
  const [momentsContact, setMomentsContact] = useState<Contact | null>(null)

  const fetchProfile = useCallback(
    (wxId: string, force = false) => {
      if (!wxId || !isPersonalAccount(wxId)) {
        setProfile(null)
        setLoading(false)
        return () => {}
      }
      const cached = !force ? profileCache.get(wxId) : undefined
      if (cached && Date.now() - cached.fetchedAt < PROFILE_CACHE_TTL_MS) {
        setProfile(cached.data)
        setLoading(false)
        return () => {}
      }
      const controller = new AbortController()
      setLoading(true)
      messagesApi
        .contactProfile(token, wxId, controller.signal)
        .then(data => {
          if (controller.signal.aborted) return
          profileCache.set(wxId, {data, fetchedAt: Date.now()})
          setProfile(data)
        })
        .catch(err => {
          if (controller.signal.aborted) return
          onAuthError?.(err)
        })
        .finally(() => {
          if (!controller.signal.aborted) setLoading(false)
        })
      return () => controller.abort()
    },
    [token, onAuthError],
  )

  useEffect(() => {
    if (!target?.wxId) return
    setProfile(null)
    setCopiedField(null)
    return fetchProfile(target.wxId, false)
  }, [target?.wxId, fetchProfile])

  useLayoutEffect(() => {
    if (!target) return
    const el = cardRef.current
    const margin = 10
    const gap = 10
    const width = el?.offsetWidth || 292
    const height = el?.offsetHeight || 220
    const vw = window.innerWidth
    const vh = window.innerHeight
    const r = target.rect

    let left: number
    let originX: 'left' | 'right' | 'center'

    if (vw < 460) {
      // Narrow mobile screen: center horizontally
      left = Math.max(margin, Math.round((vw - width) / 2))
      originX = 'center'
    } else if (target.outgoing) {
      // Outgoing avatar is on the right: prefer opening to its left
      if (r.left - gap - width >= margin) {
        left = r.left - gap - width
        originX = 'right'
      } else {
        left = Math.min(vw - width - margin, r.right + gap)
        originX = 'left'
      }
    } else {
      // Incoming avatar is on the left: prefer opening to its right
      if (r.right + gap + width <= vw - margin) {
        left = r.right + gap
        originX = 'left'
      } else {
        left = Math.max(margin, r.left - gap - width)
        originX = 'right'
      }
    }

    const preferTop = r.top + height + margin <= vh
    const top = preferTop
      ? Math.max(margin, r.top - 4)
      : Math.max(margin, Math.min(vh - height - margin, r.bottom - height + 4))
    const originY = preferTop ? 'top' : 'bottom'

    setPos({left, top, origin: `${originX} ${originY}`})
  }, [target, profile, loading])

  useEffect(() => {
    if (!target) return
    const onPointerDown = (event: PointerEvent) => {
      if (cardRef.current && !cardRef.current.contains(event.target as Node)) {
        onClose()
      }
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        onClose()
      }
    }
    const onScroll = (event: Event) => {
      if (cardRef.current && event.target instanceof Node && cardRef.current.contains(event.target)) return
      onClose()
    }
    const onResize = () => onClose()

    document.addEventListener('pointerdown', onPointerDown, true)
    document.addEventListener('keydown', onKeyDown)
    window.addEventListener('scroll', onScroll, true)
    window.addEventListener('resize', onResize)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true)
      document.removeEventListener('keydown', onKeyDown)
      window.removeEventListener('scroll', onScroll, true)
      window.removeEventListener('resize', onResize)
    }
  }, [target, onClose])

  const handleCopy = (field: 'alias' | 'wxId', value: string, toastLabel: string) => {
    if (!value) return
    void copyTextToClipboard(value, toastLabel)
    setCopiedField(field)
    window.setTimeout(() => {
      setCopiedField(cur => (cur === field ? null : cur))
    }, 1600)
  }

  const effectiveTarget = displayTarget
  const wxId = effectiveTarget?.wxId || ''
  const remark = profile?.remark?.trim() || ''
  const nickname = profile?.nickname?.trim() || effectiveTarget?.senderName?.trim() || ''
  const primaryName =
    remark ||
    matchedContact?.name?.trim() ||
    effectiveTarget?.displayName?.trim() ||
    nickname ||
    wxId ||
    t('未知用户', 'Unknown User')
  const roomDisplayName =
    isGroupChat &&
    effectiveTarget?.displayName?.trim() &&
    effectiveTarget.displayName.trim() !== primaryName &&
    effectiveTarget.displayName.trim() !== nickname
      ? effectiveTarget.displayName.trim()
      : ''
  const showNickname = Boolean(nickname && nickname !== primaryName)
  const alias = profile?.alias?.trim() || ''
  const region = profile?.region?.trim() || ''
  const signature = profile?.signature?.trim() || ''
  const description = profile?.description?.trim() || ''
  const sex = profile?.sex || 0
  const savedMomentsCount = profile?.savedMomentsCount || 0
  const personal = isPersonalAccount(wxId)
  const isSelf = Boolean(effectiveTarget?.outgoing)

  const canMention = Boolean(isGroupChat && !isSelf && wxId && online && onMention)
  const canOpenDirectChat = Boolean(!isSelf && isGroupChat && matchedContact && onOpenChat)
  const canOpenMoments = Boolean(personal && wxId && (matchedContact || isSelf || savedMomentsCount > 0))

  const openMoments = () => {
    if (!wxId) return
    const targetContact: Contact = matchedContact || {
      wxId,
      name: primaryName,
      nickname: nickname || primaryName,
      kind: 'contact',
      hasAvatar: Boolean(effectiveTarget?.available),
      lastActivity: 0,
      lastSequence: 0,
      lastBody: '',
      lastType: '',
      unsyncedCount: 0,
    }
    onClose()
    setMomentsContact(targetContact)
  }

  return (
    <>
      {mounted && effectiveTarget && typeof document !== 'undefined' && createPortal(
        <div
          ref={cardRef}
          role="dialog"
          aria-label={t('用户信息卡片', 'User profile card')}
          data-phase={phase}
          style={{
            left: pos ? `${pos.left}px` : `${effectiveTarget.rect.right + 10}px`,
            top: pos ? `${pos.top}px` : `${effectiveTarget.rect.top}px`,
            transformOrigin: pos?.origin || 'left top',
            visibility: pos ? 'visible' : 'hidden',
          }}
          className="wx-menu-motion wx-popover-surface fixed z-[65] w-[292px] max-w-[calc(100vw-20px)] overflow-hidden rounded-[14px] border border-border/80 bg-popover text-popover-foreground shadow-xl"
        >
          {/* Header: Avatar + Name + Gender + Close/Refresh */}
          <div className="flex items-start gap-3 p-3.5 pb-3">
            <ContactAvatar
              token={token}
              wxId={wxId}
              name={primaryName}
              available={effectiveTarget.available}
              roomId={effectiveTarget.roomId}
              className="size-12 shrink-0 rounded-full text-base ring-1 ring-border/70"
            />
            <div className="min-w-0 flex-1 pt-0.5">
              <div className="flex items-center gap-1.5">
                <span className="truncate text-[15px] font-semibold leading-snug text-foreground" title={primaryName}>
                  {primaryName}
                </span>
                {sex === 1 && (
                  <span className="shrink-0 text-[12px] font-semibold text-sky-500" aria-label={t('男', 'Male')}>
                    ♂
                  </span>
                )}
                {sex === 2 && (
                  <span className="shrink-0 text-[12px] font-semibold text-rose-500" aria-label={t('女', 'Female')}>
                    ♀
                  </span>
                )}
                {isSelf && (
                  <Badge variant="secondary" className="h-4 shrink-0 rounded-full px-1.5 text-[10px]">
                    {t('我', 'Me')}
                  </Badge>
                )}
              </div>

              {showNickname && (
                <p className="mt-0.5 truncate text-[12px] text-muted-foreground" title={nickname}>
                  {t('昵称：{name}', 'Nickname: {name}', {name: nickname})}
                </p>
              )}
              {roomDisplayName && (
                <p className="mt-0.5 truncate text-[12px] text-muted-foreground" title={roomDisplayName}>
                  {t('群昵称：{name}', 'Group alias: {name}', {name: roomDisplayName})}
                </p>
              )}
              {alias && (
                <button
                  type="button"
                  onClick={() => handleCopy('alias', alias, t('已复制微信号', 'WeChat ID copied'))}
                  title={t('点击复制微信号', 'Copy WeChat ID')}
                  className="mt-1 inline-flex max-w-full cursor-pointer items-center gap-1 font-mono text-[11.5px] text-muted-foreground transition-colors hover:text-foreground"
                >
                  <span className="truncate">{t('微信号：{id}', 'ID: {id}', {id: alias})}</span>
                  {copiedField === 'alias' ? (
                    <Check className="size-3 shrink-0 text-success" />
                  ) : (
                    <Copy className="size-3 shrink-0 opacity-60" />
                  )}
                </button>
              )}
              {wxId && wxId !== alias && (
                <button
                  type="button"
                  onClick={() => handleCopy('wxId', wxId, t('已复制 wxId', 'wxId copied'))}
                  title={t('点击复制 wxId', 'Copy wxId')}
                  className="mt-0.5 flex max-w-full cursor-pointer items-center gap-1 font-mono text-[11px] text-muted-foreground/80 transition-colors hover:text-foreground"
                >
                  <span className="truncate">{wxId}</span>
                  {copiedField === 'wxId' ? (
                    <Check className="size-3 shrink-0 text-success" />
                  ) : (
                    <Copy className="size-3 shrink-0 opacity-55" />
                  )}
                </button>
              )}
            </div>
            <div className="flex shrink-0 items-center gap-0.5">
              {personal && wxId && (
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  disabled={loading}
                  aria-label={t('刷新资料', 'Refresh profile')}
                  title={t('刷新资料', 'Refresh profile')}
                  onClick={() => fetchProfile(wxId, true)}
                  className="size-7 rounded-full text-muted-foreground hover:text-foreground"
                >
                  <RefreshCw className={cn('size-3.5', loading && 'animate-spin')} />
                </Button>
              )}
              <Button
                type="button"
                variant="ghost"
                size="icon"
                aria-label={t('关闭', 'Close')}
                onClick={onClose}
                className="size-7 rounded-full text-muted-foreground hover:text-foreground"
              >
                <X className="size-3.5" />
              </Button>
            </div>
          </div>

          {/* Profile details: Region / Signature / Description / Loading */}
          {(loading || region || signature || description || savedMomentsCount > 0) && (
            <div className="flex flex-col gap-1.5 border-t border-border/60 px-3.5 py-2.5 text-[12px]">
              {loading && !profile && (
                <div className="flex items-center gap-1.5 text-muted-foreground">
                  <Spinner className="size-3" />
                  <span>{t('正在加载详细资料…', 'Loading profile…')}</span>
                </div>
              )}
              {region && (
                <div className="flex items-center gap-2 text-muted-foreground">
                  <MapPin className="size-3.5 shrink-0 opacity-75" />
                  <span className="truncate text-foreground/90">{region}</span>
                </div>
              )}
              {signature && (
                <p className="line-clamp-3 whitespace-pre-wrap break-words leading-relaxed text-muted-foreground">
                  {signature}
                </p>
              )}
              {description && description !== signature && (
                <p className="line-clamp-2 whitespace-pre-wrap break-words text-[11.5px] text-muted-foreground/85">
                  {description}
                </p>
              )}
              {savedMomentsCount > 0 && (
                <div className="text-[11.5px] text-muted-foreground">
                  {t('已归档 {count} 条朋友圈', '{count} archived Moments', {count: savedMomentsCount})}
                </div>
              )}
            </div>
          )}

          {/* Contextual action bar */}
          {(canMention || canOpenDirectChat || canOpenMoments) && (
            <div className="flex items-center gap-1.5 border-t border-border/60 bg-muted/40 px-3 py-2">
              {canMention && (
                <Button
                  type="button"
                  size="sm"
                  variant="secondary"
                  className="h-8 flex-1 rounded-[8px] text-xs"
                  onClick={() => {
                    onMention?.(wxId, effectiveTarget.displayName || primaryName)
                    onClose()
                  }}
                >
                  <AtSign className="mr-1 size-3.5" />
                  {t('@TA', '@Mention')}
                </Button>
              )}
              {canOpenDirectChat && matchedContact && (
                <Button
                  type="button"
                  size="sm"
                  variant="default"
                  className="h-8 flex-1 rounded-[8px] text-xs"
                  onClick={() => {
                    onOpenChat?.(matchedContact)
                    onClose()
                  }}
                >
                  <MessageSquare className="mr-1 size-3.5" />
                  {t('发消息', 'Message')}
                </Button>
              )}
              {canOpenMoments && (
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  className="h-8 flex-1 rounded-[8px] text-xs"
                  onClick={openMoments}
                >
                  <Compass className="mr-1 size-3.5" />
                  {t('朋友圈', 'Moments')}
                </Button>
              )}
            </div>
          )}
        </div>,
        document.body,
      )}

      {momentsContact && (
        <MomentsDialog
          open={Boolean(momentsContact)}
          onOpenChange={open => {
            if (!open) setMomentsContact(null)
          }}
          token={token}
          contact={momentsContact}
          initialScope="contact"
          onAuthError={err => onAuthError?.(err)}
        />
      )}
    </>
  )
}
