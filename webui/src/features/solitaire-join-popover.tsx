import {useEffect, useLayoutEffect, useRef, useState} from 'react'
import {createPortal} from 'react-dom'
import {SendHorizontal, X} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Input} from '@/components/ui/input'
import {Spinner} from '@/components/ui/spinner'
import {ApiError} from '@/lib/api'
import {createRequestId} from '@/lib/request-id'
import {messagesApi, messageError, type ChatMessage} from '@/lib/messages-api'
import {appToast} from '@/lib/app-feedback'
import {usePresence} from '@/lib/motion'
import {useI18n} from '@/lib/i18n'

export interface SolitaireJoinTarget {
  message: ChatMessage
  rect: {left: number; top: number; right: number; bottom: number; width: number; height: number}
}

export function isSolitaireMessage(row: ChatMessage, isGroup: boolean): boolean {
  if (!isGroup || row.revokeStatus === 'revoked') return false
  if (row.type === 'solitaire') return true
  const body = (row.body || '').trimStart()
  return body.startsWith('#接龙')
}

function buildFallbackSolitaireBody(sourceBody: string, entry: string): string {
  const lines = sourceBody.replace(/\r\n/g, '\n').split('\n')
  let maxNum = 0
  let lastNumIdx = -1
  for (let i = 0; i < lines.length; i++) {
    const m = /^\s*(\d+)\.\s+/.exec(lines[i])
    if (m) {
      const n = Number(m[1])
      if (n >= maxNum) maxNum = n
      lastNumIdx = i
    }
  }
  const nextLine = `${maxNum + 1}. ${entry}`
  if (lastNumIdx >= 0) {
    const out = [...lines]
    out.splice(lastNumIdx + 1, 0, nextLine)
    return out.join('\n')
  }
  return `${sourceBody.trimEnd()}\n${nextLine}`
}

export function SolitaireJoinPopover({
  token,
  roomWxId,
  target,
  onClose,
  onJoined,
  onAuthError,
}: {
  token: string
  roomWxId: string
  target: SolitaireJoinTarget | null
  onClose: () => void
  onJoined?: () => void
  onAuthError?: (error: unknown) => void
}) {
  const {t} = useI18n()
  const lastTargetRef = useRef<SolitaireJoinTarget | null>(null)
  if (target) lastTargetRef.current = target
  const {mounted, phase} = usePresence(Boolean(target), 140)
  const displayTarget = target || (mounted ? lastTargetRef.current : null)

  const popRef = useRef<HTMLDivElement>(null)
  const inputRef = useRef<HTMLInputElement>(null)
  const [pos, setPos] = useState<{left: number; top: number; origin: string} | null>(null)
  const [entry, setEntry] = useState('')
  const [busy, setBusy] = useState(false)
  const [err, setErr] = useState('')

  useEffect(() => {
    if (!target) return
    setEntry('')
    setErr('')
    setBusy(false)
    const id = window.requestAnimationFrame(() => inputRef.current?.focus())
    return () => window.cancelAnimationFrame(id)
  }, [target?.message.id, target])

  useLayoutEffect(() => {
    if (!target) return
    const el = popRef.current
    const margin = 10
    const gap = 8
    const width = el?.offsetWidth || 280
    const height = el?.offsetHeight || 68
    const vw = window.innerWidth
    const vh = window.innerHeight
    const r = target.rect

    const centeredLeft = r.left + r.width / 2 - width / 2
    const left = Math.min(Math.max(margin, vw - width - margin), Math.max(margin, centeredLeft))
    const preferTop = r.top - gap - height >= margin
    const top = preferTop
      ? r.top - gap - height
      : Math.min(vh - height - margin, r.bottom + gap)
    setPos({
      left,
      top,
      origin: `center ${preferTop ? 'bottom' : 'top'}`,
    })
  }, [target, err])

  useEffect(() => {
    if (!target) return
    const onPointerDown = (event: PointerEvent) => {
      if (popRef.current && !popRef.current.contains(event.target as Node)) {
        onClose()
      }
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        onClose()
      }
    }
    document.addEventListener('pointerdown', onPointerDown, true)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [target, onClose])

  const submit = async () => {
    if (!target || busy) return
    setBusy(true)
    setErr('')
    const trimmed = entry.trim()
    try {
      const res = await messagesApi.joinSolitaire(token, {
        wxId: roomWxId,
        messageId: target.message.id,
        remoteId: target.message.remoteId,
        entry: trimmed,
      })
      appToast(
        res.entry
          ? t('已接龙：{entry}', 'Joined: {entry}', {entry: res.entry})
          : t('已参与接龙', 'Joined solitaire'),
        'success',
      )
      onJoined?.()
      onClose()
    } catch (e) {
      // Fallback for older backend before /api/groups/solitaire/join is deployed
      if (e instanceof ApiError && e.status === 404 && target.message.body) {
        try {
          let fallbackEntry = trimmed
          if (!fallbackEntry) {
            const st = await messagesApi.wechatAuthStatus(token).catch(() => null)
            fallbackEntry = st?.nickname?.trim() || t('我', 'Me')
          }
          const nextBody = buildFallbackSolitaireBody(target.message.body, fallbackEntry)
          await messagesApi.send(token, {
            wxId: roomWxId,
            body: nextBody,
            requestId: createRequestId(),
          })
          appToast(t('已接龙：{entry}', 'Joined: {entry}', {entry: fallbackEntry}), 'success')
          onJoined?.()
          onClose()
          return
        } catch (fallbackErr) {
          onAuthError?.(fallbackErr)
          setErr(messageError(fallbackErr))
          return
        }
      }
      onAuthError?.(e)
      setErr(messageError(e))
    } finally {
      setBusy(false)
    }
  }

  if (!mounted || !displayTarget || typeof document === 'undefined') return null

  return createPortal(
    <div
      ref={popRef}
      role="dialog"
      aria-label={t('快速接龙', 'Quick join solitaire')}
      data-phase={phase}
      style={{
        left: pos ? `${pos.left}px` : `${displayTarget.rect.left}px`,
        top: pos ? `${pos.top}px` : `${displayTarget.rect.top}px`,
        transformOrigin: pos?.origin || 'center bottom',
        visibility: pos ? 'visible' : 'hidden',
      }}
      className="wx-menu-motion wx-popover-surface fixed z-[66] flex w-[280px] max-w-[calc(100vw-20px)] flex-col gap-1.5 rounded-[12px] border border-border/80 bg-popover p-2 text-popover-foreground shadow-xl"
    >
      <form
        className="flex items-center gap-1.5"
        onSubmit={e => {
          e.preventDefault()
          void submit()
        }}
      >
        <Input
          ref={inputRef}
          value={entry}
          disabled={busy}
          maxLength={500}
          onChange={e => setEntry(e.target.value)}
          placeholder={t('留空默认发送群昵称', 'Empty = group nickname')}
          className="h-8 flex-1 rounded-[8px] px-2.5 text-xs"
        />
        <Button
          type="submit"
          size="icon"
          disabled={busy}
          aria-label={t('发送接龙', 'Join solitaire')}
          title={entry.trim() ? t('发送自定义接龙', 'Send entry') : t('以群昵称快速接龙', 'Join with group nickname')}
          className="size-8 shrink-0 rounded-[8px]"
        >
          {busy ? <Spinner className="size-3.5" /> : <SendHorizontal className="size-3.5" />}
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          disabled={busy}
          aria-label={t('关闭', 'Close')}
          onClick={onClose}
          className="size-7 shrink-0 rounded-full text-muted-foreground hover:text-foreground"
        >
          <X className="size-3.5" />
        </Button>
      </form>
      {err && <p className="px-1 text-[11px] text-destructive">{err}</p>}
    </div>,
    document.body,
  )
}
