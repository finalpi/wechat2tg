import {Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue} from '@/components/ui/select'
import {cn} from '@/lib/utils'

export interface PickerOption {
  value: string
  label: string
}

const EMPTY_SENTINEL = '__wx_empty_opt__'

/**
 * Smart selector for settings UI:
 * - <= 4 options: direct-click segmented chips (zero dropdown friction)
 * - > 4 options: clean dropdown <Select>
 */
export function OptionPicker({
  id,
  value,
  options,
  onChange,
  disabled,
  ariaLabel,
  placeholder,
  className,
  size = 'default',
}: {
  id?: string
  value: string
  options: PickerOption[]
  onChange: (value: string) => void
  disabled?: boolean
  ariaLabel?: string
  placeholder?: string
  className?: string
  size?: 'sm' | 'default'
}) {
  if (options.length <= 4) {
    return (
      <div
        id={id}
        role="radiogroup"
        aria-label={ariaLabel}
        className={cn('flex flex-wrap gap-1.5', className)}
      >
        {options.map(opt => {
          const active = opt.value === value
          return (
            <button
              key={opt.value || EMPTY_SENTINEL}
              type="button"
              role="radio"
              aria-checked={active}
              disabled={disabled}
              onClick={() => onChange(opt.value)}
              className={cn(
                'cursor-pointer rounded-[7px] border font-medium transition-colors outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50',
                size === 'sm' ? 'px-2.5 py-1 text-xs' : 'px-3 py-1.5 text-[13px]',
                active
                  ? 'border-primary/50 bg-primary/15 text-primary'
                  : 'border-border bg-background text-foreground/85 hover:bg-accent hover:text-foreground',
              )}
            >
              {opt.label}
            </button>
          )
        })}
      </div>
    )
  }

  const encoded = value === '' ? EMPTY_SENTINEL : value
  return (
    <Select
      value={encoded}
      disabled={disabled}
      onValueChange={next => onChange(next === EMPTY_SENTINEL ? '' : next)}
    >
      <SelectTrigger
        id={id}
        aria-label={ariaLabel}
        className={cn('w-full', size === 'sm' && 'h-8 text-xs', className)}
      >
        <SelectValue placeholder={placeholder} />
      </SelectTrigger>
      <SelectContent>
        <SelectGroup>
          {options.map(opt => (
            <SelectItem key={opt.value || EMPTY_SENTINEL} value={opt.value === '' ? EMPTY_SENTINEL : opt.value}>
              {opt.label}
            </SelectItem>
          ))}
        </SelectGroup>
      </SelectContent>
    </Select>
  )
}
