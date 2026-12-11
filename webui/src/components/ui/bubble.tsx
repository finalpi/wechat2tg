import * as React from 'react'
import {cva, type VariantProps} from 'class-variance-authority'
import {Slot} from '@radix-ui/react-slot'
import {cn} from '@/lib/utils'

// Modern OKLch low-glare message bubbles per docs/webui-design-spec.md
const bubbleVariants = cva(
  'group/bubble relative flex min-w-0 flex-col gap-1 data-[align=end]:self-end',
  {
    variants: {
      layout: {
        chat: 'w-fit max-w-full',
        card: 'w-full max-w-full',
      },
      variant: {
        default: '[&>[data-slot=bubble-content]]:bg-primary [&>[data-slot=bubble-content]]:text-primary-foreground',
        sent: '[&>[data-slot=bubble-content]]:rounded-2xl [&>[data-slot=bubble-content]]:rounded-tr-md [&>[data-slot=bubble-content]]:bg-primary/15 [&>[data-slot=bubble-content]]:text-foreground [&>[data-slot=bubble-content]]:ring-1 [&>[data-slot=bubble-content]]:ring-primary/30 hover:[&>[data-slot=bubble-content]]:bg-primary/20',
        received: '[&>[data-slot=bubble-content]]:rounded-2xl [&>[data-slot=bubble-content]]:rounded-tl-md [&>[data-slot=bubble-content]]:bg-card/95 [&>[data-slot=bubble-content]]:text-card-foreground [&>[data-slot=bubble-content]]:ring-1 [&>[data-slot=bubble-content]]:ring-border/80 hover:[&>[data-slot=bubble-content]]:bg-card',
        frameless: '[&>[data-slot=bubble-content]]:border-none [&>[data-slot=bubble-content]]:bg-transparent [&>[data-slot=bubble-content]]:p-0 [&>[data-slot=bubble-content]]:shadow-none [&>[data-slot=bubble-content]]:ring-0',
        secondary: '[&>[data-slot=bubble-content]]:bg-secondary [&>[data-slot=bubble-content]]:text-secondary-foreground',
        muted: '[&>[data-slot=bubble-content]]:bg-muted',
        outline: '[&>[data-slot=bubble-content]]:border [&>[data-slot=bubble-content]]:border-border/80 [&>[data-slot=bubble-content]]:bg-card',
        ghost: '[&>[data-slot=bubble-content]]:border-none [&>[data-slot=bubble-content]]:bg-transparent [&>[data-slot=bubble-content]]:p-0',
        destructive: '[&>[data-slot=bubble-content]]:bg-destructive/15 [&>[data-slot=bubble-content]]:text-destructive',
      },
    },
    defaultVariants: {variant: 'default', layout: 'chat'},
  },
)

function Bubble({
  variant,
  layout,
  align = 'start',
  className,
  ...props
}: React.ComponentProps<'div'> & VariantProps<typeof bubbleVariants> & {align?: 'start' | 'end'}) {
  return (
    <div
      data-slot="bubble"
      data-variant={variant}
      data-align={align}
      className={cn(bubbleVariants({variant, layout}), className)}
      {...props}
    />
  )
}

function BubbleContent({
  asChild = false,
  layout = 'default',
  className,
  ...props
}: React.ComponentProps<'div'> & {asChild?: boolean; layout?: 'default' | 'card' | 'conversation' | 'frameless'}) {
  const Comp = asChild ? Slot : 'div'
  return (
    <Comp
      data-slot="bubble-content"
      className={cn(
        'max-w-full min-w-0 break-words text-sm leading-relaxed',
        layout === 'card'
          ? 'w-full overflow-hidden rounded-2xl p-0'
          : layout === 'frameless'
            ? 'w-fit overflow-visible rounded-xl p-0 text-sm leading-relaxed'
            : layout === 'conversation'
              ? 'chat-bubble flex min-h-9 w-fit items-center overflow-visible px-3.5 py-2.5 text-sm leading-relaxed shadow-xs'
              : 'w-fit overflow-hidden rounded-xl px-3.5 py-2.5 text-sm',
        className,
      )}
      {...props}
    />
  )
}

export {Bubble, BubbleContent}
