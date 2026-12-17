import {
  Bot,
  MessageSquare,
  Network,
  Palette,
  Puzzle,
  Send,
  Shield,
  SlidersHorizontal,
  Sparkles,
  Type,
  Workflow,
  type LucideIcon,
} from 'lucide-react'
import {Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue} from '@/components/ui/select'
import {cn} from '@/lib/utils'
import type {Group} from '@/lib/api'
import {getLocale, useI18n, type Locale} from '@/lib/i18n'

const categories = [
  {id: 'messages', label: '消息与界面', enLabel: 'Messages & UI', pages: ['chat-appearance', 'runtime', 'forward', 'templates']},
  {id: 'connection', label: '账号与网络', enLabel: 'Account & Network', pages: ['connection', 'proxy']},
  {id: 'extensions', label: 'AI 与扩展', enLabel: 'AI & Extensions', pages: ['ai', 'automation', 'mcp']},
  {id: 'system', label: '系统', enLabel: 'System', pages: ['advanced']},
]

function buildLocalPages(en: boolean): Group[] {
  return [
    {id: 'chat-appearance', label: en ? 'Appearance & UI' : '外观与界面', caption: en ? 'Theme, language & directory' : '主题配色、语言与通讯录分类', icon: 'palette'},
    {id: 'automation', label: en ? 'Automations & Webhooks' : '自动化与 Webhook', caption: en ? 'Scripts, inbound/outbound webhooks' : '脚本函数与外部 Webhook', icon: 'workflow'},
    {id: 'mcp', label: en ? 'MCP Access' : 'MCP 接入', caption: en ? 'External AI access to WeChat' : '供外部 AI 调用微信', icon: 'puzzle'},
  ]
}

const pageIcons: Record<string, LucideIcon> = {
  'chat-appearance': Palette,
  runtime: Bot,
  forward: Send,
  templates: Type,
  connection: Network,
  proxy: Shield,
  ai: Sparkles,
  automation: Workflow,
  mcp: Puzzle,
  advanced: SlidersHorizontal,
}

export function groupSettingsPages(groups: Group[], locale: Locale = getLocale()) {
  const en = locale === 'en-US'
  const pagesById = new Map([...groups, ...buildLocalPages(en)].map(page => [page.id, page]))
  return categories
    .map(({pages, label, enLabel, ...category}) => ({
      ...category,
      label: en ? enLabel : label,
      pages: pages.flatMap(id => {
        const page = pagesById.get(id)
        return page ? [page] : []
      }),
    }))
    .filter(category => category.pages.length > 0)
}

type Category = ReturnType<typeof groupSettingsPages>[number]
type NavigationProps = {categories: Category[]; active: string; onSelect: (page: string) => void}

export function DesktopSettingsNavigation({categories: groups, active, onSelect}: NavigationProps) {
  const {t} = useI18n()
  return (
    <nav aria-label={t('设置导航', 'Settings navigation')} className="flex flex-col gap-4">
      {groups.map(group => (
        <div key={group.id} className="flex flex-col gap-1">
          <span className="px-2.5 pb-0.5 text-[11px] font-medium text-muted-foreground">{group.label}</span>
          {group.pages.map(page => {
            const Icon = pageIcons[page.id] || MessageSquare
            const selected = active === page.id
            return (
              <button
                key={page.id}
                type="button"
                aria-current={selected ? 'page' : undefined}
                onClick={() => onSelect(page.id)}
                className={cn(
                  'flex w-full cursor-pointer select-none items-center gap-2.5 rounded-xl px-2.5 py-2 text-left transition-all duration-150 active:scale-[0.985]',
                  selected
                    ? 'bg-primary/15 text-foreground ring-1 ring-primary/25'
                    : 'text-foreground hover:bg-sidebar-accent/85',
                )}
              >
                <span
                  className={cn(
                    'flex size-8 shrink-0 items-center justify-center rounded-lg transition-colors',
                    selected ? 'bg-primary/18 text-primary' : 'bg-muted/70 text-muted-foreground',
                  )}
                >
                  <Icon className="size-4" />
                </span>
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="truncate text-sm font-medium">{page.label}</span>
                  {page.caption && <span className="truncate text-[11px] text-muted-foreground">{page.caption}</span>}
                </span>
              </button>
            )
          })}
        </div>
      ))}
    </nav>
  )
}

export function MobileSettingsNavigation({categories: groups, active, onSelect}: NavigationProps) {
  const {t} = useI18n()
  const allPages = groups.flatMap(g => g.pages)
  if (!allPages.length) return null
  return (
    <nav aria-label={t('移动端设置导航', 'Mobile settings navigation')} className="mb-3 md:hidden">
      <Select value={active} onValueChange={onSelect}>
        <SelectTrigger aria-label={t('选择设置项', 'Choose settings section')} className="h-10 w-full rounded-xl bg-card/85">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectGroup>
            {allPages.map(page => (
              <SelectItem key={page.id} value={page.id}>
                {page.label}
              </SelectItem>
            ))}
          </SelectGroup>
        </SelectContent>
      </Select>
    </nav>
  )
}
