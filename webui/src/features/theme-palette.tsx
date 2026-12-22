import {Monitor} from 'lucide-react'
import {CfArt, CfCheck, CfMoon, CfSun} from '@/components/campfire-icons'
import {Button} from '@/components/ui/button'
import {Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, DialogTrigger} from '@/components/ui/dialog'
import {
  ACCENT_OPTIONS,
  BUBBLE_STYLE_OPTIONS,
  LIGHT_SURFACE_OPTIONS,
  SURFACE_OPTIONS,
  type ThemeSystem,
} from '@/lib/theme-system'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

export function ThemePaletteContent({themeSystem}: {themeSystem: ThemeSystem}) {
  const {t, isEn} = useI18n()
  const {
    theme,
    preference,
    surface,
    lightSurface,
    bubbleStyle,
    accent,
    setPreference,
    setSurface,
    setLightSurface,
    setBubbleStyle,
    setAccent,
  } = themeSystem
  const isDark = theme === 'dark'

  return (
    <div className="flex flex-col gap-4">
      {/* Live compact chat preview reflecting active mode, surface, bubble style & accent */}
      <div className="flex flex-col gap-1.5 rounded-[12px] border border-border bg-[var(--cf-bg-canvas)] px-4 py-3">
        <div className="flex justify-start">
          <div className="relative max-w-[82%] rounded-[18px] rounded-bl-[3px] border border-[var(--cf-bubble-in-border)] bg-[var(--cf-bubble-in-bg)] px-3.5 py-[7px] text-[13px] leading-snug text-[color:var(--cf-bubble-in-fg)] shadow-[0_1px_1.5px_rgb(0_0_0_/_4%)]">
            <span>{t('这个配色看起来很舒服', 'This palette feels super clean')}</span>
            <span aria-hidden="true" className="inline-block w-[2.85rem] select-none">&nbsp;</span>
            <span className="pointer-events-none absolute right-3 bottom-[7px] text-[10.5px] leading-none tabular-nums text-[color:var(--cf-bubble-in-meta)]">16:12</span>
            <svg aria-hidden="true" viewBox="0 0 11 16" fill="none" className="pointer-events-none absolute -bottom-[1px] -left-[8px] h-[16px] w-[11px]">
              <path fill="var(--cf-bubble-in-bg)" d="M 7.5 0 L 11 0 L 11 15.5 L 1.6 15.5 C 0.8 15.5 0.6 14.8 1.2 14.3 C 4.6 12.1 7.5 8.1 7.5 2.5 Z" />
              <path stroke="var(--cf-bubble-in-border)" strokeWidth="1" strokeLinecap="round" strokeLinejoin="round" d="M 7.5 0 L 7.5 2.5 C 7.5 8.1 4.6 12.1 1.2 14.3 C 0.6 14.8 0.8 15.5 1.6 15.5 L 11 15.5" />
            </svg>
          </div>
        </div>
        <div className="flex justify-end">
          <div className="relative max-w-[82%] rounded-[18px] rounded-br-[3px] border border-[var(--cf-bubble-out-border)] bg-[var(--cf-bubble-out-bg)] px-3.5 py-[7px] text-[13px] leading-snug text-[color:var(--cf-bubble-out-fg)] shadow-[0_1px_1.5px_rgb(0_0_0_/_4%)]">
            <span>{t('浅色和深色都能单独调了', 'Both light & dark are customizable')}</span>
            <span aria-hidden="true" className="inline-block w-[2.85rem] select-none">&nbsp;</span>
            <span className="pointer-events-none absolute right-3 bottom-[7px] text-[10.5px] leading-none tabular-nums text-[color:var(--cf-bubble-out-meta)]">16:13</span>
            <svg aria-hidden="true" viewBox="0 0 11 16" fill="none" className="pointer-events-none absolute -bottom-[1px] -right-[8px] h-[16px] w-[11px] -scale-x-100">
              <path fill="var(--cf-bubble-out-bg)" d="M 7.5 0 L 11 0 L 11 15.5 L 1.6 15.5 C 0.8 15.5 0.6 14.8 1.2 14.3 C 4.6 12.1 7.5 8.1 7.5 2.5 Z" />
              <path stroke="var(--cf-bubble-out-border)" strokeWidth="1" strokeLinecap="round" strokeLinejoin="round" d="M 7.5 0 L 7.5 2.5 C 7.5 8.1 4.6 12.1 1.2 14.3 C 0.6 14.8 0.8 15.5 1.6 15.5 L 11 15.5" />
            </svg>
          </div>
        </div>
      </div>

      <div className="flex flex-col gap-2">
        <span className="text-xs font-medium text-muted-foreground">{t('外观模式', 'Color Mode')}</span>
        <div className="grid grid-cols-3 gap-2">
          <button
            type="button"
            onClick={e => setPreference('light', e)}
            className={cn(
              'flex items-center justify-center gap-1.5 rounded-[8px] border px-3 py-2 text-sm font-medium transition-colors',
              preference === 'light'
                ? 'border-primary/45 bg-primary/12 text-primary'
                : 'border-border bg-background text-foreground hover:bg-accent',
            )}
          >
            <CfSun className="size-4" /> {t('浅色', 'Light')}
          </button>
          <button
            type="button"
            onClick={e => setPreference('dark', e)}
            className={cn(
              'flex items-center justify-center gap-1.5 rounded-[8px] border px-3 py-2 text-sm font-medium transition-colors',
              preference === 'dark'
                ? 'border-primary/45 bg-primary/12 text-primary'
                : 'border-border bg-background text-foreground hover:bg-accent',
            )}
          >
            <CfMoon className="size-4" /> {t('深色', 'Dark')}
          </button>
          <button
            type="button"
            onClick={e => setPreference('system', e)}
            className={cn(
              'flex items-center justify-center gap-1.5 rounded-[8px] border px-3 py-2 text-sm font-medium transition-colors',
              preference === 'system'
                ? 'border-primary/45 bg-primary/12 text-primary'
                : 'border-border bg-background text-foreground hover:bg-accent',
            )}
          >
            <Monitor className="size-4" /> {t('跟随系统', 'System')}
          </button>
        </div>
      </div>

      <div className="flex flex-col gap-2">
        <span className="text-xs font-medium text-muted-foreground">
          {isDark ? t('深色画布材质', 'Dark Surface') : t('浅色画布材质', 'Light Surface')}
        </span>
        <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
          {isDark
            ? SURFACE_OPTIONS.map(option => {
                const active = surface === option.id
                return (
                  <button
                    key={option.id}
                    type="button"
                    onClick={() => setSurface(option.id)}
                    className={cn(
                      'flex items-center gap-2.5 rounded-[8px] border px-3 py-2 text-left transition-colors',
                      active
                        ? 'border-primary/45 bg-primary/12'
                        : 'border-border bg-background hover:bg-accent',
                    )}
                  >
                    <span className={cn('size-5 shrink-0 rounded-full ring-1 ring-border', option.swatchClass)} />
                    <span className="flex min-w-0 flex-1 flex-col">
                      <span className="truncate text-xs font-medium text-foreground">{isEn ? option.enLabel : option.label}</span>
                      <span className="truncate text-[11px] text-muted-foreground">{isEn ? option.enHint : option.hint}</span>
                    </span>
                    {active && <CfCheck className="size-3.5 shrink-0 text-primary" />}
                  </button>
                )
              })
            : LIGHT_SURFACE_OPTIONS.map(option => {
                const active = lightSurface === option.id
                return (
                  <button
                    key={option.id}
                    type="button"
                    onClick={() => setLightSurface(option.id)}
                    className={cn(
                      'flex items-center gap-2.5 rounded-[8px] border px-3 py-2 text-left transition-colors',
                      active
                        ? 'border-primary/45 bg-primary/12'
                        : 'border-border bg-background hover:bg-accent',
                    )}
                  >
                    <span className={cn('size-5 shrink-0 rounded-full ring-1 ring-border', option.swatchClass)} />
                    <span className="flex min-w-0 flex-1 flex-col">
                      <span className="truncate text-xs font-medium text-foreground">{isEn ? option.enLabel : option.label}</span>
                      <span className="truncate text-[11px] text-muted-foreground">{isEn ? option.enHint : option.hint}</span>
                    </span>
                    {active && <CfCheck className="size-3.5 shrink-0 text-primary" />}
                  </button>
                )
              })}
        </div>
      </div>

      <div className="flex flex-col gap-2">
        <span className="text-xs font-medium text-muted-foreground">{t('聊天气泡风格', 'Bubble Style')}</span>
        <div className="grid grid-cols-3 gap-2">
          {BUBBLE_STYLE_OPTIONS.map(option => {
            const active = bubbleStyle === option.id
            return (
              <button
                key={option.id}
                type="button"
                onClick={() => setBubbleStyle(option.id)}
                className={cn(
                  'flex flex-col items-start gap-0.5 rounded-[8px] border px-2.5 py-2 text-left transition-colors',
                  active
                    ? 'border-primary/45 bg-primary/12 text-primary'
                    : 'border-border bg-background text-foreground hover:bg-accent',
                )}
              >
                <span className="text-xs font-medium">{isEn ? option.enLabel : option.label}</span>
                <span className="line-clamp-1 text-[10.5px] text-muted-foreground">{isEn ? option.enHint : option.hint}</span>
              </button>
            )
          })}
        </div>
      </div>

      <div className="flex flex-col gap-2">
        <span className="text-xs font-medium text-muted-foreground">{t('强调色', 'Accent Color')}</span>
        <div className="grid grid-cols-3 gap-2">
          {ACCENT_OPTIONS.map(option => {
            const active = accent === option.id
            return (
              <button
                key={option.id}
                type="button"
                onClick={() => setAccent(option.id)}
                className={cn(
                  'flex items-center gap-2 rounded-[8px] border px-2.5 py-2 text-xs font-medium transition-colors',
                  active
                    ? 'border-primary/45 bg-primary/12 text-primary'
                    : 'border-border bg-background text-foreground hover:bg-accent',
                )}
              >
                <span className={cn('size-3.5 shrink-0 rounded-full', option.swatchClass)} />
                <span className="truncate">{isEn ? option.enLabel : option.label}</span>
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
  const {t} = useI18n()
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      {trigger && (
        <DialogTrigger asChild>
          <Button
            variant="ghost"
            size="icon"
            aria-label={t('材质与调色盘', 'Surface & Palette')}
            title={t('材质与调色盘', 'Surfaces & Palette')}
            className="size-10 rounded-[12px] text-muted-foreground hover:bg-muted hover:text-foreground"
          >
            <CfArt className="size-[19px]" />
          </Button>
        </DialogTrigger>
      )}
      <DialogContent className="max-w-md rounded-[12px] border-border bg-popover shadow-sm">
        <DialogHeader>
          <DialogTitle>{t('外观与调色盘', 'Appearance & Palette')}</DialogTitle>
          <DialogDescription className="sr-only">{t('调整外观模式、画布材质、聊天气泡风格与强调色', 'Customize color mode, surface material, bubble style, and accent color')}</DialogDescription>
        </DialogHeader>
        <ThemePaletteContent themeSystem={themeSystem} />
      </DialogContent>
    </Dialog>
  )
}
