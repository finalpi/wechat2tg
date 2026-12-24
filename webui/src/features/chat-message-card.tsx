import {memo, useRef, type ReactNode} from 'react'
import {Message, MessageContent} from '@/components/ui/message'
import {Bubble, BubbleContent} from '@/components/ui/bubble'
import {useContextMenuContributor, type ContextMenuContributor} from '@/lib/context-menu'
import {cn} from '@/lib/utils'

/** Seamless Telegram/iMessage curved corner tail that inherits bubble fill, hover tint, and hairline border. */
function BubbleTail({outgoing}: {outgoing: boolean}) {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 11 16"
      fill="none"
      className={cn(
        'wx-bubble-tail pointer-events-none absolute -bottom-[1px] h-[16px] w-[11px]',
        outgoing ? '-right-[8px] -scale-x-100' : '-left-[8px]',
      )}
    >
      <path
        className="wx-bubble-tail-fill"
        d="M 7.5 0 L 11 0 L 11 15.5 L 1.6 15.5 C 0.8 15.5 0.6 14.8 1.2 14.3 C 4.6 12.1 7.5 8.1 7.5 2.5 Z"
      />
      <path
        className="wx-bubble-tail-stroke"
        d="M 7.5 0 L 7.5 2.5 C 7.5 8.1 4.6 12.1 1.2 14.3 C 0.6 14.8 0.8 15.5 1.6 15.5 L 11 15.5"
        strokeWidth="1"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  )
}

/** Classic WeChat Desktop sharp top-side triangular bubble pointer pointing toward the top-aligned avatar. */
function BubblePointer({outgoing}: {outgoing: boolean}) {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 7 12"
      fill="none"
      className={cn(
        'wx-bubble-pointer pointer-events-none absolute top-[11px] h-[12px] w-[7px]',
        outgoing ? '-right-[6px] -scale-x-100' : '-left-[6px]',
      )}
    >
      <path className="wx-bubble-tail-fill" d="M 7 0 L 1 6 L 7 12 Z" />
      <path className="wx-bubble-tail-stroke" d="M 7 0.5 L 1 6 L 7 11.5" strokeWidth="1" strokeLinejoin="round" />
    </svg>
  )
}

/** Campfire flat neutral message block with Telegram-style bottom-right timestamps:
 *  - Text bubbles: timestamp flows inline at bottom-right of the last line (zero wasted top line)
 *  - Frameless media (images/videos/stickers): dark translucent pill tucked in bottom-right corner
 *  - Other bubbles (files/voice/cards): compact right-aligned footer timestamp
 *  - Group incoming first message keeps sender name cleanly at the top */
export const ChatMessageCard = memo(function ChatMessageCard({
  author,
  avatar,
  outgoing,
  publication,
  frameless = false,
  inlineTimestamp = false,
  timestampStyle = 'inline',
  showAuthor = true,
  first = true,
  last = true,
  animate,
  actionsOpen = false,
  onToggleActions,
  contextMenuContributor,
  timestamp,
  children,
  quote,
  aside,
  footer,
}: {
  author: string
  avatar: ReactNode
  outgoing: boolean
  publication: boolean
  frameless?: boolean
  inlineTimestamp?: boolean
  timestampStyle?: 'inline' | 'outside' | 'hover'
  showAuthor?: boolean
  first?: boolean
  last?: boolean
  animate?: 'sent' | 'received'
  actionsOpen?: boolean
  onToggleActions?: () => void
  contextMenuContributor?: ContextMenuContributor
  timestamp?: ReactNode
  children: ReactNode
  quote?: ReactNode
  aside?: ReactNode
  footer?: ReactNode
}) {
  const cardRef = useRef<HTMLDivElement>(null)
  useContextMenuContributor(cardRef, contextMenuContributor)
  const handleBubbleTap = (event: React.MouseEvent<HTMLElement>) => {
    if (!onToggleActions) return
    if (typeof window !== 'undefined' && window.matchMedia?.('(hover: hover) and (pointer: fine)').matches) return
    if (window.getSelection?.()?.toString()) return
    const target = event.target as HTMLElement | null
    if (target?.closest('a, button, img, video, audio, summary, details, input, textarea, [role="button"]')) return
    onToggleActions()
  }
  const authorLabel = !publication && first && showAuthor && (
    <span
      className={cn(
        'truncate text-[12px] font-semibold leading-4 text-primary select-none',
        frameless && 'px-0.5 pb-0.5',
      )}
      title={author}
    >
      {author}
    </span>
  )

  return (
    <Message
      align={outgoing ? 'end' : 'start'}
      data-layout={publication ? 'publication' : 'conversation'}
      data-outgoing={outgoing ? 'true' : undefined}
      data-frameless={frameless ? 'true' : undefined}
      data-group-first={first}
      data-group-last={last}
      data-animate={animate}
      data-actions-open={actionsOpen ? 'true' : undefined}
    >
      <MessageContent className={cn('gap-0.5', outgoing ? 'items-end' : 'items-start')}>
        {publication ? (
          <div className="flex max-w-full items-center gap-1.5">
            <div
              ref={cardRef}
              data-message-card
              className="flex w-full max-w-[min(86vw,25rem)] min-w-0 flex-col gap-2 rounded-[12px] bg-[var(--cf-message-bg)] px-3.5 py-2.5 text-foreground"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex min-w-0 items-center gap-2">
                  <span className="shrink-0 [&_img]:size-5 [&>span]:size-5">{avatar}</span>
                  <span className="truncate text-[12px] font-semibold text-foreground" title={author}>
                    {author}
                  </span>
                </div>
                {timestamp && (
                  <span className="shrink-0 text-[11px] tabular-nums text-muted-foreground">
                    {timestamp}
                  </span>
                )}
              </div>
              <div data-slot="message-body" className="min-w-0">{children}</div>
            </div>
            {(aside || footer) && (
              <div className="wx-bubble-aside flex shrink-0 items-center gap-0.5 self-center">
                {aside ?? footer}
              </div>
            )}
          </div>
        ) : (
          <div className={cn('wx-msg-col flex w-full min-w-0 flex-col gap-1', outgoing ? 'items-end' : 'items-start')}>
            {frameless && authorLabel}
            <div className={cn('wx-msg-row flex max-w-full items-center gap-1.5', outgoing ? 'flex-row-reverse' : 'flex-row')}>
              <div className="min-w-0 max-w-[min(78vw,56ch)]">
                <Bubble
                  variant={frameless ? 'frameless' : outgoing ? 'sent' : 'received'}
                  layout="chat"
                  align={outgoing ? 'end' : 'start'}
                >
                  <BubbleContent
                    ref={cardRef}
                    layout={frameless ? 'frameless' : 'conversation'}
                    data-message-card
                    className="relative"
                    onClick={handleBubbleTap}
                  >
                    <div data-slot="message-body" className="flex min-w-0 flex-col gap-1">
                      {!frameless && authorLabel}
                      {!frameless && quote}
                      {children}
                      {!frameless && timestampStyle === 'inline' && !inlineTimestamp && timestamp && (
                        <span className={cn('self-end text-[11px] leading-none tabular-nums select-none', outgoing ? 'text-[color:var(--cf-bubble-out-meta)]' : 'text-[color:var(--cf-bubble-in-meta)]')}>
                          {timestamp}
                        </span>
                      )}
                    </div>
                    {!frameless && timestampStyle === 'inline' && inlineTimestamp && timestamp && (
                      <span className={cn('pointer-events-none absolute right-3 bottom-[8px] text-[11px] leading-none tabular-nums select-none', outgoing ? 'text-[color:var(--cf-bubble-out-meta)]' : 'text-[color:var(--cf-bubble-in-meta)]')}>
                        {timestamp}
                      </span>
                    )}
                    {!frameless && last && <BubbleTail outgoing={outgoing} />}
                    {!frameless && first && <BubblePointer outgoing={outgoing} />}
                    {frameless && timestamp && (
                      <span className="pointer-events-none absolute right-2 bottom-2 z-10 rounded-full bg-black/55 px-1.5 py-0.5 text-[10.5px] leading-none font-medium tabular-nums text-white/95 backdrop-blur-[2px] select-none">
                        {timestamp}
                      </span>
                    )}
                  </BubbleContent>
                </Bubble>
              </div>
              {(!frameless && timestampStyle !== 'inline' && timestamp) || aside ? (
                <div className="wx-bubble-aside flex shrink-0 items-center gap-1 self-end pb-0.5">
                  {!frameless && timestampStyle === 'outside' && timestamp && (
                    <span className="text-[11px] leading-none tabular-nums text-muted-foreground/85 select-none">
                      {timestamp}
                    </span>
                  )}
                  {!frameless && timestampStyle === 'hover' && timestamp && (
                    <span className="wx-hover-time text-[11px] leading-none tabular-nums text-muted-foreground/85 select-none">
                      {timestamp}
                    </span>
                  )}
                  {aside}
                </div>
              ) : null}
            </div>
            {frameless && quote && <div className="max-w-[min(78vw,420px)]">{quote}</div>}
          </div>
        )}
      </MessageContent>
    </Message>
  )
})
