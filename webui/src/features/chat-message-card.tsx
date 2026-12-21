import type {ReactNode} from 'react'
import {Message, MessageContent, MessageHeader} from '@/components/ui/message'
import {Bubble, BubbleContent} from '@/components/ui/bubble'
import {Card, CardHeader, CardTitle, CardContent, CardFooter} from '@/components/ui/card'
import {cn} from '@/lib/utils'

/** WeChat-inspired message presentation on the OKLch surface system:
 *  - Clean speech bubbles with external hover timestamps & actions
 *  - Frameless direct rendering for standalone images, stickers, videos & red packets
 *  - Integrated quote preview inside standard bubbles (and detached beneath frameless media) */
export function ChatMessageCard({
  author,
  avatar,
  outgoing,
  publication,
  frameless = false,
  showAuthor = true,
  first = true,
  last = true,
  animate,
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
  children: ReactNode
  quote?: ReactNode
  aside?: ReactNode
  footer?: ReactNode
}) {
  return (
    <Message
      align={outgoing ? 'end' : 'start'}
      data-layout={publication ? 'publication' : 'conversation'}
      data-frameless={frameless ? 'true' : undefined}
      data-group-first={first}
      data-group-last={last}
      data-animate={animate}
    >
      <MessageContent className="gap-0">
        {!publication && !outgoing && showAuthor && (
          <MessageHeader variant="sender" title={author}>{author}</MessageHeader>
        )}
        {publication ? (
          <Bubble variant="received" layout="card" align="start">
            <BubbleContent asChild layout="card">
              <Card data-message-card className="rounded-2xl border-border/80 bg-card/90 shadow-xs">
                <CardHeader className="flex-row items-center gap-3 px-4 py-3 md:px-5 md:py-4">
                  {avatar}
                  <MessageHeader variant="card" className="min-w-0 flex-1">
                    <CardTitle className="truncate" title={author}>{author}</CardTitle>
                  </MessageHeader>
                </CardHeader>
                <CardContent data-slot="message-body" className="px-4 pb-3 pt-0 md:px-5">{children}</CardContent>
                {footer && <CardFooter className="px-4 pb-3 pt-0 md:px-5">{footer}</CardFooter>}
              </Card>
            </BubbleContent>
          </Bubble>
        ) : (
          <div className={cn('flex w-full min-w-0 flex-col gap-1', outgoing ? 'items-end' : 'items-start')}>
            <div className={cn('flex w-full min-w-0 items-end gap-1.5', outgoing ? 'flex-row-reverse' : 'flex-row')}>
              <div className="min-w-0 max-w-[min(78vw,560px)] md:max-w-[min(72%,560px)]">
                <Bubble
                  variant={frameless ? 'frameless' : outgoing ? 'sent' : 'received'}
                  layout="chat"
                  align={outgoing ? 'end' : 'start'}
                  tail={!frameless && first ? (outgoing ? 'right' : 'left') : undefined}
                >
                  <BubbleContent layout={frameless ? 'frameless' : 'conversation'} data-message-card>
                    <div data-slot="message-body" className="flex min-w-0 flex-col gap-1.5">
                      {!frameless && quote}
                      {children}
                    </div>
                  </BubbleContent>
                </Bubble>
              </div>
              {aside && <div className="wx-bubble-aside flex shrink-0 items-center gap-1 self-end pb-0.5">{aside}</div>}
            </div>
            {frameless && quote && <div className="max-w-[min(74vw,460px)] md:max-w-[min(64%,460px)]">{quote}</div>}
          </div>
        )}
      </MessageContent>
    </Message>
  )
}
