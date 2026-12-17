import {useState} from 'react'
import {Card, CardContent, CardDescription, CardHeader, CardTitle} from '@/components/ui/card'
import {Button} from '@/components/ui/button'
import {Switch} from '@/components/ui/switch'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Message, MessageContent, MessageHeader} from '@/components/ui/message'
import {Bubble, BubbleContent} from '@/components/ui/bubble'
import {ContactDirectory} from './contact-directory'
import {ThemePaletteContent} from './theme-palette'
import {categoryLabel, directoryCategories, type ChatPreferences} from '@/lib/chat-preferences'
import type {ContactCategory} from '@/lib/messages-api'
import type {ThemeSystem} from '@/lib/theme-system'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

export function ChatAppearance({
  preferences,
  onChange,
  error,
  themeSystem,
}: {
  preferences: ChatPreferences
  onChange: (value: ChatPreferences) => void
  error: string
  themeSystem?: ThemeSystem
}) {
  const {locale, setLocale, t} = useI18n()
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
      <Card className="rounded-2xl border-border/80 bg-card/90 shadow-xs">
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
                'flex items-center justify-center rounded-xl border px-3 py-2 text-sm font-medium transition-colors',
                locale === 'zh-CN'
                  ? 'border-primary/40 bg-primary/15 text-primary ring-1 ring-primary/25'
                  : 'border-border/80 bg-background/50 text-foreground hover:bg-accent',
              )}
            >
              中文 (zh-CN)
            </button>
            <button
              type="button"
              onClick={() => setLocale('en-US')}
              className={cn(
                'flex items-center justify-center rounded-xl border px-3 py-2 text-sm font-medium transition-colors',
                locale === 'en-US'
                  ? 'border-primary/40 bg-primary/15 text-primary ring-1 ring-primary/25'
                  : 'border-border/80 bg-background/50 text-foreground hover:bg-accent',
              )}
            >
              English (en-US)
            </button>
          </div>
        </CardContent>
      </Card>
      {themeSystem && (
        <Card className="rounded-2xl border-border/80 bg-card/90 shadow-xs">
          <CardHeader>
            <CardTitle>{t('OKLch 主题材质与强调色', 'OKLch Surfaces & Accent')}</CardTitle>
            <CardDescription>{t('单色相微染色系统，5 套深色材质与 6 套强调色实时生效并持久化。', 'Monochrome tinted system with 5 dark surfaces and 6 accents, applied live.')}</CardDescription>
          </CardHeader>
          <CardContent>
            <ThemePaletteContent themeSystem={themeSystem} />
          </CardContent>
        </Card>
      )}
      <Card className="rounded-2xl border-border/80 bg-card/90 shadow-xs">
        <CardHeader>
          <CardTitle>{t('通讯录分类与气泡预览', 'Directory Visibility & Bubble Preview')}</CardTitle>
          <CardDescription>{t('点击眼睛图标显示或隐藏对应分类，即时生效。', 'Click the eye icon to show or hide categories immediately.')}</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
          <label
            htmlFor="fold-official-accounts"
            className="flex cursor-pointer items-center justify-between gap-3 rounded-xl border border-border/75 bg-muted/30 px-3.5 py-2.5"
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
          <section className="grid overflow-hidden rounded-2xl border border-border/80 md:grid-cols-[minmax(220px,300px)_1fr]" aria-label={t('聊天界面预览', 'Chat UI Preview')}>
            <div className="border-b border-border/80 bg-sidebar/60 p-2 md:border-b-0 md:border-r">
              <p className="px-3 py-2 text-sm font-medium">{t('通讯录 · 点击眼睛调整', 'Directory · Toggle visibility')}</p>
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
            <div className="chat-stage-ambient flex min-w-0 flex-col gap-3.5 bg-background p-4">
              <div className="flex justify-center">
                <span className="rounded-full border border-border/70 bg-card/80 px-3 py-0.5 text-[11px] tabular-nums text-muted-foreground">
                  {t('今天 10:25', 'Today 10:25')}
                </span>
              </div>
              <div className="flex items-start gap-2.5">
                <span className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-muted text-xs font-medium text-foreground/80 ring-1 ring-border/60">
                  {t('林', 'L')}
                </span>
                <Message data-layout="conversation" data-group-first="true" data-align="start">
                  <MessageContent className="gap-0">
                    <MessageHeader variant="sender">{t('小林', 'Lin')}</MessageHeader>
                    <Bubble variant="received" layout="chat">
                      <BubbleContent layout="conversation">{t('克制、低刺眼的 OKLch 气泡质感，长聊不累眼。', 'Restrained, low-glare OKLch bubbles designed for comfortable reading.')}</BubbleContent>
                    </Bubble>
                  </MessageContent>
                </Message>
              </div>
              <div className="flex flex-row-reverse items-start gap-2.5">
                <span className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-primary/15 text-xs font-semibold text-primary ring-1 ring-primary/25">
                  {t('我', 'Me')}
                </span>
                <Message align="end" data-layout="conversation" data-group-first="true" data-align="end">
                  <MessageContent className="gap-0">
                    <Bubble variant="sent" layout="chat" align="end">
                      <BubbleContent layout="conversation">{t('按 ⌘K 随时模糊搜索联系人、切换材质或直达设置。', 'Press ⌘K anytime to search contacts, switch themes, or jump to settings.')}</BubbleContent>
                    </Bubble>
                  </MessageContent>
                </Message>
              </div>
              <p className="text-xs text-muted-foreground">
                {t('隐藏同时作用于聊天列表和通讯录。引用回复、撤回、精确时间在悬停消息时出现在气泡外侧。', 'Hidden categories apply to both Chats and Directory. Hover messages for reply, recall, and exact timestamps.')}
              </p>
            </div>
          </section>
          <Button
            variant="outline"
            className="self-start rounded-xl"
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
