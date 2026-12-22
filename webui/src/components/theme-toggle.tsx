import type {ComponentProps, MouseEvent, ReactNode} from 'react'
import {CfMoon, CfSun} from '@/components/campfire-icons'
import {Button} from '@/components/ui/button'
import type {ThemeMode, ThemeTransitionTrigger} from '@/lib/theme-system'
import {cn} from '@/lib/utils'

export function ThemeToggleIcon({
  theme,
  className,
  iconClassName = 'size-[18px]',
}: {
  theme: ThemeMode
  className?: string
  iconClassName?: string
}) {
  const isDark = theme === 'dark'
  return (
    <span className={cn('relative inline-flex items-center justify-center', iconClassName, className)} aria-hidden="true">
      <CfSun
        className={cn(
          'absolute inset-0 transition-[transform,opacity] duration-300 ease-[cubic-bezier(0.4,0,0.2,1)] motion-reduce:transition-none',
          iconClassName,
          isDark ? 'rotate-0 scale-100 opacity-100' : '-rotate-90 scale-0 opacity-0',
        )}
      />
      <CfMoon
        className={cn(
          'absolute inset-0 transition-[transform,opacity] duration-300 ease-[cubic-bezier(0.4,0,0.2,1)] motion-reduce:transition-none',
          iconClassName,
          isDark ? 'rotate-90 scale-0 opacity-0' : 'rotate-0 scale-100 opacity-100',
        )}
      />
    </span>
  )
}

export interface ThemeToggleProps
  extends Omit<ComponentProps<typeof Button>, 'onClick' | 'children'> {
  theme: ThemeMode
  onToggle: (trigger?: ThemeTransitionTrigger) => void
  iconClassName?: string
  children?: ReactNode
}

/**
 * Reusable 30° diagonal-blinds theme toggle button with synchronized 300ms
 * Sun/Moon rotate + scale micro-interaction.
 */
export function ThemeToggle({
  theme,
  onToggle,
  iconClassName,
  children,
  className,
  ...buttonProps
}: ThemeToggleProps) {
  const handleClick = (event: MouseEvent<HTMLButtonElement>) => {
    onToggle(event)
  }

  return (
    <Button
      type="button"
      onClick={handleClick}
      className={cn(children ? 'gap-2' : undefined, className)}
      {...buttonProps}
    >
      <ThemeToggleIcon theme={theme} iconClassName={iconClassName} />
      {children}
    </Button>
  )
}
