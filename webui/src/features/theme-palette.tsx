import {Check, Moon, Palette, Sun} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, DialogTrigger} from '@/components/ui/dialog'
import {ACCENT_OPTIONS, SURFACE_OPTIONS, type ThemeSystem} from '@/lib/theme-system'
import {cn} from '@/lib/utils'

export function ThemePaletteContent({themeSystem}: {themeSystem: ThemeSystem}) {
  const {theme, surface, accent, setTheme, setSurface, setAccent} = themeSystem
  return (
    <div className="flex flex-col gap-5">
      <div className="flex flex-col gap-2">
        <span className="text-xs font-medium text-muted-foreground">外观模式</span>
        <div className="grid grid-cols-2 gap-2">
          <button
            type="button"
            onClick={() => setTheme('light')}
            className={cn(
              'flex items-center justify-center gap-2 rounded-xl border px-3 py-2 text-sm font-medium transition-colors',
              theme === 'light'
                ? 'border-primary/40 bg-primary/15 text-primary ring-1 ring-primary/25'
                : 'border-border/80 bg-background/50 text-foreground hover:bg-accent',
            )}
          >
            <Sun className="size-4" /> 浅色
          </button>
          <button
            type="button"
            onClick={() => setTheme('dark')}
            className={cn(
              'flex items-center justify-center gap-2 rounded-xl border px-3 py-2 text-sm font-medium transition-colors',
              theme === 'dark'
                ? 'border-primary/40 bg-primary/15 text-primary ring-1 ring-primary/25'
                : 'border-border/80 bg-background/50 text-foreground hover:bg-accent',
            )}
          >
            <Moon className="size-4" /> 深色
          </button>
        </div>
      </div>

      <div className="flex flex-col gap-2">
        <div className="flex items-center justify-between gap-2">
          <span className="text-xs font-medium text-muted-foreground">深色表面材质（OKLch）</span>
          {theme !== 'dark' && (
            <span className="text-[11px] text-muted-foreground">切换深色后生效</span>
          )}
        </div>
        <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
          {SURFACE_OPTIONS.map(option => {
            const active = surface === option.id
            return (
              <button
                key={option.id}
                type="button"
                onClick={() => {
                  setSurface(option.id)
                  if (theme !== 'dark') setTheme('dark')
                }}
                className={cn(
                  'flex items-center gap-2.5 rounded-xl border px-3 py-2 text-left transition-colors',
                  active
                    ? 'border-primary/40 bg-primary/15 ring-1 ring-primary/25'
                    : 'border-border/75 bg-background/50 hover:bg-accent',
                )}
              >
                <span className={cn('size-5 shrink-0 rounded-full ring-1 ring-border', option.swatchClass)} />
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="truncate text-xs font-medium text-foreground">{option.label}</span>
                  <span className="truncate text-[11px] text-muted-foreground">{option.hint}</span>
                </span>
                {active && <Check className="size-3.5 shrink-0 text-primary" />}
              </button>
            )
          })}
        </div>
      </div>

      <div className="flex flex-col gap-2">
        <span className="text-xs font-medium text-muted-foreground">品牌强调色</span>
        <div className="grid grid-cols-3 gap-2">
          {ACCENT_OPTIONS.map(option => {
            const active = accent === option.id
            return (
              <button
                key={option.id}
                type="button"
                onClick={() => setAccent(option.id)}
                className={cn(
                  'flex items-center gap-2 rounded-xl border px-2.5 py-2 text-xs font-medium transition-colors',
                  active
                    ? 'border-primary/40 bg-primary/15 text-primary ring-1 ring-primary/25'
                    : 'border-border/75 bg-background/50 text-foreground hover:bg-accent',
                )}
              >
                <span className={cn('size-3.5 shrink-0 rounded-full', option.swatchClass)} />
                <span className="truncate">{option.label}</span>
              </button>
            )
          })}
        </div>
      </div>
    </div>
  )
}

export function ThemePaletteDialog({
  themeSystem,
  open,
  onOpenChange,
  trigger = true,
}: {
  themeSystem: ThemeSystem
  open?: boolean
  onOpenChange?: (open: boolean) => void
  trigger?: boolean
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      {trigger && (
        <DialogTrigger asChild>
          <Button
            variant="ghost"
            size="icon"
            aria-label="材质与调色盘"
            title="OKLch 材质与强调色"
            className="size-10 rounded-xl text-muted-foreground hover:bg-sidebar-accent hover:text-foreground"
          >
            <Palette className="size-[18px]" />
          </Button>
        </DialogTrigger>
      )}
      <DialogContent className="max-w-md rounded-2xl border-border/80 bg-popover">
        <DialogHeader>
          <DialogTitle>外观材质与调色盘</DialogTitle>
          <DialogDescription>OKLch 单色相微染色主题系统，即时生效并自动持久化。</DialogDescription>
        </DialogHeader>
        <ThemePaletteContent themeSystem={themeSystem} />
      </DialogContent>
    </Dialog>
  )
}
