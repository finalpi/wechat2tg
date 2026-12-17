import {useEffect, useMemo, useRef, useState} from 'react'
import {Languages, MessageSquare, Moon, Palette, Search, Settings, Sun, Users} from 'lucide-react'
import {Dialog, DialogContent, DialogHeader, DialogTitle} from '@/components/ui/dialog'
import {Input} from '@/components/ui/input'
import {Spinner} from '@/components/ui/spinner'
import {formatConversationPreview, messagesApi, type Contact} from '@/lib/messages-api'
import type {ThemeSystem} from '@/lib/theme-system'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'
import {ContactAvatar} from './message-content'

interface CommandItem {
  id: string
  group: 'contact' | 'action'
  label: string
  sublabel?: string
  contact?: Contact
  icon?: typeof Search
  onSelect: () => void
}

export function CommandPalette({
  open,
  onOpenChange,
  token,
  contacts,
  themeSystem,
  onSelectContact,
  onSwitchView,
  onOpenSettings,
  onOpenPalette,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  token: string
  contacts: Contact[]
  themeSystem: ThemeSystem
  onSelectContact: (contact: Contact) => void
  onSwitchView: (view: 'chats' | 'directory') => void
  onOpenSettings?: () => void
  onOpenPalette: () => void
}) {
  const {isEn, toggleLocale, t} = useI18n()
  const [query, setQuery] = useState('')
  const [remote, setRemote] = useState<Contact[]>([])
  const [searching, setSearching] = useState(false)
  const [activeIndex, setActiveIndex] = useState(0)
  const inputRef = useRef<HTMLInputElement>(null)

  useEffect(() => {
    if (!open) {
      setQuery('')
      setRemote([])
      setActiveIndex(0)
      return
    }
    const timer = window.setTimeout(() => inputRef.current?.focus(), 30)
    return () => window.clearTimeout(timer)
  }, [open])

  useEffect(() => {
    if (!open) return
    const q = query.trim()
    if (!q) {
      setRemote([])
      setSearching(false)
      return
    }
    const controller = new AbortController()
    setSearching(true)
    const timer = window.setTimeout(() => {
      messagesApi
        .contacts(token, q, 'all', 0, controller.signal)
        .then(page => {
          if (!controller.signal.aborted) setRemote(page.contacts)
        })
        .catch(() => undefined)
        .finally(() => {
          if (!controller.signal.aborted) setSearching(false)
        })
    }, 180)
    return () => {
      window.clearTimeout(timer)
      controller.abort()
    }
  }, [open, query, token])

  const items = useMemo<CommandItem[]>(() => {
    const q = query.trim().toLocaleLowerCase()
    const pool = q ? [...remote, ...contacts] : contacts
    const unique = [...new Map(pool.map(c => [c.wxId, c])).values()]
    const matchedContacts = unique
      .filter(c => {
        if (!q) return true
        return (
          (c.name || '').toLocaleLowerCase().includes(q) ||
          (c.nickname || '').toLocaleLowerCase().includes(q) ||
          c.wxId.toLocaleLowerCase().includes(q) ||
          (c.lastBody || '').toLocaleLowerCase().includes(q)
        )
      })
      .slice(0, 8)
      .map<CommandItem>(contact => ({
        id: `contact:${contact.wxId}`,
        group: 'contact',
        label: contact.name || contact.wxId,
        sublabel: formatConversationPreview(contact) || (contact.nickname && contact.nickname !== contact.name ? contact.nickname : contact.wxId),
        contact,
        onSelect: () => {
          onSelectContact(contact)
          onOpenChange(false)
        },
      }))

    const rawActions: CommandItem[] = [
      {
        id: 'action:chats',
        group: 'action',
        label: t('切换到聊天列表', 'Switch to Chats'),
        sublabel: t('查看最近会话', 'View recent conversations'),
        icon: MessageSquare,
        onSelect: () => {
          onSwitchView('chats')
          onOpenChange(false)
        },
      },
      {
        id: 'action:directory',
        group: 'action',
        label: t('切换到通讯录', 'Switch to Directory'),
        sublabel: t('按分类与首字母浏览联系人与群聊', 'Browse contacts and groups by category'),
        icon: Users,
        onSelect: () => {
          onSwitchView('directory')
          onOpenChange(false)
        },
      },
      {
        id: 'action:theme',
        group: 'action',
        label: themeSystem.theme === 'dark' ? t('切换到浅色模式', 'Switch to Light Mode') : t('切换到深色模式', 'Switch to Dark Mode'),
        sublabel: t('明暗主题即时切换', 'Toggle light / dark theme'),
        icon: themeSystem.theme === 'dark' ? Sun : Moon,
        onSelect: () => {
          themeSystem.toggleTheme()
          onOpenChange(false)
        },
      },
      {
        id: 'action:palette',
        group: 'action',
        label: t('切换深色材质与强调色', 'Surface Material & Accent'),
        sublabel: t('5 套 OKLch 深色材质 · 6 套品牌强调色', '5 OKLch dark surfaces · 6 accents'),
        icon: Palette,
        onSelect: () => {
          onOpenChange(false)
          onOpenPalette()
        },
      },
      {
        id: 'action:locale',
        group: 'action',
        label: isEn ? '切换到中文界面 (Chinese)' : 'Switch to English UI',
        sublabel: t('即时切换 WebUI 语言', 'Switch WebUI language immediately'),
        icon: Languages,
        onSelect: () => {
          toggleLocale()
          onOpenChange(false)
        },
      },
      ...(onOpenSettings
        ? [
            {
              id: 'action:settings',
              group: 'action' as const,
              label: t('打开系统与机器人设置', 'Open System & Bot Settings'),
              sublabel: t('运行开关、自动化、MCP 与界面偏好', 'Live toggles, automations, MCP, and appearance'),
              icon: Settings,
              onSelect: () => {
                onOpenSettings()
                onOpenChange(false)
              },
            },
          ]
        : []),
    ]
    const actions = rawActions.filter(
      a => !q || a.label.toLocaleLowerCase().includes(q) || (a.sublabel || '').toLocaleLowerCase().includes(q),
    )

    return [...matchedContacts, ...actions]
  }, [query, remote, contacts, themeSystem, onSelectContact, onSwitchView, onOpenSettings, onOpenPalette, onOpenChange, isEn, toggleLocale, t])

  useEffect(() => {
    setActiveIndex(0)
  }, [query, items.length])

  const contactItems = items.filter(i => i.group === 'contact')
  const actionItems = items.filter(i => i.group === 'action')

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-lg gap-0 overflow-hidden rounded-2xl border-border/80 bg-popover p-0 shadow-xl">
        <DialogHeader className="sr-only">
          <DialogTitle>{t('全局搜索与命令面板', 'Global Search & Command Palette')}</DialogTitle>
        </DialogHeader>
        <div className="flex items-center gap-2.5 border-b border-border/80 px-4 py-3">
          <Search className="size-4 shrink-0 text-muted-foreground" />
          <Input
            ref={inputRef}
            value={query}
            onChange={e => setQuery(e.target.value)}
            onKeyDown={e => {
              if (e.nativeEvent.isComposing || e.keyCode === 229) return
              if (e.key === 'ArrowDown') {
                e.preventDefault()
                setActiveIndex(prev => (items.length ? (prev + 1) % items.length : 0))
              } else if (e.key === 'ArrowUp') {
                e.preventDefault()
                setActiveIndex(prev => (items.length ? (prev + items.length - 1) % items.length : 0))
              } else if (e.key === 'Enter' && items[activeIndex]) {
                e.preventDefault()
                items[activeIndex].onSelect()
              }
            }}
            placeholder={t('搜索联系人、群聊或快捷指令…', 'Search contacts, groups, or actions…')}
            className="h-7 border-0 bg-transparent px-0 text-sm shadow-none focus-visible:ring-0"
          />
          {searching && <Spinner className="size-3.5 shrink-0 text-muted-foreground" />}
          <kbd className="mr-7 hidden shrink-0 rounded-md border border-border/80 bg-muted px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground sm:inline">
            ESC
          </kbd>
        </div>

        <div className="wx-scroll flex max-h-80 flex-col gap-3 overflow-y-auto p-2.5">
          {contactItems.length > 0 && (
            <div className="flex flex-col gap-1">
              <span className="px-2 text-[11px] font-medium text-muted-foreground">{t('联系人与群聊', 'Contacts & Groups')}</span>
              {contactItems.map(item => {
                const idx = items.indexOf(item)
                const active = idx === activeIndex
                return (
                  <button
                    key={item.id}
                    type="button"
                    onMouseEnter={() => setActiveIndex(idx)}
                    onClick={item.onSelect}
                    className={cn(
                      'flex w-full items-center gap-2.5 rounded-xl px-2.5 py-2 text-left transition-colors',
                      active ? 'bg-primary/15 text-foreground ring-1 ring-primary/25' : 'hover:bg-accent/70',
                    )}
                  >
                    {item.contact && (
                      <ContactAvatar
                        token={token}
                        wxId={item.contact.wxId}
                        name={item.contact.name}
                        available={item.contact.hasAvatar}
                        group={item.contact.kind === 'group'}
                        className="size-8 rounded-lg"
                      />
                    )}
                    <span className="flex min-w-0 flex-1 flex-col">
                      <span className="truncate text-sm font-medium">{item.label}</span>
                      {item.sublabel && (
                        <span className="truncate text-xs text-muted-foreground">{item.sublabel}</span>
                      )}
                    </span>
                  </button>
                )
              })}
            </div>
          )}

          {actionItems.length > 0 && (
            <div className="flex flex-col gap-1">
              <span className="px-2 text-[11px] font-medium text-muted-foreground">{t('快捷操作', 'Quick Actions')}</span>
              {actionItems.map(item => {
                const idx = items.indexOf(item)
                const active = idx === activeIndex
                const Icon = item.icon || Search
                return (
                  <button
                    key={item.id}
                    type="button"
                    onMouseEnter={() => setActiveIndex(idx)}
                    onClick={item.onSelect}
                    className={cn(
                      'flex w-full items-center gap-2.5 rounded-xl px-2.5 py-2 text-left transition-colors',
                      active ? 'bg-primary/15 text-foreground ring-1 ring-primary/25' : 'hover:bg-accent/70',
                    )}
                  >
                    <span className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-muted text-muted-foreground">
                      <Icon className="size-4" />
                    </span>
                    <span className="flex min-w-0 flex-1 flex-col">
                      <span className="truncate text-sm font-medium">{item.label}</span>
                      {item.sublabel && (
                        <span className="truncate text-xs text-muted-foreground">{item.sublabel}</span>
                      )}
                    </span>
                  </button>
                )
              })}
            </div>
          )}

          {items.length === 0 && !searching && (
            <div className="flex items-center justify-center py-8 text-xs text-muted-foreground">
              {t('未找到匹配的会话或操作', 'No matching chats or actions')}
            </div>
          )}
        </div>

        <div className="flex items-center justify-between border-t border-border/75 bg-sidebar/50 px-4 py-2 text-[11px] text-muted-foreground">
          <span>{t('↑ ↓ 选择 · Enter 跳转', '↑ ↓ Navigate · Enter Open')}</span>
          <span>⌘K / Ctrl+K</span>
        </div>
      </DialogContent>
    </Dialog>
  )
}
