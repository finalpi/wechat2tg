import {useState} from 'react'
import {Card, CardContent, CardDescription, CardHeader, CardTitle} from '@/components/ui/card'
import {Button} from '@/components/ui/button'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Message, MessageContent, MessageHeader} from '@/components/ui/message'
import {Bubble, BubbleContent} from '@/components/ui/bubble'
import {ContactDirectory} from './contact-directory'
import {directoryCategories, type ChatPreferences} from '@/lib/chat-preferences'
import type {ContactCategory} from '@/lib/messages-api'

export function ChatAppearance({preferences,onChange,error}:{preferences:ChatPreferences;onChange:(value:ChatPreferences)=>void;error:string}) {
  const [category,setCategory] = useState<ContactCategory|null>('person')
  const toggle = (id:ContactCategory)=>onChange({hiddenCategories:preferences.hiddenCategories.includes(id)
    ? preferences.hiddenCategories.filter(value=>value!==id) : [...preferences.hiddenCategories,id]})
  return <Card>
    <CardHeader><CardTitle>聊天界面</CardTitle><CardDescription>直接在预览中点击眼睛，选择显示或隐藏分类。即时生效，保存在当前浏览器；不删除联系人，也不影响消息接收和 Telegram 转发。</CardDescription></CardHeader>
    <CardContent className="flex flex-col gap-4">
      {error && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}
      <div className="grid overflow-hidden rounded-lg border md:grid-cols-[minmax(220px,300px)_1fr]" aria-label="聊天界面预览">
        <div className="border-b p-2 md:border-b-0 md:border-r">
          <p className="px-3 py-2 text-sm font-medium">通讯录 · 点击眼睛调整</p>
          <ContactDirectory category={category} onCategory={setCategory} counts={Object.fromEntries(directoryCategories.map(c=>[c.id,3]))} searching={false} hiddenCategories={preferences.hiddenCategories} onVisibilityChange={toggle}>
            <p className="px-8 py-3 text-sm text-muted-foreground">{directoryCategories.find(c=>c.id===category)?.label}示例</p>
          </ContactDirectory>
        </div>
        <div className="flex min-w-0 flex-col gap-3.5 bg-[var(--wx-canvas)] p-4">
          <p className="text-center text-[11px] text-muted-foreground">微信 4.0 风格气泡预览 · 10:25</p>
          <div className="flex items-start gap-2.5">
            <span className="flex size-9 shrink-0 items-center justify-center rounded-[4px] bg-black/[0.06] text-xs font-medium text-foreground/80 dark:bg-white/[0.1]">林</span>
            <Message data-layout="conversation" data-group-first="true" data-align="start"><MessageContent className="gap-0"><MessageHeader variant="sender">小林</MessageHeader><Bubble variant="received" layout="chat"><BubbleContent layout="conversation">让聊天回归聊天，气泡里只留干净文字。</BubbleContent></Bubble></MessageContent></Message>
          </div>
          <div className="flex flex-row-reverse items-start gap-2.5">
            <span className="flex size-9 shrink-0 items-center justify-center rounded-[4px] bg-[#07C160]/18 text-xs font-semibold text-[#07C160]">我</span>
            <Message align="end" data-layout="conversation" data-group-first="true" data-align="end"><MessageContent className="gap-0"><Bubble variant="sent" layout="chat" align="end"><BubbleContent layout="conversation">回车即发，Shift+Enter 换行，双侧头像也齐了。</BubbleContent></Bubble></MessageContent></Message>
          </div>
          <p className="text-xs text-muted-foreground">隐藏同时作用于聊天列表和通讯录。引用回复、撤回、精确时间在悬停消息时出现在气泡外侧。</p>
        </div>
      </div>
      <Button variant="outline" className="self-start" disabled={!preferences.hiddenCategories.length} onClick={()=>onChange({hiddenCategories:[]})}>显示全部分类</Button>
    </CardContent>
  </Card>
}
