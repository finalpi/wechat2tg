import {cn} from '@/lib/utils'

export function formatTransferSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  if (bytes < 1024) return `${Math.round(bytes)} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

export function formatTransferProgress(loaded: number, total: number | null, percent: number | null): string {
  if (total && total > 0) {
    const pct = percent ?? Math.min(100, Math.round((loaded / total) * 100))
    return `${pct}% · ${formatTransferSize(loaded)} / ${formatTransferSize(total)}`
  }
  if (loaded > 0) return formatTransferSize(loaded)
  return ''
}

export function Progress({
  value,
  indeterminate = false,
  className,
  barClassName,
  label,
}: {
  value?: number | null
  indeterminate?: boolean
  className?: string
  barClassName?: string
  label?: string
}) {
  const isIndeterminate = indeterminate || value === null || value === undefined || !Number.isFinite(value)
  const clamped = isIndeterminate ? 0 : Math.min(100, Math.max(0, value))
  return (
    <div
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={isIndeterminate ? undefined : Math.round(clamped)}
      className={cn('relative h-1.5 w-full overflow-hidden rounded-full bg-muted/90', className)}
    >
      {isIndeterminate ? (
        <div className={cn('wx-progress-indeterminate h-full rounded-full bg-primary/85', barClassName)} />
      ) : (
        <div
          className={cn('h-full rounded-full bg-primary transition-[width] duration-150 ease-out', barClassName)}
          style={{width: `${clamped}%`}}
        />
      )}
    </div>
  )
}
