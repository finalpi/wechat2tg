import {Fragment, useMemo, useState} from 'react'
import {
  Check,
  ChevronDown,
  Code2,
  Eye,
  Lock,
  MessageCircle,
  Megaphone,
  RotateCcw,
  Sparkles,
  Users,
} from 'lucide-react'
import {Badge} from '@/components/ui/badge'
import {Button} from '@/components/ui/button'
import {Card, CardContent, CardDescription, CardHeader, CardTitle} from '@/components/ui/card'
import {Collapsible, CollapsibleContent, CollapsibleTrigger} from '@/components/ui/collapsible'
import {Label} from '@/components/ui/label'
import {Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue} from '@/components/ui/select'
import {Switch} from '@/components/ui/switch'
import {Textarea} from '@/components/ui/textarea'
import type {Field} from '@/lib/api'
import {useI18n} from '@/lib/i18n'
import {
  STYLE_PRESETS,
  buildDisplayLayout,
  buildPrefixTemplate,
  detectActivePreset,
  parseDisplayLayout,
  parsePrefixTemplate,
  parseTelegramHtml,
  renderGroupTitle,
  renderIdentityHtml,
  renderMessageHtml,
  type DisplayLayoutMode,
  type PrefixDecoration,
  type PrefixNameMode,
  type TgHtmlNode,
} from '@/lib/message-style'

type Scenario = 'group' | 'contact' | 'official'

function TgHtmlNodes({nodes}: {nodes: TgHtmlNode[]}) {
  return (
    <>
      {nodes.map((node, idx) => {
        if (node.type === 'text') return <Fragment key={idx}>{node.text}</Fragment>
        const inner = <TgHtmlNodes nodes={node.children} />
        switch (node.tag) {
          case 'a':
            return (
              <span key={idx} className="font-medium text-sky-600 dark:text-sky-400">
                {inner}
              </span>
            )
          case 'b':
            return <strong key={idx} className="font-semibold">{inner}</strong>
          case 'i':
            return <em key={idx} className="italic">{inner}</em>
          case 'u':
            return <u key={idx} className="underline">{inner}</u>
          case 's':
            return <s key={idx} className="line-through opacity-75">{inner}</s>
          case 'code':
            return (
              <code key={idx} className="rounded bg-foreground/8 px-1 py-0.5 font-mono text-[12px]">
                {inner}
              </code>
            )
          case 'pre':
            return (
              <pre key={idx} className="my-1 overflow-x-auto rounded-lg bg-foreground/8 p-2 font-mono text-xs">
                {inner}
              </pre>
            )
          case 'blockquote':
            return (
              <blockquote key={idx} className="my-1 border-l-2 border-sky-500/70 pl-2.5 text-muted-foreground">
                {inner}
              </blockquote>
            )
          case 'tg-spoiler':
            return (
              <span key={idx} className="rounded bg-foreground/20 px-1 text-foreground/40 blur-[2px] transition-all hover:bg-transparent hover:text-foreground hover:blur-none">
                {inner}
              </span>
            )
        }
      })}
    </>
  )
}

const DECORATION_OPTIONS: Array<{
  id: PrefixDecoration
  zh: string
  en: string
  sampleClass: string
}> = [
  {id: 'blue', zh: '蓝色高亮', en: 'Blue', sampleClass: 'font-medium text-sky-600 dark:text-sky-400'},
  {id: 'bold', zh: '加粗', en: 'Bold', sampleClass: 'font-semibold text-foreground'},
  {id: 'blue_bold', zh: '蓝色加粗', en: 'Blue Bold', sampleClass: 'font-semibold text-sky-600 dark:text-sky-400'},
  {id: 'code', zh: '等宽标签', en: 'Code', sampleClass: 'font-mono text-[11px]'},
  {id: 'italic', zh: '斜体', en: 'Italic', sampleClass: 'italic'},
  {id: 'plain', zh: '普通', en: 'Plain', sampleClass: ''},
]

const ROOM_TITLE_PRESETS = [
  {value: '#[alias_first]', zh: '备注优先（备注 > 群名）', en: 'Remark first'},
  {value: '#[name]', zh: '仅微信群原名', en: 'Group name only'},
  {value: '#[alias]#[[name]]', zh: '备注[群原名]', en: 'Remark[Name]'},
]

const CONTACT_TITLE_PRESETS = [
  {value: '#[alias]#[[name]]', zh: '备注[微信名]（默认）', en: 'Remark[Nickname] (Default)'},
  {value: '#[alias_first]', zh: '备注优先（备注 > 微信名）', en: 'Remark first'},
  {value: '#[name]', zh: '仅微信名', en: 'Nickname only'},
  {value: '#[alias]#[ - name]', zh: '备注 - 微信名', en: 'Remark - Nickname'},
]

export function MessageStyleEditor({
  fields,
  values,
  onSetValues,
  busy,
  envOverridden,
  canReset,
  onReset,
}: {
  fields: Field[]
  values: Record<string, string>
  onSetValues: (updates: Record<string, string>) => void
  busy: boolean
  envOverridden: string[]
  canReset: boolean
  onReset: () => void
}) {
  const {t} = useI18n()
  const [scenario, setScenario] = useState<Scenario>('group')
  const [noAlias, setNoAlias] = useState(false)
  const [advancedOpen, setAdvancedOpen] = useState(false)

  const lockedSet = useMemo(() => new Set(envOverridden), [envOverridden])
  const isLocked = (key: string) => busy || lockedSet.has(key)

  const activePreset = useMemo(() => detectActivePreset(values), [values])
  const displayMode = useMemo(() => parseDisplayLayout(values.MESSAGE_DISPLAY || ''), [values.MESSAGE_DISPLAY])

  const sample = useMemo(
    () => ({
      contactAlias: noAlias ? '' : t('小林 · 设计', 'Lin · Design'),
      contactName: t('林晓', 'Xiao Lin'),
      groupAlias: noAlias ? '' : t('小林 · 设计', 'Lin · Design'),
      groupMemberName: noAlias ? '' : t('小林（出行协调）', 'Lin (Trip Lead)'),
      groupTopic: t('周末出行计划', 'Weekend Trip'),
      groupTopicAlias: noAlias ? '' : t('周末出游小队', 'Trip Crew'),
      officialName: t('每日服务通知', 'Daily Service Notice'),
      body: t('早上好！明天上午 10 点一起出发吧 ☀️', 'Good morning! Let’s meet at 10 AM tomorrow ☀️'),
      selfBody: t('收到，我准时到！', 'Got it, see you there!'),
      selfName: t('我', 'Me'),
    }),
    [noAlias, t],
  )

  const previewHeaderTitle = useMemo(() => {
    if (scenario === 'group') {
      return renderGroupTitle(values.CREATE_ROOM_NAME || '#[alias_first]', {
        alias: sample.groupTopicAlias,
        name: sample.groupTopic,
      })
    }
    if (scenario === 'contact') {
      return renderGroupTitle(values.CREATE_CONTACT_NAME || '#[alias]#[[name]]', {
        alias: sample.contactAlias,
        name: sample.contactName,
      })
    }
    return sample.officialName
  }, [scenario, values.CREATE_ROOM_NAME, values.CREATE_CONTACT_NAME, sample])

  const previewHtml = useMemo(() => {
    const prefixKey =
      scenario === 'group'
        ? 'ROOM_MESSAGE_GROUP'
        : scenario === 'contact'
          ? 'CONTACT_MESSAGE_GROUP'
          : 'OFFICIAL_MESSAGE_GROUP'
    const prefixTpl = values[prefixKey] ?? ''
    const identity = renderIdentityHtml(prefixTpl, {
      alias: scenario === 'official' ? '' : scenario === 'group' ? sample.groupAlias : sample.contactAlias,
      name: scenario === 'official' ? sample.officialName : sample.contactName,
      topic: scenario === 'group' ? sample.groupTopic : '',
      memberName: scenario === 'group' ? sample.groupMemberName || sample.contactName : sample.contactName,
    })
    return renderMessageHtml(
      values.MESSAGE_DISPLAY || '#[identity]#[br]#[body]',
      identity,
      sample.body,
      scenario === 'group' ? sample.groupMemberName || sample.contactName : sample.contactName,
    )
  }, [scenario, values, sample])

  const previewNodes = useMemo(() => parseTelegramHtml(previewHtml), [previewHtml])

  const contactSelfFallbackHtml = useMemo(() => {
    const selfIdentity = `<a href="https://wx.invalid">${sample.selfName}</a>`
    return renderMessageHtml(
      values.MESSAGE_DISPLAY || '#[identity]#[br]#[body]',
      selfIdentity,
      sample.selfBody,
      sample.selfName,
    )
  }, [values.MESSAGE_DISPLAY, sample])

  const contactSelfFallbackNodes = useMemo(
    () => parseTelegramHtml(contactSelfFallbackHtml),
    [contactSelfFallbackHtml],
  )

  const roomTitlePreview = useMemo(
    () =>
      renderGroupTitle(values.CREATE_ROOM_NAME || '#[alias_first]', {
        alias: sample.groupTopicAlias,
        name: sample.groupTopic,
      }),
    [values.CREATE_ROOM_NAME, sample],
  )

  const contactTitlePreview = useMemo(
    () =>
      renderGroupTitle(values.CREATE_CONTACT_NAME || '#[alias]#[[name]]', {
        alias: sample.contactAlias,
        name: sample.contactName,
      }),
    [values.CREATE_CONTACT_NAME, sample],
  )

  const applyPreset = (presetId: (typeof STYLE_PRESETS)[number]['id']) => {
    const preset = STYLE_PRESETS.find(p => p.id === presetId)
    if (!preset) return
    const updates: Record<string, string> = {}
    for (const [k, v] of Object.entries(preset.values)) {
      if (!lockedSet.has(k)) updates[k] = v
    }
    if (Object.keys(updates).length > 0) onSetValues(updates)
  }

  const prefixRows: Array<{
    key: 'CONTACT_MESSAGE_GROUP' | 'ROOM_MESSAGE_GROUP' | 'OFFICIAL_MESSAGE_GROUP'
    scene: Scenario
    label: string
    hint: string
    nameOptions: Array<{value: PrefixNameMode; label: string}>
  }> = [
    {
      key: 'ROOM_MESSAGE_GROUP',
      scene: 'group',
      label: t('群聊消息前缀', 'Group Chat Prefix'),
      hint: t('群里多人发言时用来区分是谁说的', 'Identifies who spoke in a multi-member group'),
      nameOptions: [
        {value: 'wechat_name', label: t('微信智能显示（备注 > 群昵称 > 微信名）', 'Smart WeChat Name (Remark > Group Nick > Nick)')},
        {value: 'alias_first', label: t('备注优先（备注 > 微信名）', 'Remark First (Remark > Nickname)')},
        {value: 'alias_with_member_tag', label: t('备注 + 群昵称角标', 'Remark + Group Nickname Tag')},
        {value: 'member_name', label: t('仅群内昵称', 'Group Nickname Only')},
        {value: 'name', label: t('仅微信原名', 'WeChat Nickname Only')},
        {value: 'hidden', label: t('隐藏前缀（不显示名称）', 'Hide Prefix')},
      ],
    },
    {
      key: 'CONTACT_MESSAGE_GROUP',
      scene: 'contact',
      label: t('私聊消息前缀', 'Direct Chat Prefix'),
      hint: t('1 对 1 专属群里建议隐藏对方前缀，更简洁', 'Usually hidden in 1-on-1 chats for a cleaner look'),
      nameOptions: [
        {value: 'hidden', label: t('隐藏前缀（推荐，仅区分「我」）', 'Hide Prefix (Recommended)')},
        {value: 'alias_first', label: t('备注优先（备注 > 微信名）', 'Remark First (Remark > Nickname)')},
        {value: 'wechat_name', label: t('微信智能显示', 'Smart WeChat Name')},
        {value: 'name', label: t('仅微信原名', 'WeChat Nickname Only')},
      ],
    },
    {
      key: 'OFFICIAL_MESSAGE_GROUP',
      scene: 'official',
      label: t('公众号消息前缀', 'Official Account Prefix'),
      hint: t('公众号推送或服务通知顶部显示的来源名称', 'Header shown above Official Account messages'),
      nameOptions: [
        {value: 'name', label: t('公众号名称（默认）', 'Account Name (Default)')},
        {value: 'hidden', label: t('隐藏前缀', 'Hide Prefix')},
      ],
    },
  ]

  const fieldChips = (key: string): Array<{label: string; insert: string}> => {
    if (key === 'MESSAGE_DISPLAY') {
      return [
        {label: t('前缀 #[identity]', 'Prefix #[identity]'), insert: '#[identity]'},
        {label: t('换行 #[br]', 'Newline #[br]'), insert: '#[br]'},
        {label: t('正文 #[body]', 'Body #[body]'), insert: '#[body]'},
      ]
    }
    if (key === 'CREATE_ROOM_NAME' || key === 'CREATE_CONTACT_NAME') {
      return [
        {label: t('备注优先 #[alias_first]', 'Remark first #[alias_first]'), insert: '#[alias_first]'},
        {label: t('备注 #[alias]', 'Remark #[alias]'), insert: '#[alias]'},
        {label: t('原名 #[name]', 'Name #[name]'), insert: '#[name]'},
        {label: t('括弧原名 #[[name]]', '[Name] #[[name]]'), insert: '#[[name]]'},
      ]
    }
    return [
      {label: t('智能名 #[wechat_name]', 'Smart #[wechat_name]'), insert: '#[wechat_name]'},
      {label: t('备注优先 #[alias_first]', 'Remark #[alias_first]'), insert: '#[alias_first]'},
      {label: t('原名 #[name]', 'Name #[name]'), insert: '#[name]'},
      {label: t('群昵称 #[member_name]', 'Group nick #[member_name]'), insert: '#[member_name]'},
      {label: t('群昵称角标', 'Group tag'), insert: '#[ · <code>member_tag</code>]'},
    ]
  }

  return (
    <Card className="rounded-2xl border-border/80 bg-card/90 shadow-xs">
      <CardHeader className="flex flex-row flex-wrap items-start justify-between gap-2 pb-4">
        <div>
          <CardTitle className="text-base">{t('消息样式', 'Message Style')}</CardTitle>
          <CardDescription className="mt-1">
            {t(
              '选择喜欢的 Telegram 消息外观，上方实时查看效果，保存后立即生效。',
              'Pick how WeChat messages look in Telegram with live WYSIWYG preview—applies immediately after saving.',
            )}
          </CardDescription>
        </div>
        <Button variant="outline" size="sm" className="rounded-xl" disabled={busy || !canReset} onClick={onReset}>
          <RotateCcw data-icon="inline-start" className="size-3.5" />
          {t('还原默认', 'Reset defaults')}
        </Button>
      </CardHeader>

      <CardContent className="flex flex-col gap-6">
        {/* 1. Prominent Live Telegram WYSIWYG Preview */}
        <section className="flex flex-col gap-3 rounded-2xl border border-border/80 bg-muted/25 p-3.5 sm:p-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-1.5">
              <Eye className="size-4 text-primary" />
              <span className="text-sm font-semibold">{t('Telegram 实时预览', 'Live Telegram Preview')}</span>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <div className="inline-flex rounded-xl border border-border/75 bg-background/80 p-0.5 text-xs">
                {([
                  ['group', t('群聊', 'Group'), Users],
                  ['contact', t('私聊', 'Direct'), MessageCircle],
                  ['official', t('公众号', 'Official'), Megaphone],
                ] as const).map(([id, label, Icon]) => (
                  <button
                    key={id}
                    type="button"
                    onClick={() => setScenario(id)}
                    className={`flex cursor-pointer items-center gap-1 rounded-lg px-2.5 py-1 transition-colors ${
                      scenario === id
                        ? 'bg-primary font-medium text-primary-foreground shadow-2xs'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <Icon className="size-3.5" />
                    {label}
                  </button>
                ))}
              </div>
              <label className="flex cursor-pointer items-center gap-1.5 text-xs text-muted-foreground">
                <Switch checked={noAlias} onCheckedChange={setNoAlias} />
                <span>{t('模拟无备注', 'No remark')}</span>
              </label>
            </div>
          </div>

          {/* Simulated Telegram Chat Frame */}
          <div className="overflow-hidden rounded-2xl border border-border/80 bg-background shadow-2xs">
            {/* Simulated TG Top Header */}
            <div className="flex items-center justify-between gap-2 border-b border-border/70 bg-card/90 px-3.5 py-2.5">
              <div className="flex min-w-0 items-center gap-2.5">
                <div
                  className={`flex size-8 shrink-0 items-center justify-center rounded-full text-xs font-semibold text-white ${
                    scenario === 'group'
                      ? 'bg-emerald-500'
                      : scenario === 'contact'
                        ? 'bg-sky-500'
                        : 'bg-amber-500'
                  }`}
                >
                  {scenario === 'group' ? <Users className="size-4" /> : scenario === 'contact' ? <MessageCircle className="size-4" /> : <Megaphone className="size-4" />}
                </div>
                <div className="min-w-0">
                  <div className="truncate text-sm font-semibold leading-tight">{previewHeaderTitle}</div>
                  <div className="text-[11px] text-muted-foreground">
                    {scenario === 'group'
                      ? t('Telegram 群名称预览 · 微信群', 'TG Group Title Preview · WeChat Group')
                      : scenario === 'contact'
                        ? t('Telegram 群名称预览 · 联系人私聊', 'TG Group Title Preview · Direct Contact')
                        : t('公众号推送预览', 'Official Account Preview')}
                  </div>
                </div>
              </div>
              <Badge variant="outline" className="shrink-0 text-[10px]">Telegram</Badge>
            </div>

            {/* Simulated TG Chat Canvas */}
            <div className="flex flex-col gap-2.5 bg-muted/35 p-3.5">
              {/* Peer / Incoming Bubble */}
              <div className="max-w-[92%] self-start rounded-2xl rounded-tl-md border border-border/65 bg-card px-3.5 py-2.5 shadow-2xs sm:max-w-[82%]">
                <div className="mb-0.5 text-[11px] font-semibold text-emerald-600 dark:text-emerald-400">
                  WeChat
                </div>
                <div className="whitespace-pre-wrap break-words text-[13.5px] leading-relaxed text-foreground">
                  {previewHtml.trim() ? (
                    <TgHtmlNodes nodes={previewNodes} />
                  ) : (
                    <span className="italic text-muted-foreground">
                      {t('当前模板输出为空', 'Current template renders empty')}
                    </span>
                  )}
                </div>
                <div className="mt-1 text-right text-[10px] tabular-nums text-muted-foreground/75">
                  09:42
                </div>
              </div>

              {/* Extra clarity for Private Chat default (empty CONTACT_MESSAGE_GROUP) */}
              {scenario === 'contact' && !(values.CONTACT_MESSAGE_GROUP || '').trim() && (
                <>
                  <div className="max-w-[92%] self-start rounded-2xl rounded-tl-md border border-border/65 bg-card px-3.5 py-2.5 shadow-2xs sm:max-w-[82%]">
                    <div className="mb-0.5 text-[11px] font-semibold text-emerald-600 dark:text-emerald-400">
                      WeChat
                    </div>
                    <div className="whitespace-pre-wrap break-words text-[13.5px] leading-relaxed text-foreground">
                      <TgHtmlNodes nodes={contactSelfFallbackNodes} />
                    </div>
                    <div className="mt-1 text-right text-[10px] tabular-nums text-muted-foreground/75">
                      09:43
                    </div>
                  </div>
                  <p className="text-[11px] text-muted-foreground">
                    {t(
                      '提示：私聊留空前缀时，对方消息自动精简不重复显示名字；你从微信端发送并同步过来的消息会自动带「我」标签加以区分。',
                      'Tip: With Direct Chat prefix hidden, peer messages stay clean while your own WeChat-synced messages automatically show a "Me" header.',
                    )}
                  </p>
                </>
              )}
            </div>
          </div>
        </section>

        {/* 2. 1-Click Foolproof Style Presets */}
        <section className="flex flex-col gap-2.5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-1.5">
              <Sparkles className="size-4 text-primary" />
              <h3 className="text-sm font-semibold">{t('一键选择风格预设', 'Quick Style Presets')}</h3>
            </div>
            {!activePreset && (
              <Badge variant="outline" className="text-[11px]">
                {t('当前为自定义样式', 'Custom Style')}
              </Badge>
            )}
          </div>
          <div className="grid gap-2.5 sm:grid-cols-2">
            {STYLE_PRESETS.map(preset => {
              const selected = activePreset === preset.id
              return (
                <button
                  key={preset.id}
                  type="button"
                  disabled={busy}
                  onClick={() => applyPreset(preset.id)}
                  className={`flex cursor-pointer flex-col gap-1 rounded-xl border p-3 text-left transition-all active:scale-[0.99] disabled:opacity-50 ${
                    selected
                      ? 'border-primary bg-primary/8 shadow-2xs ring-1 ring-primary/30'
                      : 'border-border/75 bg-background/60 hover:border-primary/40 hover:bg-accent/40'
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-xs font-semibold text-foreground">
                      {t(preset.zhTitle, preset.enTitle)}
                    </span>
                    {selected && (
                      <span className="flex size-4 shrink-0 items-center justify-center rounded-full bg-primary text-primary-foreground">
                        <Check className="size-2.5" />
                      </span>
                    )}
                  </div>
                  <p className="text-[11px] leading-relaxed text-muted-foreground">
                    {t(preset.zhDesc, preset.enDesc)}
                  </p>
                </button>
              )
            })}
          </div>
        </section>

        {/* 3. Visual Controls (Layout & Sender Prefixes) */}
        <section className="flex flex-col gap-3.5">
          <h3 className="text-sm font-semibold">{t('单项微调（无需手写代码）', 'Fine-Tune Layout & Sender Names')}</h3>

          {/* Message Body Layout */}
          <div className="flex flex-col gap-2 rounded-xl border border-border/75 bg-background/55 p-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <div className="flex items-center gap-1.5 text-xs font-semibold">
                  <span>{t('名称与正文排版', 'Name & Body Layout')}</span>
                  {lockedSet.has('MESSAGE_DISPLAY') && (
                    <Badge variant="outline" className="h-4 gap-1 px-1.5 text-[10px]">
                      <Lock className="size-2.5" /> {t('环境变量锁定', 'Env locked')}
                    </Badge>
                  )}
                  {displayMode === 'custom' && (
                    <Badge variant="secondary" className="h-4 px-1.5 text-[10px]">
                      {t('自定义模板', 'Custom')}
                    </Badge>
                  )}
                </div>
                <p className="text-[11px] text-muted-foreground">
                  {t('控制发送者名称与消息内容之间是换行还是同行显示', 'Choose whether the sender name sits on its own line or inline with the body')}
                </p>
              </div>
            </div>
            <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-4">
              {([
                ['newline', t('名称换行 + 正文', 'Name ↵ Body')],
                ['colon', t('名称: 正文', 'Name: Body')],
                ['space', t('名称 正文', 'Name Body')],
                ['body_only', t('仅显示正文', 'Body Only')],
              ] as Array<[DisplayLayoutMode, string]>).map(([mode, label]) => (
                <button
                  key={mode}
                  type="button"
                  disabled={isLocked('MESSAGE_DISPLAY')}
                  onClick={() => onSetValues({MESSAGE_DISPLAY: buildDisplayLayout(mode)})}
                  className={`cursor-pointer rounded-lg border px-2.5 py-2 text-xs transition-colors disabled:opacity-50 ${
                    displayMode === mode
                      ? 'border-primary bg-primary/10 font-medium text-primary'
                      : 'border-border/70 bg-background text-muted-foreground hover:border-border hover:text-foreground'
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          {/* Sender Prefix Controls (Group / Contact / Official) */}
          <div className="flex flex-col gap-2.5">
            {prefixRows.map(row => {
              const rawVal = values[row.key] ?? ''
              const parsed = parsePrefixTemplate(rawVal)
              const locked = isLocked(row.key)
              const activeScene = scenario === row.scene
              const showDecoration = parsed.mode !== 'hidden' && parsed.mode !== 'custom'

              return (
                <div
                  key={row.key}
                  onClick={() => setScenario(row.scene)}
                  className={`flex flex-col gap-2.5 rounded-xl border p-3 transition-colors ${
                    activeScene
                      ? 'border-primary/45 bg-primary/[0.03]'
                      : 'border-border/75 bg-background/55 hover:border-border'
                  }`}
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <div className="flex items-center gap-1.5 text-xs font-semibold">
                        <span>{row.label}</span>
                        {activeScene && (
                          <Badge variant="secondary" className="h-4 px-1.5 text-[10px]">
                            {t('预览中', 'Previewing')}
                          </Badge>
                        )}
                        {lockedSet.has(row.key) && (
                          <Badge variant="outline" className="h-4 gap-1 px-1.5 text-[10px]">
                            <Lock className="size-2.5" /> {t('环境变量锁定', 'Env locked')}
                          </Badge>
                        )}
                      </div>
                      <p className="text-[11px] text-muted-foreground">{row.hint}</p>
                    </div>
                  </div>

                  <div className="grid gap-2.5 sm:grid-cols-2">
                    <div className="flex flex-col gap-1">
                      <Label className="text-[11px] text-muted-foreground">{t('显示内容', 'Display Name')}</Label>
                      <Select
                        disabled={locked}
                        value={parsed.mode}
                        onValueChange={next => {
                          setScenario(row.scene)
                          const nextMode = next as PrefixNameMode
                          if (nextMode === 'custom') {
                            setAdvancedOpen(true)
                            return
                          }
                          onSetValues({[row.key]: buildPrefixTemplate(nextMode, parsed.decoration)})
                        }}
                      >
                        <SelectTrigger className="h-8 text-xs">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          <SelectGroup>
                            {row.nameOptions.map(opt => (
                              <SelectItem key={opt.value} value={opt.value}>
                                {opt.label}
                              </SelectItem>
                            ))}
                            {parsed.mode === 'custom' && (
                              <SelectItem value="custom">
                                {t('自定义模板（在下方高级源码修改）', 'Custom Template (Edit in Advanced)')}
                              </SelectItem>
                            )}
                          </SelectGroup>
                        </SelectContent>
                      </Select>
                    </div>

                    {showDecoration && (
                      <div className="flex flex-col gap-1">
                        <Label className="text-[11px] text-muted-foreground">{t('名字外观', 'Text Style')}</Label>
                        <div className="flex flex-wrap gap-1">
                          {DECORATION_OPTIONS.map(opt => (
                            <button
                              key={opt.id}
                              type="button"
                              disabled={locked}
                              onClick={e => {
                                e.stopPropagation()
                                setScenario(row.scene)
                                onSetValues({[row.key]: buildPrefixTemplate(parsed.mode, opt.id)})
                              }}
                              className={`cursor-pointer rounded-lg border px-2 py-1 text-[11px] transition-colors disabled:opacity-50 ${
                                parsed.decoration === opt.id
                                  ? 'border-primary bg-primary/10 ring-1 ring-primary/25'
                                  : 'border-border/70 bg-background hover:border-border'
                              }`}
                            >
                              <span className={opt.sampleClass}>{t(opt.zh, opt.en)}</span>
                            </button>
                          ))}
                        </div>
                      </div>
                    )}
                  </div>
                </div>
              )
            })}
          </div>
        </section>

        {/* 4. Telegram Group Naming */}
        <section className="flex flex-col gap-2.5">
          <div>
            <h3 className="text-sm font-semibold">{t('新建 Telegram 群名称格式', 'New Telegram Group Title Format')}</h3>
            <p className="text-[11px] text-muted-foreground">
              {t('仅在首次创建对应的 Telegram 群聊时使用，不会改动已存在的群名。', 'Used when creating new Telegram groups; existing group titles are unaffected.')}
            </p>
          </div>
          <div className="grid gap-3 sm:grid-cols-2">
            {/* Room title */}
            <div
              onClick={() => setScenario('group')}
              className="flex flex-col gap-2 rounded-xl border border-border/75 bg-background/55 p-3"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-semibold">{t('微信群对应的 TG 群名', 'WeChat Group Title')}</span>
                <Badge variant="secondary" className="max-w-36 truncate text-[10px]">
                  {roomTitlePreview}
                </Badge>
              </div>
              <div className="flex flex-wrap gap-1.5">
                {ROOM_TITLE_PRESETS.map(p => {
                  const active = (values.CREATE_ROOM_NAME || '').trim() === p.value
                  return (
                    <button
                      key={p.value}
                      type="button"
                      disabled={isLocked('CREATE_ROOM_NAME')}
                      onClick={e => {
                        e.stopPropagation()
                        setScenario('group')
                        onSetValues({CREATE_ROOM_NAME: p.value})
                      }}
                      className={`cursor-pointer rounded-lg border px-2 py-1 text-[11px] transition-colors disabled:opacity-50 ${
                        active
                          ? 'border-primary bg-primary/10 font-medium text-primary'
                          : 'border-border/70 bg-background text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      {t(p.zh, p.en)}
                    </button>
                  )
                })}
              </div>
            </div>

            {/* Contact title */}
            <div
              onClick={() => setScenario('contact')}
              className="flex flex-col gap-2 rounded-xl border border-border/75 bg-background/55 p-3"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-semibold">{t('联系人对应的 TG 群名', 'Direct Contact Group Title')}</span>
                <Badge variant="secondary" className="max-w-36 truncate text-[10px]">
                  {contactTitlePreview}
                </Badge>
              </div>
              <div className="flex flex-wrap gap-1.5">
                {CONTACT_TITLE_PRESETS.map(p => {
                  const active = (values.CREATE_CONTACT_NAME || '').trim() === p.value
                  return (
                    <button
                      key={p.value}
                      type="button"
                      disabled={isLocked('CREATE_CONTACT_NAME')}
                      onClick={e => {
                        e.stopPropagation()
                        setScenario('contact')
                        onSetValues({CREATE_CONTACT_NAME: p.value})
                      }}
                      className={`cursor-pointer rounded-lg border px-2 py-1 text-[11px] transition-colors disabled:opacity-50 ${
                        active
                          ? 'border-primary bg-primary/10 font-medium text-primary'
                          : 'border-border/70 bg-background text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      {t(p.zh, p.en)}
                    </button>
                  )
                })}
              </div>
            </div>
          </div>
        </section>

        {/* 5. Collapsible Advanced Raw Template Editor */}
        <Collapsible open={advancedOpen} onOpenChange={setAdvancedOpen}>
          <CollapsibleTrigger asChild>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-8 self-start rounded-xl px-2.5 text-xs text-muted-foreground hover:text-foreground"
            >
              <Code2 data-icon="inline-start" className="size-3.5" />
              {t('高级自定义：直接编辑 HTML 模板源码', 'Advanced: Edit Raw HTML Templates')}
              <ChevronDown
                data-icon="inline-end"
                className={`size-3.5 transition-transform ${advancedOpen ? 'rotate-180' : ''}`}
              />
            </Button>
          </CollapsibleTrigger>
          <CollapsibleContent className="mt-2.5 flex flex-col gap-3.5 rounded-2xl border border-border/75 bg-muted/20 p-3.5">
            <p className="text-[11px] leading-relaxed text-muted-foreground">
              {t(
                '说明：<a href="https://wx.invalid">...</a> 是 Telegram 蓝色名字高亮技巧（点击不会打开网页），同样支持 <b>粗体</b>、<i>斜体</i>、<code>等宽</code>。点击下方变量标签可快捷插入。',
                'Note: <a href="https://wx.invalid">...</a> renders a Telegram blue highlight (not a real link). Standard tags like <b>, <i>, and <code> are supported. Click any chip below to append a placeholder.',
              )}
            </p>
            {fields.map(field => {
              const locked = isLocked(field.key)
              const val = values[field.key] ?? ''
              const chips = fieldChips(field.key)
              return (
                <div key={field.key} className="flex flex-col gap-1.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <Label htmlFor={`tpl-raw-${field.key}`} className="text-xs font-medium">
                      {field.label}
                    </Label>
                    {lockedSet.has(field.key) && (
                      <Badge variant="outline" className="h-4 gap-1 px-1.5 text-[10px]">
                        <Lock className="size-2.5" /> {t('环境变量锁定', 'Env locked')}
                      </Badge>
                    )}
                  </div>
                  <Textarea
                    id={`tpl-raw-${field.key}`}
                    spellCheck={false}
                    disabled={locked}
                    className="min-h-14 font-mono text-xs"
                    value={val}
                    onFocus={() => {
                      if (field.key === 'ROOM_MESSAGE_GROUP' || field.key === 'CREATE_ROOM_NAME') setScenario('group')
                      else if (field.key === 'CONTACT_MESSAGE_GROUP' || field.key === 'CREATE_CONTACT_NAME') setScenario('contact')
                      else if (field.key === 'OFFICIAL_MESSAGE_GROUP') setScenario('official')
                    }}
                    onChange={e => onSetValues({[field.key]: e.target.value})}
                  />
                  <div className="flex flex-wrap gap-1">
                    {chips.map(chip => (
                      <button
                        key={chip.insert}
                        type="button"
                        disabled={locked}
                        onClick={() => onSetValues({[field.key]: `${val}${chip.insert}`})}
                        className="cursor-pointer rounded-md border border-dashed border-border/80 bg-background/80 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground transition-colors hover:border-primary/50 hover:text-foreground disabled:opacity-50"
                      >
                        + {chip.label}
                      </button>
                    ))}
                  </div>
                </div>
              )
            })}
          </CollapsibleContent>
        </Collapsible>
      </CardContent>
    </Card>
  )
}
