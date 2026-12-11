import {useState} from 'react'
import {Card, CardContent, CardDescription, CardHeader, CardTitle} from '@/components/ui/card'
import {Button} from '@/components/ui/button'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Message, MessageContent, MessageHeader} from '@/components/ui/message'
import {Bubble, BubbleContent} from '@/components/ui/bubble'
import {ContactDirectory} from './contact-directory'
import {ThemePaletteContent} from './theme-palette'
import {directoryCategories, type ChatPreferences} from '@/lib/chat-preferences'
import type {ContactCategory} from '@/lib/messages-api'
import type {ThemeSystem} from '@/lib/theme-system'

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
  const [category, setCategory] = useState<ContactCategory | null>('person')
  const toggle = (id: ContactCategory) =>
    onChange({
      hiddenCategories: preferences.hiddenCategories.includes(id)
        ? preferences.hiddenCategories.filter(value => value !== id)
        : [...preferences.hiddenCategories, id],
    })

  return (
    <div className="flex flex-col gap-4">
      {themeSystem && (
        <Card className="rounded-2xl border-border/80 bg-card/90 shadow-xs">
          <CardHeader>
            <CardTitle>OKLch 主题材质与强调色</CardTitle>
            <CardDescription>单色相微染色系统，5 套深色材质与 6 套强调色实时生效并持久化。</CardDescription>
          </CardHeader>
          <CardContent>
            <ThemePaletteContent themeSystem={themeSystem} />
          </CardContent>
        </Card>
      )}
      <Card className="rounded-2xl border-border/80 bg-card/90 shadow-xs">
        <CardHeader>
          <CardTitle>会话可见性与气泡预览</CardTitle>
          <CardDescription>直接在预览中点击眼睛，选择显示或隐藏分类。即时生效，保存在当前浏览器；不删除联系人，也不影响消息接收和 Telegram 转发。</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
          <div className="grid overflow-hidden rounded-2xl border border-border/80 md:grid-cols-[minmax(220px,300px)_1fr]" aria-label="聊天界面预览">
            <div className="border-b border-border/80 bg-sidebar/60 p-2 md:border-b-0 md:border-r">
              <p className="px-3 py-2 text-sm font-medium">通讯录 · 点击眼睛调整</p>
              <ContactDirectory
                category={category}
                onCategory={setCategory}
                counts={Object.fromEntries(directoryCategories.map(c => [c.id, 3]))}
                searching={false}
                hiddenCategories={preferences.hiddenCategories}
                onVisibilityChange={toggle}
              >
                <p className="px-8 py-3 text-sm text-muted-foreground">
                  {directoryCategories.find(c => c.id === category)?.label}示例
                </p>
              </ContactDirectory>
            </div>
            <div className="chat-stage-ambient flex min-w-0 flex-col gap-3.5 bg-background p-4">
              <div className="flex justify-center">
                <span className="rounded-full border border-border/70 bg-card/80 px-3 py-0.5 text-[11px] tabular-nums text-muted-foreground">
                  今天 10:25
                </span>
              </div>
              <div className="flex items-start gap-2.5">
                <span className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-muted text-xs font-medium text-foreground/80 ring-1 ring-border/60">
                  林
                </span>
                <Message data-layout="conversation" data-group-first="true" data-align="start">
                  <MessageContent className="gap-0">
                    <MessageHeader variant="sender">小林</MessageHeader>
                    <Bubble variant="received" layout="chat">
                      <BubbleContent layout="conversation">克制、低刺眼的 OKLch 气泡质感，长聊不累眼。</BubbleContent>
                    </Bubble>
                  </MessageContent>
                </Message>
              </div>
              <div className="flex flex-row-reverse items-start gap-2.5">
                <span className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-primary/15 text-xs font-semibold text-primary ring-1 ring-primary/25">
                  我
                </span>
                <Message align="end" data-layout="conversation" data-group-first="true" data-align="end">
                  <MessageContent className="gap-0">
                    <Bubble variant="sent" layout="chat" align="end">
                      <BubbleContent layout="conversation">按 ⌘K 随时模糊搜索联系人、切换材质或直达设置。</BubbleContent>
                    </Bubble>
                  </MessageContent>
                </Message>
              </div>
              <p className="text-xs text-muted-foreground">
                隐藏同时作用于聊天列表和通讯录。引用回复、撤回、精确时间在悬停消息时出现在气泡外侧。
              </p>
            </div>
          </div>
          <Button
            variant="outline"
            className="self-start rounded-xl"
            disabled={!preferences.hiddenCategories.length}
            onClick={() => onChange({hiddenCategories: []})}
          >
            显示全部分类
          </Button>
        </CardContent>
      </Card>
    </div>
  )
}
