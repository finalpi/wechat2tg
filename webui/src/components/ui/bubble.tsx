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
        sent: 'chat-bubble-sent [&>[data-slot=bubble-content]]:rounded-2xl [&>[data-slot=bubble-content]]:text-foreground',
        received: 'chat-bubble-received [&>[data-slot=bubble-content]]:rounded-2xl [&>[data-slot=bubble-content]]:text-card-foreground',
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

function BubbleTail({side}: {side: 'left' | 'right'}) {
  // Seamless curved pointer anchored to the top side of the first bubble in a group,
  // using the opaque CSS custom property fill so there is zero double-alpha seam.
  if (side === 'left') {
    return (
      <svg
        aria-hidden="true"
        viewBox="0 0 8 13"
        className="chat-bubble-tail chat-bubble-tail-left pointer-events-none absolute -left-[7px] top-[10px] h-[13px] w-[8px] select-none"
      >
        <path d="M8 0.5 C4.5 2.5 1.8 4.6 0.6 6 C1.8 7.5 4.8 9.8 8 12.5 Z" className="chat-bubble-tail-fill" />
        <path d="M7.5 0.6 C4.3 2.5 1.8 4.6 0.7 6 C1.8 7.4 4.5 9.7 7.5 12.4" fill="none" strokeWidth="1" strokeLinecap="round" strokeLinejoin="round" className="chat-bubble-tail-stroke" />
      </svg>
    )
  }
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 8 13"
      className="chat-bubble-tail chat-bubble-tail-right pointer-events-none absolute -right-[7px] top-[10px] h-[13px] w-[8px] select-none"
    >
      <path d="M0 0.5 C3.5 2.5 6.2 4.6 7.4 6 C6.2 7.5 3.2 9.8 0 12.5 Z" className="chat-bubble-tail-fill" />
      <path d="M0.5 0.6 C3.7 2.5 6.2 4.6 7.3 6 C6.2 7.4 3.5 9.7 0.5 12.4" fill="none" strokeWidth="1" strokeLinecap="round" strokeLinejoin="round" className="chat-bubble-tail-stroke" />
    </svg>
  )
}

function Bubble({
  variant,
  layout,
  align = 'start',
  tail,
  className,
  children,
  ...props
}: React.ComponentProps<'div'> & VariantProps<typeof bubbleVariants> & {align?: 'start' | 'end'; tail?: 'left' | 'right'}) {
  return (
    <div
      data-slot="bubble"
      data-variant={variant}
      data-align={align}
      data-tail={tail}
      className={cn(bubbleVariants({variant, layout}), className)}
      {...props}
    >
      {tail && (variant === 'sent' || variant === 'received') && <BubbleTail side={tail} />}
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
