import {tr} from './i18n'

export type SlashCommandName =
  | 'ai'
  | 'status'
  | 'qrcode'
  | 'moments'
  | 'remark'
  | 'nick'
  | 'rename'
  | 'announce'
  | 'solitaire'
  | 'location'
  | 'info'
  | 'help'

export type SlashCommandCategory = 'ai' | 'chat' | 'group' | 'wechat'

export interface SlashCommandSpec {
  name: SlashCommandName
  aliases?: string[]
  syntax: string
  syntaxEn: string
  description: string
  descriptionEn: string
  category: SlashCommandCategory
  groupOnly?: boolean
  requiresOnline?: boolean
  /** True when selecting from autocomplete executes right away with no required arguments. */
  instant?: boolean
}

export function slashCommandSyntax(spec: SlashCommandSpec): string {
  return tr(spec.syntax, spec.syntaxEn)
}

export function slashCommandDescription(spec: SlashCommandSpec): string {
  return tr(spec.description, spec.descriptionEn)
}

export const SLASH_COMMANDS: SlashCommandSpec[] = [
  {
    name: 'ai',
    syntax: '/ai [-n 条数] [额外要求] | status | context 条数',
    syntaxEn: '/ai [-n count] [prompt] | status | context count',
    description: '根据当前聊天记录生成 AI 回复建议（支持指定条数或风格要求）',
    descriptionEn: 'Generate AI reply suggestions from recent chat history',
    category: 'ai',
  },
  {
    name: 'status',
    syntax: '/status',
    syntaxEn: '/status',
    description: '查看微信连接、独立模式、Telegram 与 AI 配置状态',
    descriptionEn: 'Check WeChat, standalone mode, Telegram, and AI status',
    category: 'wechat',
    instant: true,
  },
  {
    name: 'moments',
    syntax: '/moments [all]',
    syntaxEn: '/moments [all]',
    description: '浏览当前好友或全部微信朋友圈，支持点赞和评论',
    descriptionEn: 'Browse WeChat Moments for this contact or everyone',
    category: 'wechat',
    requiresOnline: true,
    instant: true,
  },
  {
    name: 'qrcode',
    aliases: ['getqr'],
    syntax: '/qrcode',
    syntaxEn: '/qrcode',
    description: '获取并下载当前微信账号的二维码名片',
    descriptionEn: 'View and download your WeChat QR code card',
    category: 'wechat',
    requiresOnline: true,
    instant: true,
  },
  {
    name: 'remark',
    syntax: '/remark <新备注>',
    syntaxEn: '/remark <new-remark>',
    description: '修改当前好友或群聊的备注名称（留空传 - 可清空）',
    descriptionEn: 'Set contact or group remark (pass - to clear)',
    category: 'chat',
    requiresOnline: true,
  },
  {
    name: 'location',
    syntax: '/location <纬度> <经度> [名称] [地址]',
    syntaxEn: '/location <lat> <lng> [name] [address]',
    description: '向当前会话发送微信位置卡片',
    descriptionEn: 'Send a WeChat location card to this chat',
    category: 'chat',
    requiresOnline: true,
  },
  {
    name: 'info',
    aliases: ['members'],
    syntax: '/info',
    syntaxEn: '/info',
    description: '打开当前会话信息与群成员侧边抽屉',
    descriptionEn: 'Open chat info and group members drawer',
    category: 'chat',
    instant: true,
  },
  {
    name: 'nick',
    syntax: '/nick <群内昵称>',
    syntaxEn: '/nick <nickname>',
    description: '修改我在当前微信群内的显示昵称',
    descriptionEn: 'Change your display nickname in this WeChat group',
    category: 'group',
    groupOnly: true,
    requiresOnline: true,
  },
  {
    name: 'rename',
    syntax: '/rename <新群名>',
    syntaxEn: '/rename <new-name>',
    description: '修改当前微信群名称',
    descriptionEn: 'Rename this WeChat group',
    category: 'group',
    groupOnly: true,
    requiresOnline: true,
  },
  {
    name: 'announce',
    syntax: '/announce <公告内容>',
    syntaxEn: '/announce <text>',
    description: '发布当前微信群公告（传 - 可清空公告）',
    descriptionEn: 'Post a group announcement (pass - to clear)',
    category: 'group',
    groupOnly: true,
    requiresOnline: true,
  },
  {
    name: 'solitaire',
    syntax: '/solitaire <标题> | <首条> [| 尾注]',
    syntaxEn: '/solitaire <title> | <first> [| footer]',
    description: '在当前微信群发起群接龙',
    descriptionEn: 'Start a group solitaire in this WeChat group',
    category: 'group',
    groupOnly: true,
    requiresOnline: true,
  },
  {
    name: 'help',
    syntax: '/help',
    syntaxEn: '/help',
    description: '查看全部 WebUI 快捷指令列表',
    descriptionEn: 'Show all available WebUI slash commands',
    category: 'wechat',
    instant: true,
  },
]

export interface ParsedSlashCommand {
  spec: SlashCommandSpec
  rawName: string
  arg: string
}

const commandByToken = new Map<string, SlashCommandSpec>()
for (const cmd of SLASH_COMMANDS) {
  commandByToken.set(cmd.name, cmd)
  for (const alias of cmd.aliases || []) {
    commandByToken.set(alias, cmd)
  }
}

export function parseSlashCommand(rawText: string): ParsedSlashCommand | null {
  const trimmed = rawText.trim()
  if (!trimmed.startsWith('/') || trimmed.length < 2) return null
  const firstSpace = trimmed.search(/\s/)
  const head = firstSpace < 0 ? trimmed.slice(1) : trimmed.slice(1, firstSpace)
  const arg = firstSpace < 0 ? '' : trimmed.slice(firstSpace + 1).trim()
  const normalized = head.split('@')[0].toLowerCase()
  const spec = commandByToken.get(normalized)
  if (!spec) return null
  return {spec, rawName: `/${spec.name}`, arg}
}

/** Returns matching commands while the user is typing a command token at the start of input. */
export function matchSlashCommands(body: string, isGroup: boolean): SlashCommandSpec[] | null {
  if (!body.startsWith('/')) return null
  if (/\s/.test(body)) return null
  const needle = body.slice(1).toLowerCase()
  return SLASH_COMMANDS.filter(cmd => {
    if (cmd.groupOnly && !isGroup) return false
    if (!needle) return true
    return (
      cmd.name.startsWith(needle)
      || (cmd.aliases || []).some(a => a.startsWith(needle))
      || cmd.description.toLowerCase().includes(needle)
      || cmd.descriptionEn.toLowerCase().includes(needle)
    )
  })
}

export type ParsedAiArgs =
  | {kind: 'help'}
  | {kind: 'status'}
  | {kind: 'context'; limit: number}
  | {kind: 'error'; message: string}
  | {kind: 'reply'; prompt: string; limit?: number}

export function parseAiCommandArgs(arg: string): ParsedAiArgs {
  const trimmed = arg.trim()
  if (!trimmed) return {kind: 'reply', prompt: ''}
  if (/^help$/i.test(trimmed)) return {kind: 'help'}
  if (/^status$/i.test(trimmed)) return {kind: 'status'}

  const ctxMatch = trimmed.match(/^context(?:\s+(.*))?$/i)
  if (ctxMatch) {
    const rawNum = (ctxMatch[1] || '').trim()
    const parsed = Number(rawNum)
    if (!rawNum || !Number.isInteger(parsed) || parsed < 1 || parsed > 200) {
      return {kind: 'error', message: tr('上下文条数需要是 1–200 之间的整数，例如：/ai context 30', 'Context limit must be an integer between 1 and 200, e.g. /ai context 30')}
    }
    return {kind: 'context', limit: parsed}
  }

  const limitMatch = trimmed.match(/^(?:-n|--limit)\s+(\S+)(?:\s+([\s\S]*))?$/i)
  if (limitMatch) {
    const parsed = Number(limitMatch[1])
    if (!Number.isInteger(parsed) || parsed < 1 || parsed > 200) {
      return {kind: 'error', message: tr('上下文条数需要是 1–200 之间的整数，例如：/ai -n 30 帮我总结', 'Context limit must be an integer between 1 and 200, e.g. /ai -n 30 summarize')}
    }
    return {kind: 'reply', limit: parsed, prompt: (limitMatch[2] || '').trim()}
  }

  return {kind: 'reply', prompt: trimmed}
}

export function parseLocationArgs(arg: string): {latitude: number; longitude: number; title: string; address: string} | null {
  const parts = arg.trim().split(/\s+/).filter(Boolean)
  if (parts.length < 2) return null
  const latitude = Number(parts[0])
  const longitude = Number(parts[1])
  if (!Number.isFinite(latitude) || !Number.isFinite(longitude)) return null
  if (latitude < -90 || latitude > 90 || longitude < -180 || longitude > 180) return null
  const title = parts[2] || ''
  const address = parts.slice(3).join(' ')
  return {latitude, longitude, title, address}
}

export function parseSolitaireArgs(arg: string): {title: string; first: string; tail?: string} | null {
  const parts = arg.split('|').map(s => s.trim())
  const title = parts[0] || ''
  const first = parts[1] || ''
  if (!title || !first) return null
  const tail = parts.length > 2 ? parts.slice(2).join(' | ').trim() : ''
  return {title, first, ...(tail ? {tail} : {})}
}
