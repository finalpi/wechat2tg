import {memo, type ReactNode} from 'react'
import {Message, MessageContent, MessageHeader} from '@/components/ui/message'
import {Bubble, BubbleContent} from '@/components/ui/bubble'
import {Card, CardHeader, CardTitle, CardContent, CardFooter} from '@/components/ui/card'
import {cn} from '@/lib/utils'

/** True ONCE Campfire message card:
 *  - Left (received) / Right (sent) ping-pong layout with circular avatar on first burst item
 *  - Flat, borderless warm-stone block (#F3F2EE) with zero drop shadows
 *  - Author + timestamp tucked cleanly inside the top of the first block; compact timestamp inside follow-ups
 *  - Hover/focus-within actions (`...`) float right outside the block with zero layout shift */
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
          <Bubble variant="outline" layout="card" align="start">
            <BubbleContent asChild layout="card">
              <Card data-message-card className="rounded-[12px] border-border bg-card shadow-none">
                <CardHeader className="flex-row items-center gap-2.5 px-4 py-3">
                  {avatar}
                  <MessageHeader variant="card" className="min-w-0 flex-1">
                    <CardTitle className="truncate text-sm" title={author}>{author}</CardTitle>
                  </MessageHeader>
                </CardHeader>
                <CardContent data-slot="message-body" className="px-4 pb-3 pt-0">{children}</CardContent>
                {footer && <CardFooter className="border-t border-border/60 px-4 py-2">{footer}</CardFooter>}
              </Card>
            </BubbleContent>
          </Bubble>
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
