import {useState} from 'react'
import {Card, CardContent, CardDescription, CardHeader, CardTitle} from '@/components/ui/card'
import {Button} from '@/components/ui/button'
import {Switch} from '@/components/ui/switch'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Message, MessageContent} from '@/components/ui/message'
import {Bubble, BubbleContent} from '@/components/ui/bubble'
import {ContactDirectory} from './contact-directory'
import {ThemePaletteContent} from './theme-palette'
import {categoryLabel, directoryCategories, type ChatPreferences} from '@/lib/chat-preferences'
import type {ContactCategory} from '@/lib/messages-api'
import type {ThemeSystem} from '@/lib/theme-system'
import {useMotionEnabled} from '@/lib/motion'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

export function ChatAppearance({
  preferences,
  onChange,
  error,
  themeSystem,
  onOpenVisualEditor,
}: {
  preferences: ChatPreferences
  onChange: (value: ChatPreferences) => void
  error: string
  themeSystem?: ThemeSystem
  onOpenVisualEditor?: () => void
}) {
  const {locale, setLocale, t} = useI18n()
  const [motionEnabled, setMotionEnabled] = useMotionEnabled()
  const [category, setCategory] = useState<ContactCategory | null>('person')
  const toggle = (id: ContactCategory) =>
    onChange({
      ...preferences,
      hiddenCategories: preferences.hiddenCategories.includes(id)
        ? preferences.hiddenCategories.filter(value => value !== id)
        : [...preferences.hiddenCategories, id],
    })

  return (
    <div className="flex flex-col gap-4">
      <Card className="rounded-[10px] border-border bg-card shadow-none">
        <CardHeader>
          <CardTitle>{t('界面语言', 'Interface Language')}</CardTitle>
          <CardDescription>{t('切换 WebUI 控制台显示语言，即时生效并自动保存。', 'Switch the WebUI display language immediately and persist locally.')}</CardDescription>
        </CardHeader>
        <CardContent>
          <div className="grid grid-cols-2 gap-2">
            <button
              type="button"
              onClick={() => setLocale('zh-CN')}
              className={cn(
                'flex items-center justify-center rounded-[6px] border px-3 py-2 text-sm font-medium transition-colors',
                locale === 'zh-CN'
                  ? 'border-primary/45 bg-primary/12 text-primary'
                  : 'border-border bg-background text-foreground hover:bg-accent',
              )}
            >
              中文 (zh-CN)
            </button>
            <button
              type="button"
              onClick={() => setLocale('en-US')}
              className={cn(
                'flex items-center justify-center rounded-[6px] border px-3 py-2 text-sm font-medium transition-colors',
                locale === 'en-US'
                  ? 'border-primary/45 bg-primary/12 text-primary'
                  : 'border-border bg-background text-foreground hover:bg-accent',
              )}
            >
              English (en-US)
            </button>
          </div>
        </CardContent>
      </Card>
      <Card className="rounded-[10px] border-border bg-card shadow-none">
        <CardHeader className="pb-3">
          <CardTitle>{t('界面动画', 'Interface Motion')}</CardTitle>
          <CardDescription>{t('图片放大预览、弹窗、右键菜单、抽屉与消息流遵循「从哪里来、回哪里去」的克制空间过渡。', 'Restrained spatial transitions for image previews, dialogs, menus, drawers, and messages.')}</CardDescription>
        </CardHeader>
        <CardContent>
          <label
            htmlFor="toggle-interface-motion"
            className="flex cursor-pointer items-center justify-between gap-3 rounded-[6px] border border-border bg-sidebar px-3.5 py-2.5"
          >
            <div className="min-w-0">
              <p className="text-sm font-medium text-foreground">{t('启用界面动画', 'Enable Interface Animations')}</p>
              <p className="text-xs text-muted-foreground">
                {t('关闭后所有动效与过渡立即归零，切换零延迟。', 'Turn off for instant transitions with zero animation delay.')}
              </p>
            </div>
            <Switch
              id="toggle-interface-motion"
              checked={motionEnabled}
              onCheckedChange={setMotionEnabled}
            />
          </label>
        </CardContent>
      </Card>
      {themeSystem && (
        <Card className="rounded-[10px] border-border bg-card shadow-none">
          <CardHeader className="flex flex-row flex-wrap items-start justify-between gap-2">
            <div className="flex flex-col gap-1">
              <CardTitle>{t('主题与外观', 'Theme & Appearance')}</CardTitle>
              <CardDescription>{t('切换内置主题、让 AI 生成主题，或进入聊天界面直接点选调整。', 'Switch themes, create with AI, or enter live click-to-edit mode on the chat screen.')}</CardDescription>
            </div>
            {onOpenVisualEditor && (
              <Button type="button" size="sm" variant="secondary" className="h-8 shrink-0 rounded-[8px] px-3 text-xs" onClick={onOpenVisualEditor}>
                {t('进入界面直改', 'Live Visual Edit')}
              </Button>
            )}
          </CardHeader>
          <CardContent>
            <ThemePaletteContent themeSystem={themeSystem} />
          </CardContent>
        </Card>
      )}
      <Card className="rounded-[10px] border-border bg-card shadow-none">
        <CardHeader>
          <CardTitle>{t('通讯录分类与消息流预览', 'Directory Visibility & Stream Preview')}</CardTitle>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
          <label
            htmlFor="fold-official-accounts"
            className="flex cursor-pointer items-center justify-between gap-3 rounded-[6px] border border-border bg-sidebar px-3.5 py-2.5"
          >
            <div className="min-w-0">
              <p className="text-sm font-medium text-foreground">{t('归档折叠公众号与服务号', 'Archive Official & Service Accounts')}</p>
              <p className="text-xs text-muted-foreground">
                {t('像 Telegram 归档对话一样置顶收纳公众号与服务号，点击进入独立列表，不打断好友和群聊；搜索时仍直接展示。', 'Pin official and service accounts into a Telegram-style archive bar at the top of the chat list; search still shows direct matches.')}
              </p>
            </div>
            <Switch
              id="fold-official-accounts"
              checked={preferences.foldOfficialAccounts}
              onCheckedChange={checked => onChange({...preferences, foldOfficialAccounts: checked})}
            />
          </label>
          <section className="grid overflow-hidden rounded-[10px] border border-border md:grid-cols-[minmax(220px,300px)_1fr]" aria-label={t('聊天界面预览', 'Chat UI Preview')}>
            <div className="border-b border-border bg-sidebar p-2 md:border-b-0 md:border-r">
              <ContactDirectory
                category={category}
                onCategory={setCategory}
                counts={Object.fromEntries(directoryCategories.map(c => [c.id, 3]))}
                searching={false}
                hiddenCategories={preferences.hiddenCategories}
                onVisibilityChange={toggle}
              >
                <p className="px-8 py-3 text-sm text-muted-foreground">
                  {category ? t('{label}示例', '{label} sample', {label: categoryLabel(category)}) : ''}
                </p>
              </ContactDirectory>
            </div>
            <div className="flex min-w-0 flex-col gap-4 bg-background p-4">
              <div className="flex items-center gap-2">
                <span className="rounded-[8px] bg-[var(--cf-ink)] px-3 py-1 text-xs font-bold text-[var(--cf-ink-foreground)]">{t('小林', 'Lin')}</span>
                <span className="flex size-7 items-center justify-center rounded-full border border-border text-xs text-muted-foreground">···</span>
              </div>
              <div className="flex items-start gap-2.5">
                <span className="flex size-8 shrink-0 items-center justify-center rounded-full bg-amber-600 text-xs font-semibold text-white">
                  {t('林', 'L')}
                </span>
                <div className="flex flex-col gap-1">
                  <Message data-layout="conversation" data-group-first="true" data-align="start">
                    <MessageContent className="gap-0">
                      <Bubble variant="received" layout="chat">
                        <BubbleContent layout="conversation">
                          <div className="flex flex-col gap-0.5">
                            <div className="flex items-baseline gap-1.5 text-[11px] leading-4">
                              <span className="text-[12px] font-semibold text-foreground">{t('小林', 'Lin')}</span>
                              <time className="tabular-nums text-muted-foreground">5:22 PM</time>
                            </div>
                            <span>{t('干净的纯白画布搭配暖灰石色无边框消息块。', 'Crisp white canvas with borderless warm-stone message blocks.')}</span>
                          </div>
                        </BubbleContent>
                      </Bubble>
                    </MessageContent>
                  </Message>
                </div>
              </div>
              <div className="flex flex-row-reverse items-start gap-2.5">
                <span className="flex size-8 shrink-0 items-center justify-center rounded-full bg-slate-600 text-xs font-semibold text-white">
                  {t('我', 'Me')}
                </span>
                <Message align="end" data-layout="conversation" data-group-first="true" data-align="end">
                  <MessageContent className="items-end gap-0">
                    <Bubble variant="sent" layout="chat" align="end">
                      <BubbleContent layout="conversation">
                        <div className="flex flex-col gap-0.5">
                          <div className="flex flex-row-reverse items-baseline justify-start gap-1.5 text-[11px] leading-4">
                            <span className="text-[12px] font-semibold text-foreground">{t('我', 'Me')}</span>
                            <time className="tabular-nums text-muted-foreground">5:23 PM</time>
                          </div>
                          <span>{t('按 ⌘K 随时搜索，底部胶囊输入框一键发送。', 'Press ⌘K to search, or type right in the pill composer.')}</span>
                        </div>
                      </BubbleContent>
                    </Bubble>
                  </MessageContent>
                </Message>
              </div>
            </div>
          </section>
          <Button
            variant="outline"
            className="self-start rounded-[6px]"
            disabled={!preferences.hiddenCategories.length}
            onClick={() => onChange({...preferences, hiddenCategories: []})}
          >
            {t('显示全部分类', 'Show all categories')}
          </Button>
        </CardContent>
      </Card>
    </div>
  )
}
