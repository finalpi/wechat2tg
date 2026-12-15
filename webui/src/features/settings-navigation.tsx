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

const categories = [
  {id: 'messages', label: '消息与界面', pages: ['chat-appearance', 'runtime', 'forward', 'templates']},
  {id: 'connection', label: '账号与网络', pages: ['connection', 'proxy']},
  {id: 'extensions', label: 'AI 与扩展', pages: ['ai', 'automation', 'mcp']},
  {id: 'system', label: '系统', pages: ['advanced']},
]

const localPages: Group[] = [
  {id: 'chat-appearance', label: '外观与界面', caption: '主题配色与通讯录分类', icon: 'palette'},
  {id: 'automation', label: '群消息自动化', caption: '自动接龙与关键词回复', icon: 'workflow'},
  {id: 'mcp', label: 'MCP 接入', caption: '供外部 AI 调用微信', icon: 'puzzle'},
]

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

export function groupSettingsPages(groups: Group[]) {
  const pagesById = new Map([...groups, ...localPages].map(page => [page.id, page]))
  return categories
    .map(({pages, ...category}) => ({
      ...category,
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
  return (
    <nav aria-label="设置导航" className="flex flex-col gap-4">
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
  const allPages = groups.flatMap(g => g.pages)
  if (!allPages.length) return null
  return (
    <nav aria-label="移动端设置导航" className="mb-3 md:hidden">
      <Select value={active} onValueChange={onSelect}>
        <SelectTrigger aria-label="选择设置项" className="h-10 w-full rounded-xl bg-card/85">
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
