import {memo, type ReactNode} from 'react'
import {Message, MessageContent} from '@/components/ui/message'
import {Bubble, BubbleContent} from '@/components/ui/bubble'
import {cn} from '@/lib/utils'

/** True ONCE Campfire message card:
 *  - Left (received) / Right (sent) ping-pong layout with circular avatar on first burst item
 *  - Flat, borderless warm-stone block (#F3F2EE) with zero drop shadows
 *  - Official account publications share the exact same compact flat block without nested card borders
 *  - Author + timestamp tucked cleanly inside the top of the first block; compact timestamp inside follow-ups
 *  - Hover actions float right outside the block with zero layout shift */
export const ChatMessageCard = memo(function ChatMessageCard({
  author,
  avatar,
  outgoing,
  publication,
  frameless = false,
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
  const inlineMeta = !publication && (Boolean(timestamp) || (first && showAuthor)) && (
    <div
      className={cn(
        'flex items-baseline gap-1.5 text-[11px] leading-4 select-none',
        outgoing ? 'flex-row-reverse justify-start' : 'justify-start',
        frameless && 'px-0.5 pb-1',
      )}
    >
      {first && showAuthor && (
        <span className="truncate text-[12px] font-semibold text-foreground" title={author}>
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
          <div className="flex max-w-full items-center gap-1.5">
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
            {frameless && inlineMeta}
            <div className={cn('flex max-w-full items-center gap-1.5', outgoing ? 'flex-row-reverse' : 'flex-row')}>
              <div className="min-w-0 max-w-[min(78vw,46ch)]">
                <Bubble
                  variant={frameless ? 'frameless' : outgoing ? 'sent' : 'received'}
                  layout="chat"
                  align={outgoing ? 'end' : 'start'}
                >
                  <BubbleContent layout={frameless ? 'frameless' : 'conversation'} data-message-card>
                    <div data-slot="message-body" className="flex min-w-0 flex-col gap-1">
                      {!frameless && inlineMeta}
                      {!frameless && quote}
                      {children}
                    </div>
                  </BubbleContent>
                </Bubble>
              </div>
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
