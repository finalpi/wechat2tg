import * as React from 'react'
import {cva, type VariantProps} from 'class-variance-authority'
import {Slot} from '@radix-ui/react-slot'
import {cn} from '@/lib/utils'

// WeChat-styled speech bubbles adapted to Tailwind 3 + CSS variable tokens.
const bubbleVariants = cva(
  'group/bubble relative flex min-w-0 flex-col gap-1 data-[align=end]:self-end',
  {
    variants: {
      layout: {
        chat: 'w-fit max-w-[92%] md:max-w-[78%]',
        card: 'w-full max-w-full',
      },
      variant: {
        default: '[&>[data-slot=bubble-content]]:bg-primary [&>[data-slot=bubble-content]]:text-primary-foreground',
        sent: '[&>[data-slot=bubble-content]]:bg-[var(--wx-bubble-sent)] [&>[data-slot=bubble-content]]:text-[var(--wx-bubble-sent-ink)] [&>[data-slot=bubble-content]]:border-transparent',
        received: '[&>[data-slot=bubble-content]]:bg-[var(--wx-bubble-received)] [&>[data-slot=bubble-content]]:text-[var(--wx-bubble-received-ink)] [&>[data-slot=bubble-content]]:border-[var(--wx-bubble-border)]',
        secondary: '[&>[data-slot=bubble-content]]:bg-secondary [&>[data-slot=bubble-content]]:text-secondary-foreground',
        muted: '[&>[data-slot=bubble-content]]:bg-muted',
        outline: '[&>[data-slot=bubble-content]]:border-[var(--wx-bubble-border)] [&>[data-slot=bubble-content]]:bg-[var(--wx-bubble-received)]',
        ghost: '[&>[data-slot=bubble-content]]:border-none [&>[data-slot=bubble-content]]:bg-transparent [&>[data-slot=bubble-content]]:p-0',
        destructive: '[&>[data-slot=bubble-content]]:bg-destructive/10 [&>[data-slot=bubble-content]]:text-destructive',
      },
    },
    defaultVariants: {variant: 'default', layout: 'chat'},
  },
)

function Bubble({variant, layout, align = 'start', className, ...props}: React.ComponentProps<'div'> & VariantProps<typeof bubbleVariants> & {align?: 'start' | 'end'}) {
  return <div data-slot="bubble" data-variant={variant} data-align={align} className={cn(bubbleVariants({variant, layout}), className)} {...props} />
}

function BubbleContent({asChild = false, layout = 'default', className, ...props}: React.ComponentProps<'div'> & {asChild?: boolean; layout?: 'default' | 'card' | 'conversation'}) {
  const Comp = asChild ? Slot : 'div'
  return (
    <Comp
      data-slot="bubble-content"
      className={cn(
        'max-w-full min-w-0 break-words border border-transparent text-base leading-relaxed',
        layout === 'card'
          ? 'w-full overflow-hidden rounded-xl p-0'
          : layout === 'conversation'
            ? 'chat-bubble w-fit overflow-visible rounded-[6px] px-3 py-2 text-[14.5px] leading-[1.55]'
            : 'w-fit overflow-hidden rounded-lg px-3 py-2 md:text-sm',
        className,
      )}
      {...props}
    />
  )
}

export {Bubble, BubbleContent}
