import {useState} from 'react'
import {Card, CardContent, CardHeader, CardTitle} from '@/components/ui/card'
import {Badge} from '@/components/ui/badge'
import {Switch} from '@/components/ui/switch'
import {Label} from '@/components/ui/label'
import {Separator} from '@/components/ui/separator'
import {useI18n} from '@/lib/i18n'

const escapeHtml = (value: string) => value.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')

function title(template: string, alias: string, name: string, topic: string, memberName: string): string {
  return String(template || '').replace(/#\[(.*?)\]/g, (match, part: string) => {
    const alias_first = alias || name || topic
    const member_name = memberName || name
    const wechat_name = alias || memberName || name || topic
    const member_tag = member_name && member_name !== alias_first ? member_name : ''
    const values: Record<string, string> = {
      wechat_name,
      member_tag,
      member_name,
      alias_first,
      alias, name, topic,
    }
    for (const key of ['wechat_name', 'member_tag', 'member_name', 'alias_first', 'alias', 'name', 'topic']) {
      if (part.includes(key)) return values[key] ? part.replaceAll(key, () => values[key]) : ''
    }
    return match
  })
}

function message(template: string, identity: string, body: string, memberName: string): string {
  let input = String(template || '')
  if (!identity) input = input.replace(/#\[[^\]]*identity[^\]]*\]#\[br\]/g, '')
  return input.replace(/#\[(.*?)\]/g, (match, part: string) => {
    if (part.includes('member_name')) return memberName ? part.replaceAll('member_name', escapeHtml(memberName)) : ''
    if (part.includes('identity')) return identity ? part.replaceAll('identity', identity) : ''
    if (part.includes('body')) return body ? part.replaceAll('body', body) : ''
    if (part.includes('br')) return part.replaceAll('br', '\n')
    return match
  })
}

type Scenario = 'contact' | 'group' | 'official'

export function TemplatePreview({values}: {values: Record<string, string>}) {
  const {t} = useI18n()
  const [scenario, setScenario] = useState<Scenario>('group')
  const [noAlias, setNoAlias] = useState(false)

  const scenarios: {id: Scenario; label: string}[] = [
    {id: 'contact', label: t('联系人', 'Contact')},
    {id: 'group', label: t('群聊', 'Group')},
    {id: 'official', label: t('公众号', 'Official Account')},
  ]

  const sample = {
    alias: noAlias ? '' : t('小林 · 设计', 'Lin · Design'),
    name: t('林晓', 'Xiao Lin'),
    memberName: noAlias ? '' : t('小林（出行协调）', 'Lin (Trip Lead)'),
    topic: t('周末出行计划', 'Weekend Trip'),
    official: t('每日服务通知', 'Daily Service Notice'),
    body: t('早上好！明天上午 10 点一起出发吧 ☀️', 'Good morning! Let’s meet at 10 AM tomorrow ☀️'),
  }

  const prefixKey = {contact: 'CONTACT_MESSAGE_GROUP', group: 'ROOM_MESSAGE_GROUP', official: 'OFFICIAL_MESSAGE_GROUP'}[scenario]
  const kind = prefixKey.startsWith('ROOM_') ? 'group' : prefixKey.startsWith('OFFICIAL_') ? 'official' : 'contact'
  const alias = kind === 'official' ? '' : sample.alias
  const name = kind === 'official' ? sample.official : sample.name
  const topic = kind === 'group' ? sample.topic : ''
  const memberName = kind === 'group' ? (sample.memberName || sample.name) : name
  const identity = title(values[prefixKey] || '', alias, name, topic, memberName)
  const text = message(values.MESSAGE_DISPLAY || '', identity, sample.body, memberName)
  const preview = text.replace(/<[^>]*>/g, '')

  return (
    <Card>
      <CardHeader className="pb-2">
        <CardTitle className="text-sm">{t('实时预览', 'Live Preview')}</CardTitle>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        <div className="flex flex-wrap gap-1">
          {scenarios.map(item => (
            <Badge key={item.id} variant={item.id === scenario ? 'default' : 'outline'} className="cursor-pointer"
              onClick={() => setScenario(item.id)}>
              {item.label}
            </Badge>
          ))}
        </div>
        <div className="flex items-center gap-2">
          <Switch checked={noAlias} onCheckedChange={setNoAlias} />
          <Label>{t('测试没有备注 / 群昵称的情况', 'Test without remark / group nickname')}</Label>
        </div>
        <Separator />
        <div className="whitespace-pre-wrap rounded-md bg-muted/50 p-3 text-sm">{preview || t('此模板结果为空。', 'This template produces empty output.')}</div>
      </CardContent>
    </Card>
  )
}
