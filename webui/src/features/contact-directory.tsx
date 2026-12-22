import {Fragment, type ReactNode} from 'react'
import {ChevronRight, Eye, EyeOff} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Collapsible, CollapsibleContent, CollapsibleTrigger} from '@/components/ui/collapsible'
import {cn} from '@/lib/utils'
import type {Contact, ContactCategory, ContactCounts} from '@/lib/messages-api'
import {directoryCategories} from '@/lib/chat-preferences'
import {useI18n} from '@/lib/i18n'

export function ContactDirectory({
  category,
  onCategory,
  counts,
  searching,
  children,
  hiddenCategories = [],
  onVisibilityChange,
}: {
  category: ContactCategory | null
  onCategory: (value: ContactCategory | null) => void
  counts?: ContactCounts
  searching: boolean
  children: ReactNode
  hiddenCategories?: ContactCategory[]
  onVisibilityChange?: (category: ContactCategory) => void
}) {
  const {isEn, t} = useI18n()

  if (searching && !onVisibilityChange) {
    return (
      <section className="flex flex-col gap-1" aria-label={t('通讯录搜索结果', 'Directory search results')}>
        <p className="px-2 py-1 text-[11px] font-medium text-muted-foreground">{t('搜索结果', 'Search results')}</p>
        {children}
      </section>
    )
  }

  return (
    <section className="flex flex-col gap-1" aria-label={t('通讯录分类', 'Directory categories')}>
      {directoryCategories
        .filter(item => onVisibilityChange || !hiddenCategories.includes(item.id))
        .map(item => {
          const itemLabel = isEn ? item.enLabel : item.label
          const hidden = hiddenCategories.includes(item.id)
          const open = category === item.id && !hidden
          return (
          <Collapsible
            key={item.id}
            open={open}
            onOpenChange={next => onCategory(next ? item.id : null)}
          >
            <div className={cn('flex items-center gap-1', open && !onVisibilityChange && 'sticky top-0 z-10 bg-sidebar py-0.5')}>
              <div className={cn('min-w-0 flex-1', hidden && 'opacity-40')}>
                <CollapsibleTrigger asChild>
                  <Button
                    variant="ghost"
                    className={cn(
                      'h-9 w-full justify-start gap-2 rounded-[8px] px-2.5 text-[13px] font-medium text-foreground hover:bg-[var(--cf-message-bg)]/70',
                      open && 'bg-[var(--cf-message-bg)] font-semibold',
                    )}
                    aria-label={t('分类：{label}', 'Category: {label}', {label: itemLabel})}
                  >
                    <ChevronRight data-icon="inline-start" className={cn('size-3.5 shrink-0 text-muted-foreground transition-transform duration-150', open && 'rotate-90 text-foreground')} />
                    <span className="min-w-0 flex-1 truncate text-left">{itemLabel}</span>
                    <span className="font-mono text-[11px] font-normal tabular-nums text-muted-foreground">
                      {counts?.[item.id] ?? '—'}
                    </span>
                  </Button>
                </CollapsibleTrigger>
              </div>
              {onVisibilityChange && (
                <Button
                  variant="ghost"
                  size="icon"
                  className="size-8 rounded-[6px]"
                  aria-label={hidden ? t('显示{label}', 'Show {label}', {label: itemLabel}) : t('隐藏{label}', 'Hide {label}', {label: itemLabel})}
                  aria-pressed={!hidden}
                  onClick={() => onVisibilityChange(item.id)}
                >
                  {hidden ? <EyeOff className="size-4" /> : <Eye className="size-4" />}
                </Button>
              )}
            </div>
            <CollapsibleContent className="ml-3.5 mt-1 border-l border-border/80 pb-1.5 pl-2">
              {open && children}
            </CollapsibleContent>
          </Collapsible>
          )
        })}
      {!onVisibilityChange && hiddenCategories.length === directoryCategories.length && (
        <p className="p-3 text-sm text-muted-foreground">{t('分类已全部隐藏，可在「设置 → 外观与界面」中恢复。', 'All categories are hidden. Restore them in Settings → Appearance & UI.')}</p>
      )}
    </section>
  )
}

function compareLetters(a: string, b: string) {
  if (a === b) return 0
  if (a === '#') return 1
  if (b === '#') return -1
  return a.localeCompare(b)
}

export function LetterContacts({contacts, renderContact}: {contacts: Contact[]; renderContact: (contact: Contact) => ReactNode}) {
  const {t} = useI18n()
  const groups = new Map<string, Contact[]>()
  for (const contact of contacts) {
    const initial = contact.indexLetter || contact.name.charAt(0).toUpperCase()
    const letter = /^[A-Z]$/.test(initial) ? initial : '#'
    const rows = groups.get(letter) || []
    rows.push(contact)
    groups.set(letter, rows)
  }
  return (
    <div className="flex flex-col gap-1.5">
      {[...groups]
        .sort(([a], [b]) => compareLetters(a, b))
        .map(([letter, rows]) => (
          <section key={letter} aria-label={t('通讯录字母 {letter}', 'Directory letter {letter}', {letter})}>
            <div className="flex items-center gap-2 px-1.5 pb-0.5 pt-1">
              <span className="font-mono text-[10.5px] font-semibold text-muted-foreground/80">{letter}</span>
              <span className="h-px flex-1 bg-border/60" />
            </div>
            <div className="flex flex-col gap-0.5">
              {rows.map(contact => (
                <Fragment key={contact.wxId}>{renderContact(contact)}</Fragment>
              ))}
            </div>
          </section>
        ))}
    </div>
  )
}
