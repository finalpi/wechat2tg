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
  return (
    <section className="flex flex-col gap-1" aria-label={t('通讯录分类', 'Directory categories')}>
      {directoryCategories
        .filter(item => onVisibilityChange || !hiddenCategories.includes(item.id))
        .map(item => {
          const itemLabel = isEn ? item.enLabel : item.label
          return (
          <Collapsible
            key={item.id}
            open={category === item.id && !hiddenCategories.includes(item.id)}
            onOpenChange={open => onCategory(open ? item.id : null)}
          >
            <div className="flex items-center gap-1">
              <div className={cn('min-w-0 flex-1', hiddenCategories.includes(item.id) && 'opacity-40')}>
                <CollapsibleTrigger asChild>
                  <Button variant="ghost" className="h-10 w-full justify-start rounded-xl" aria-label={t('分类：{label}', 'Category: {label}', {label: itemLabel})}>
                    <ChevronRight data-icon="inline-start" className={cn('shrink-0 transition-transform', category === item.id && 'rotate-90')} />
                    <span className="min-w-0 flex-1 truncate text-left">{itemLabel}</span>
                    <span className="tabular-nums text-xs text-muted-foreground">
                      {counts?.[item.id] ?? '—'}
                    </span>
                  </Button>
                </CollapsibleTrigger>
              </div>
              {onVisibilityChange && (
                <Button
                  variant="ghost"
                  size="icon"
                  className="rounded-xl"
                  aria-label={hiddenCategories.includes(item.id) ? t('显示{label}', 'Show {label}', {label: itemLabel}) : t('隐藏{label}', 'Hide {label}', {label: itemLabel})}
                  aria-pressed={!hiddenCategories.includes(item.id)}
                  onClick={() => onVisibilityChange(item.id)}
                >
                  {hiddenCategories.includes(item.id) ? <EyeOff /> : <Eye />}
                </Button>
              )}
            </div>
            <CollapsibleContent>{category === item.id && children}</CollapsibleContent>
          </Collapsible>
          )
        })}
      {!onVisibilityChange && hiddenCategories.length === directoryCategories.length && (
        <p className="p-3 text-sm text-muted-foreground">{t('分类已全部隐藏，可在「设置 → 外观与界面」中恢复。', 'All categories are hidden. Restore them in Settings → Appearance & UI.')}</p>
      )}
      {searching && <p className="px-3 py-1.5 text-xs text-muted-foreground">{t('搜索结果', 'Search results')}</p>}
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
    <>
      {[...groups]
        .sort(([a], [b]) => compareLetters(a, b))
        .map(([letter, rows]) => (
          <section key={letter} aria-label={t('通讯录字母 {letter}', 'Directory letter {letter}', {letter})}>
            <h3 className="px-3 py-1.5 text-xs font-medium text-muted-foreground">{letter}</h3>
            <div className="flex flex-col gap-1">
              {rows.map(contact => (
                <Fragment key={contact.wxId}>{renderContact(contact)}</Fragment>
              ))}
            </div>
          </section>
        ))}
    </>
  )
}
