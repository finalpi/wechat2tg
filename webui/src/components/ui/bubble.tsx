import * as React from 'react'
import {cva, type VariantProps} from 'class-variance-authority'
import {Slot} from '@radix-ui/react-slot'
import {cn} from '@/lib/utils'

// True ONCE Campfire flat warm-stone message blocks:
// Borderless, zero drop shadow, crisp rounded-[12px], utilitarian warmth & legibility.
const bubbleVariants = cva(
  'group/bubble relative flex min-w-0 flex-col gap-1',
  {
    variants: {
      layout: {
        chat: 'w-fit max-w-full',
        card: 'w-full max-w-full',
      },
      variant: {
        default: '[&>[data-slot=bubble-content]]:rounded-[12px] [&>[data-slot=bubble-content]]:bg-primary [&>[data-slot=bubble-content]]:px-3 [&>[data-slot=bubble-content]]:py-2 [&>[data-slot=bubble-content]]:text-primary-foreground',
        sent: '[&>[data-slot=bubble-content]]:rounded-[12px] [&>[data-slot=bubble-content]]:bg-[var(--cf-message-bg)] [&>[data-slot=bubble-content]]:px-3 [&>[data-slot=bubble-content]]:py-2 [&>[data-slot=bubble-content]]:text-foreground hover:[&>[data-slot=bubble-content]]:bg-[var(--cf-message-bg-hover)]',
        received: '[&>[data-slot=bubble-content]]:rounded-[12px] [&>[data-slot=bubble-content]]:bg-[var(--cf-message-bg)] [&>[data-slot=bubble-content]]:px-3 [&>[data-slot=bubble-content]]:py-2 [&>[data-slot=bubble-content]]:text-foreground hover:[&>[data-slot=bubble-content]]:bg-[var(--cf-message-bg-hover)]',
        frameless: '[&>[data-slot=bubble-content]]:border-none [&>[data-slot=bubble-content]]:bg-transparent [&>[data-slot=bubble-content]]:p-0 [&>[data-slot=bubble-content]]:shadow-none [&>[data-slot=bubble-content]]:ring-0',
        secondary: '[&>[data-slot=bubble-content]]:rounded-[12px] [&>[data-slot=bubble-content]]:bg-secondary [&>[data-slot=bubble-content]]:text-secondary-foreground',
        muted: '[&>[data-slot=bubble-content]]:rounded-[12px] [&>[data-slot=bubble-content]]:bg-muted',
        outline: '[&>[data-slot=bubble-content]]:rounded-[12px] [&>[data-slot=bubble-content]]:border [&>[data-slot=bubble-content]]:border-border [&>[data-slot=bubble-content]]:bg-card',
        ghost: '[&>[data-slot=bubble-content]]:border-none [&>[data-slot=bubble-content]]:bg-transparent [&>[data-slot=bubble-content]]:p-0',
        destructive: '[&>[data-slot=bubble-content]]:rounded-[12px] [&>[data-slot=bubble-content]]:bg-destructive/12 [&>[data-slot=bubble-content]]:text-destructive',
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
  children,
  ...props
}: React.ComponentProps<'div'> & VariantProps<typeof bubbleVariants> & {align?: 'start' | 'end'}) {
  return (
    <div
      data-slot="bubble"
      data-variant={variant}
      data-align={align}
      className={cn(bubbleVariants({variant, layout}), className)}
      {...props}
    >
      {children}
    </div>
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
        'max-w-full min-w-0 break-words text-[14.5px] leading-[1.45]',
        layout === 'card'
          ? 'w-full overflow-hidden rounded-[12px] p-0'
          : layout === 'frameless'
            ? 'w-fit overflow-visible rounded-[12px] p-0'
            : layout === 'conversation'
              ? 'chat-bubble flex w-fit flex-col overflow-visible'
              : 'w-fit overflow-hidden rounded-[10px] px-3 py-2 text-sm',
        className,
      )}
      {...props}
    />
  )
}

export {Bubble, BubbleContent}
