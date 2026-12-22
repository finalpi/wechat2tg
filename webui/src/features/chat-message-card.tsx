import {memo, type ReactNode} from 'react'
import {Message, MessageContent} from '@/components/ui/message'
import {Bubble, BubbleContent} from '@/components/ui/bubble'
import {cn} from '@/lib/utils'

/** Keep sender and time outside the bubble so cards and media share the same baseline. */
export const ChatMessageCard = memo(function ChatMessageCard({
  author,
  avatar,
  outgoing,
  publication,
  frameless = false,
  accent = false,
  showAuthor = true,
  first = true,
  last = true,
  animate,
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
  accent?: boolean
  showAuthor?: boolean
  first?: boolean
  last?: boolean
  animate?: 'sent' | 'received'
  timestamp?: ReactNode
  children: ReactNode
  quote?: ReactNode
  aside?: ReactNode
  footer?: ReactNode
}) {
  const meta = (Boolean(timestamp) || (first && showAuthor)) && (
    <div className="wx-message-meta flex min-w-0 max-w-full items-baseline gap-2 text-[11px] leading-4 select-none">
      {first && showAuthor && (
        <span className="truncate text-xs font-semibold text-foreground/80" title={author}>
          {author}
        </span>
      )}
      {timestamp && (
        <span className="shrink-0 tabular-nums text-muted-foreground">
          {timestamp}
        </span>
      )}
    </div>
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
    >
      <MessageContent className={cn('gap-0.5', outgoing ? 'items-end' : 'items-start')}>
        {publication ? (
          <div className="wx-bubble-row flex max-w-full items-center gap-1.5">
            <div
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
          <div className={cn('flex w-full min-w-0 flex-col gap-1', outgoing ? 'items-end' : 'items-start')}>
            {!outgoing && meta}
            <div className={cn('wx-bubble-row flex max-w-full items-center gap-1.5', outgoing ? 'flex-row-reverse' : 'flex-row')}>
              <div className="min-w-0 max-w-[min(78vw,660px)]">
                <Bubble
                  variant={frameless ? 'frameless' : outgoing ? 'sent' : 'received'}
                  layout="chat"
                  align={outgoing ? 'end' : 'start'}
                  data-accented={accent || undefined}
                >
                  <BubbleContent layout={frameless ? 'frameless' : 'conversation'} data-message-card>
                    <div data-slot="message-body" className="flex min-w-0 flex-col gap-1">
                      {!frameless && quote}
                      {children}
                    </div>
                  </BubbleContent>
                </Bubble>
              </div>
              {outgoing && meta}
              {aside && (
                <div className="wx-bubble-aside flex shrink-0 items-center gap-0.5 self-center">
                  {aside}
                </div>
              )}
            </div>
            {frameless && quote && <div className="max-w-[min(78vw,420px)]">{quote}</div>}
          </div>
        )}
      </MessageContent>
    </Message>
  )
})
