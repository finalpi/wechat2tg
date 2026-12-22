import {useCallback, useEffect, useRef, useState} from 'react'
import {ArrowLeft, ArrowUp, Eraser, Search} from 'lucide-react'
import {Spinner} from '@/components/ui/spinner'
import {ContactAvatar} from './message-content'
import {messagesApi, messageError, type ChatMessage, type Contact} from '@/lib/messages-api'
import {formatConversationTime} from '@/lib/wechat-time'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

const RECENT_STORAGE_KEY = 'webui-campfire-recent-searches'
const MAX_RECENT = 8

function readRecentSearches(): string[] {
  try {
    const raw = localStorage.getItem(RECENT_STORAGE_KEY)
    const parsed = raw ? JSON.parse(raw) : []
    if (!Array.isArray(parsed)) return []
    return parsed.filter((s): s is string => typeof s === 'string' && s.trim().length > 0).slice(0, MAX_RECENT)
  } catch {
    return []
  }
}

function writeRecentSearches(items: string[]) {
  try {
    localStorage.setItem(RECENT_STORAGE_KEY, JSON.stringify(items.slice(0, MAX_RECENT)))
  } catch {
    // ignore storage errors
  }
}

function highlightMatch(text: string, term: string) {
  const clean = term.trim()
  if (!clean) return text
  const lowerText = text.toLowerCase()
  const lowerTerm = clean.toLowerCase()
  const idx = lowerText.indexOf(lowerTerm)
  if (idx < 0) return text
  const start = Math.max(0, idx - 36)
  const prefix = start > 0 ? '…' : ''
  const slice = text.slice(start, start + 180)
  const matchIdx = slice.toLowerCase().indexOf(lowerTerm)
  if (matchIdx < 0) return prefix + slice
  return (
    <>
      {prefix}
      {slice.slice(0, matchIdx)}
      <mark className="rounded-[3px] bg-[var(--cf-accent)]/20 px-0.5 text-foreground">
        {slice.slice(matchIdx, matchIdx + clean.length)}
      </mark>
      {slice.slice(matchIdx + clean.length)}
      {start + 180 < text.length ? '…' : ''}
    </>
  )
}

/** Full-pane ONCE Campfire search view:
 *  - Giant centered magnifying glass watermark in empty state
 *  - Right-side recent search chips + clear-history button
 *  - Bottom anchored back arrow + full-width rounded search input + ink submit button */
export function CampfireSearch({
  token,
  contact,
  onClose,
  onSelectMessage,
  onAuthError,
}: {
  token: string
  contact: Contact
  onClose: () => void
  onSelectMessage: (row: ChatMessage) => void
  onAuthError: (error: unknown) => void
}) {
  const {t} = useI18n()
  const [draft, setDraft] = useState('')
  const [submitted, setSubmitted] = useState('')
  const [recent, setRecent] = useState<string[]>(readRecentSearches)
  const [results, setResults] = useState<ChatMessage[]>([])
  const [hasMore, setHasMore] = useState(false)
  const [before, setBefore] = useState(0)
  const [loading, setLoading] = useState(false)
  const [loadingMore, setLoadingMore] = useState(false)
  const [error, setError] = useState('')
  const inputRef = useRef<HTMLInputElement>(null)
  const reqSeq = useRef(0)

  useEffect(() => {
    inputRef.current?.focus()
  }, [])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        onClose()
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [onClose])

  const recordRecent = useCallback((term: string) => {
    const clean = term.trim()
    if (!clean) return
    setRecent(prev => {
      const next = [clean, ...prev.filter(item => item !== clean)].slice(0, MAX_RECENT)
      writeRecentSearches(next)
      return next
    })
  }, [])

  const clearRecent = () => {
    setRecent([])
    writeRecentSearches([])
  }

  const runSearch = useCallback(async (term: string, append = false, cursor = 0) => {
    const clean = term.trim()
    if (!clean) {
      setSubmitted('')
      setResults([])
      setHasMore(false)
      setBefore(0)
      setError('')
      return
    }
    const seq = ++reqSeq.current
    if (append) setLoadingMore(true)
    else {
      setSubmitted(clean)
      setLoading(true)
      setError('')
    }
    try {
      const page = await messagesApi.history(token, contact.wxId, clean, append ? cursor : 0)
      if (seq !== reqSeq.current) return
      const sorted = [...page.messages].sort((a, b) => b.timestamp - a.timestamp || b.id - a.id)
      setResults(prev => {
        if (!append) return sorted
        const seen = new Set(prev.map(m => m.id))
        return [...prev, ...sorted.filter(m => !seen.has(m.id))]
      })
      setHasMore(page.hasMore)
      setBefore(page.before)
    } catch (e) {
      if (seq !== reqSeq.current) return
      setError(messageError(e))
      onAuthError(e)
    } finally {
      if (seq === reqSeq.current) {
        setLoading(false)
        setLoadingMore(false)
      }
    }
  }, [token, contact.wxId, onAuthError])

  const handleSubmit = (e?: React.FormEvent) => {
    e?.preventDefault()
    const clean = draft.trim()
    if (!clean) {
      setSubmitted('')
      setResults([])
      setHasMore(false)
      setError('')
      return
    }
    recordRecent(clean)
    void runSearch(clean, false, 0)
  }

  const handlePickRecent = (term: string) => {
    setDraft(term)
    recordRecent(term)
    void runSearch(term, false, 0)
    inputRef.current?.focus()
  }

  return (
    <div
      data-slot="campfire-search"
      className="absolute inset-0 z-20 flex flex-col bg-background"
      aria-label={t('搜索聊天记录', 'Search chat history')}
    >
      {/* Main canvas + Campfire right-side recent search chips */}
      <div className="relative flex min-h-0 flex-1 overflow-hidden">
        <div className="wx-scroll flex min-h-0 flex-1 flex-col overflow-y-auto px-4 pb-6 pt-6 md:px-8">
          {!submitted ? (
            <div className="flex flex-1 flex-col items-center justify-center select-none">
              <Search
                aria-hidden="true"
                className="size-40 stroke-[2.2] text-foreground/[0.08] md:size-56"
              />
              <p className="mt-4 text-xs text-muted-foreground/70">
                {t('在「{name}」中搜索历史消息', 'Search messages in "{name}"', {name: contact.name || contact.wxId})}
              </p>
            </div>
          ) : loading ? (
            <div className="flex flex-1 items-center justify-center gap-2 text-sm text-muted-foreground">
              <Spinner /> {t('正在搜索…', 'Searching…')}
            </div>
          ) : error ? (
            <div className="flex flex-1 items-center justify-center text-sm text-destructive">
              {error}
            </div>
          ) : !results.length ? (
            <div className="flex flex-1 flex-col items-center justify-center gap-2 text-center">
              <Search aria-hidden="true" className="size-16 stroke-[1.75] text-foreground/15" />
              <p className="text-sm font-medium text-foreground">
                {t('未找到包含“{q}”的消息', 'No messages matching "{q}"', {q: submitted})}
              </p>
              <p className="text-xs text-muted-foreground">
                {t('尝试更换关键词或缩短搜索词', 'Try a different or shorter keyword')}
              </p>
            </div>
          ) : (
            <div className="mx-auto flex w-full max-w-2xl flex-col gap-2.5">
              <div className="flex items-center justify-between px-1 pb-1 text-xs text-muted-foreground">
                <span>
                  {t('“{q}” · 找到 {n} 条匹配结果', '"{q}" · {n} matches', {q: submitted, n: results.length})}
                </span>
                <span className="truncate opacity-80">{contact.name || contact.wxId}</span>
              </div>
              {results.map(row => {
                const outgoing = row.direction === 'outgoing'
                const author = outgoing ? t('我', 'Me') : (row.senderDisplayName || row.senderName || row.senderId || contact.name)
                const preview = row.body || row.details?.title || `[${row.type}]`
                return (
                  <button
                    key={row.id}
                    type="button"
                    onClick={() => onSelectMessage(row)}
                    className="flex w-full cursor-pointer items-start gap-3 rounded-[12px] bg-[var(--cf-message-bg)] px-3.5 py-2.5 text-left transition-colors hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    <ContactAvatar
                      token={token}
                      wxId={row.senderId || (!outgoing ? contact.wxId : '')}
                      name={author}
                      available={row.senderHasAvatar || (!outgoing && contact.hasAvatar) || (contact.kind === 'group' && Boolean(row.senderId))}
                      roomId={contact.kind === 'group' ? contact.wxId : undefined}
                      className="mt-0.5 size-7 shrink-0 rounded-full"
                    />
                    <div className="min-w-0 flex-1">
                      <div className="flex items-baseline justify-between gap-2">
                        <span className="truncate text-[12.5px] font-semibold text-foreground">{author}</span>
                        <span className="shrink-0 font-mono text-[11px] tabular-nums text-muted-foreground">
                          {formatConversationTime(row.timestamp)}
                        </span>
                      </div>
                      <p className="mt-0.5 line-clamp-3 whitespace-pre-wrap break-words text-[13.5px] leading-relaxed text-foreground/90">
                        {highlightMatch(preview, submitted)}
                      </p>
                    </div>
                  </button>
                )
              })}
              {hasMore && (
                <button
                  type="button"
                  disabled={loadingMore}
                  onClick={() => void runSearch(submitted, true, before)}
                  className="mt-1 inline-flex items-center justify-center gap-1.5 self-center rounded-full border border-border bg-background px-4 py-1.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
                >
                  {loadingMore && <Spinner className="size-3" />}
                  {t('加载更多结果', 'Load more results')}
                </button>
              )}
            </div>
          )}
        </div>

        {/* Right-edge recent search pills + clear button (Campfire signature) */}
        {recent.length > 0 && (
          <aside
            aria-label={t('最近搜索', 'Recent searches')}
            className="hidden w-36 shrink-0 flex-col items-start gap-2 border-l border-border/60 px-3 py-4 sm:flex"
          >
            {recent.map(term => (
              <button
                key={term}
                type="button"
                onClick={() => handlePickRecent(term)}
                title={term}
                className={cn(
                  'max-w-full truncate rounded-full border px-3 py-1 text-xs font-medium transition-colors',
                  submitted === term
                    ? 'border-[var(--cf-ink)] bg-[var(--cf-ink)] text-[var(--cf-ink-foreground)]'
                    : 'border-border bg-background text-foreground hover:bg-muted',
                )}
              >
                “{term}”
              </button>
            ))}
            <button
              type="button"
              onClick={clearRecent}
              aria-label={t('清空最近搜索', 'Clear recent searches')}
              title={t('清空最近搜索', 'Clear recent searches')}
              className="mt-1 flex size-8 items-center justify-center rounded-full border border-border bg-background text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              <Eraser className="size-3.5" />
            </button>
          </aside>
        )}
      </div>

      {/* Bottom anchored Campfire search bar */}
      <form
        onSubmit={handleSubmit}
        className="flex shrink-0 items-center gap-2 border-t border-border/50 bg-background px-3 py-3 pb-[max(0.75rem,env(safe-area-inset-bottom))] md:px-5"
      >
        <button
          type="button"
          onClick={onClose}
          aria-label={t('返回会话', 'Back to chat')}
          title={t('返回会话 (Esc)', 'Back to chat (Esc)')}
          className="flex size-10 shrink-0 items-center justify-center rounded-[10px] border border-border bg-background text-foreground transition-colors hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <ArrowLeft className="size-4" />
        </button>

        <div className="flex h-10 min-w-0 flex-1 items-center gap-2 rounded-[10px] border border-foreground/20 bg-background pl-3 pr-1.5 transition-[border-color,box-shadow] focus-within:border-[var(--info)] focus-within:ring-2 focus-within:ring-[var(--info)]/25">
          <Search className="size-4 shrink-0 text-muted-foreground" />
          <input
            ref={inputRef}
            type="search"
            value={draft}
            onChange={e => setDraft(e.target.value)}
            maxLength={100}
            placeholder={t('搜索消息关键词…', 'Search messages…')}
            aria-label={t('搜索消息', 'Search messages')}
            className="min-w-0 flex-1 bg-transparent text-sm text-foreground outline-none placeholder:text-muted-foreground/65"
          />
          <button
            type="submit"
            disabled={!draft.trim() || loading}
            aria-label={t('执行搜索', 'Run search')}
            className="flex size-7 shrink-0 items-center justify-center rounded-[7px] bg-[var(--cf-ink)] text-[var(--cf-ink-foreground)] transition-opacity hover:opacity-85 disabled:opacity-30"
          >
            {loading ? <Spinner className="size-3.5" /> : <ArrowUp className="size-4 stroke-[2.5]" />}
          </button>
        </div>
      </form>
    </div>
  )
}
