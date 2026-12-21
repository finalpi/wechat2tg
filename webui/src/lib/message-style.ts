export const SENDER_LINK_URL = 'https://wx.invalid'

export type PrefixNameMode =
  | 'hidden'
  | 'wechat_name'
  | 'alias_first'
  | 'name'
  | 'member_name'
  | 'alias_with_member_tag'
  | 'custom'

export type PrefixDecoration = 'blue' | 'bold' | 'blue_bold' | 'code' | 'italic' | 'plain'

export type DisplayLayoutMode = 'newline' | 'colon' | 'space' | 'body_only' | 'custom'

export interface StylePreset {
  id: 'default_blue' | 'compact_bold' | 'blue_bold_tag' | 'plain_minimal'
  zhTitle: string
  enTitle: string
  zhDesc: string
  enDesc: string
  values: {
    CONTACT_MESSAGE_GROUP: string
    ROOM_MESSAGE_GROUP: string
    OFFICIAL_MESSAGE_GROUP: string
    MESSAGE_DISPLAY: string
  }
}

export const STYLE_PRESETS: StylePreset[] = [
  {
    id: 'default_blue',
    zhTitle: '蓝色名称 · 换行（默认）',
    enTitle: 'Blue Name · Newline (Default)',
    zhDesc: '群聊与公众号蓝色高亮名字并换行；私聊隐藏对方前缀更清爽。',
    enDesc: 'Blue sender header on its own line in groups/official accounts; clean private chats.',
    values: {
      CONTACT_MESSAGE_GROUP: '',
      ROOM_MESSAGE_GROUP: `<a href="${SENDER_LINK_URL}">#[wechat_name]</a>`,
      OFFICIAL_MESSAGE_GROUP: `<a href="${SENDER_LINK_URL}">#[name]</a>`,
      MESSAGE_DISPLAY: '#[identity]#[br]#[body]',
    },
  },
  {
    id: 'compact_bold',
    zhTitle: '紧凑同行 · 粗体冒号',
    enTitle: 'Compact · Bold Inline',
    zhDesc: '加粗名字与正文排在同一行，高密度群聊同屏能看更多消息。',
    enDesc: 'Bold sender name inline with body text—great for busy group chats.',
    values: {
      CONTACT_MESSAGE_GROUP: '',
      ROOM_MESSAGE_GROUP: '<b>#[wechat_name]</b>',
      OFFICIAL_MESSAGE_GROUP: '<b>#[name]</b>',
      MESSAGE_DISPLAY: '#[identity]: #[body]',
    },
  },
  {
    id: 'blue_bold_tag',
    zhTitle: '蓝色加粗 + 群昵称角标',
    enTitle: 'Blue Bold + Group Tag',
    zhDesc: '私聊与群聊均展示备注，若群内昵称不同则追加灰色代码角标。',
    enDesc: 'Blue bold remark everywhere, plus a monospace badge when group nickname differs.',
    values: {
      CONTACT_MESSAGE_GROUP: `<b><a href="${SENDER_LINK_URL}">#[alias_first]</a></b>`,
      ROOM_MESSAGE_GROUP: `<b><a href="${SENDER_LINK_URL}">#[alias_first]</a></b>#[ · <code>member_tag</code>]`,
      OFFICIAL_MESSAGE_GROUP: `<b><a href="${SENDER_LINK_URL}">#[name]</a></b>`,
      MESSAGE_DISPLAY: '#[identity]#[br]#[body]',
    },
  },
  {
    id: 'plain_minimal',
    zhTitle: '纯文本极简',
    enTitle: 'Minimal Plain Text',
    zhDesc: '不带颜色和粗体修饰，仅保留干净文字名称与正文。',
    enDesc: 'No HTML color or bold styling—plain sender name and message body.',
    values: {
      CONTACT_MESSAGE_GROUP: '',
      ROOM_MESSAGE_GROUP: '#[wechat_name]',
      OFFICIAL_MESSAGE_GROUP: '#[name]',
      MESSAGE_DISPLAY: '#[identity]#[br]#[body]',
    },
  },
]

export function detectActivePreset(values: Record<string, string>): StylePreset['id'] | null {
  const norm = (k: string) => (values[k] ?? '').trim()
  for (const preset of STYLE_PRESETS) {
    const match = (Object.keys(preset.values) as Array<keyof StylePreset['values']>).every(
      k => norm(k) === preset.values[k].trim(),
    )
    if (match) return preset.id
  }
  return null
}

export function escapeHtml(value: string): string {
  return value
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
}

function decodeHtmlEntities(text: string): string {
  return text
    .replaceAll('&lt;', '<')
    .replaceAll('&gt;', '>')
    .replaceAll('&quot;', '"')
    .replaceAll('&#39;', "'")
    .replaceAll('&amp;', '&')
}

/**
 * Depth-tracking `#[...]` expander matching Rust `crates/bridge-app/src/templates.rs::expand`.
 */
export function expandTemplate(template: string, tokens: Array<[string, string]>): string {
  let tail = String(template || '')
  let out = ''
  while (true) {
    const idx = tail.indexOf('#[')
    if (idx === -1) {
      out += tail
      break
    }
    out += tail.slice(0, idx)
    const rest = tail.slice(idx + 2)
    let depth = 1
    let end = -1
    for (let i = 0; i < rest.length; i++) {
      if (rest[i] === '[') depth++
      else if (rest[i] === ']') {
        depth--
        if (depth === 0) {
          end = i
          break
        }
      }
    }
    if (end === -1) {
      out += '#[' + rest
      break
    }
    const part = rest.slice(0, end)
    const matched = tokens.find(([key]) => part.includes(key))
    if (matched) {
      const [key, val] = matched
      if (val) out += part.replaceAll(key, () => val)
    } else {
      out += '#[' + part + ']'
    }
    tail = rest.slice(end + 1)
  }
  return out
}

function stripEmptyIdentityBreak(template: string): string {
  let out = ''
  let rest = template
  while (true) {
    const idx = rest.indexOf('#[')
    if (idx === -1) {
      out += rest
      break
    }
    out += rest.slice(0, idx)
    const after = rest.slice(idx + 2)
    const endIdx = after.indexOf(']#[br]')
    if (endIdx !== -1) {
      const part = after.slice(0, endIdx)
      if (!part.includes(']') && part.includes('identity')) {
        rest = after.slice(endIdx + 6)
        continue
      }
    }
    out += '#['
    rest = after
  }
  return out
}

export function renderIdentityHtml(
  template: string,
  ctx: {alias: string; name: string; topic: string; memberName: string},
): string {
  const alias = escapeHtml(ctx.alias)
  const name = escapeHtml(ctx.name)
  const topic = escapeHtml(ctx.topic)
  const member = escapeHtml(ctx.memberName)
  const aliasFirst = alias || name || topic
  const best = alias || member || name || topic
  const memberTag = member && member !== aliasFirst ? member : ''
  return expandTemplate(template, [
    ['wechat_name', best],
    ['member_tag', memberTag],
    ['member_name', member],
    ['alias_first', aliasFirst],
    ['alias', alias],
    ['name', name],
    ['topic', topic],
  ])
}

export function renderMessageHtml(
  displayTemplate: string,
  identityHtml: string,
  bodyText: string,
  memberName: string,
): string {
  const effective = identityHtml ? displayTemplate : stripEmptyIdentityBreak(displayTemplate)
  return expandTemplate(effective, [
    ['member_name', escapeHtml(memberName)],
    ['identity', identityHtml],
    ['body', escapeHtml(bodyText)],
    ['br', '\n'],
  ])
}

export function renderGroupTitle(
  template: string,
  ctx: {alias: string; name: string},
): string {
  const effectiveAlias = ctx.alias.trim() === ctx.name.trim() ? '' : ctx.alias.trim()
  const name = ctx.name.trim()
  const first = effectiveAlias || name
  const rendered = expandTemplate(template, [
    ['wechat_name', first],
    ['member_tag', ''],
    ['member_name', ''],
    ['alias_first', first],
    ['alias', effectiveAlias],
    ['name', name],
    ['topic', name],
  ]).trim()
  return rendered || name
}

const MEMBER_TAG_SUFFIX = '#[ · <code>member_tag</code>]'

export function buildPrefixTemplate(mode: PrefixNameMode, decoration: PrefixDecoration): string {
  if (mode === 'hidden') return ''
  const token =
    mode === 'alias_with_member_tag'
      ? '#[alias_first]'
      : mode === 'custom'
        ? '#[wechat_name]'
        : `#[${mode}]`

  let wrapped = token
  switch (decoration) {
    case 'blue':
      wrapped = `<a href="${SENDER_LINK_URL}">${token}</a>`
      break
    case 'bold':
      wrapped = `<b>${token}</b>`
      break
    case 'blue_bold':
      wrapped = `<b><a href="${SENDER_LINK_URL}">${token}</a></b>`
      break
    case 'code':
      wrapped = `<code>${token}</code>`
      break
    case 'italic':
      wrapped = `<i>${token}</i>`
      break
    case 'plain':
      wrapped = token
      break
  }
  return mode === 'alias_with_member_tag' ? `${wrapped}${MEMBER_TAG_SUFFIX}` : wrapped
}

export function parsePrefixTemplate(raw: string): {mode: PrefixNameMode; decoration: PrefixDecoration} {
  const trimmed = String(raw || '').trim()
  if (!trimmed) return {mode: 'hidden', decoration: 'blue'}

  let core = trimmed
  let hasMemberTag = false
  if (core.endsWith(MEMBER_TAG_SUFFIX)) {
    hasMemberTag = true
    core = core.slice(0, -MEMBER_TAG_SUFFIX.length).trim()
  }

  let decoration: PrefixDecoration = 'plain'
  const linkRe = /^<a\s+href=["']https:\/\/wx\.invalid["']>([\s\S]+)<\/a>$/i
  const boldRe = /^<b>([\s\S]+)<\/b>$/i
  const codeRe = /^<code>([\s\S]+)<\/code>$/i
  const italicRe = /^<i>([\s\S]+)<\/i>$/i

  const bm = boldRe.exec(core)
  if (bm) {
    const lm = linkRe.exec(bm[1].trim())
    if (lm) {
      decoration = 'blue_bold'
      core = lm[1].trim()
    } else {
      decoration = 'bold'
      core = bm[1].trim()
    }
  } else {
    const lm = linkRe.exec(core)
    if (lm) {
      const innerBm = boldRe.exec(lm[1].trim())
      if (innerBm) {
        decoration = 'blue_bold'
        core = innerBm[1].trim()
      } else {
        decoration = 'blue'
        core = lm[1].trim()
      }
    } else if (codeRe.test(core)) {
      decoration = 'code'
      core = codeRe.exec(core)![1].trim()
    } else if (italicRe.test(core)) {
      decoration = 'italic'
      core = italicRe.exec(core)![1].trim()
    }
  }

  if (hasMemberTag) {
    if (core === '#[alias_first]') return {mode: 'alias_with_member_tag', decoration}
    return {mode: 'custom', decoration}
  }

  if (core === '#[wechat_name]') return {mode: 'wechat_name', decoration}
  if (core === '#[alias_first]') return {mode: 'alias_first', decoration}
  if (core === '#[name]') return {mode: 'name', decoration}
  if (core === '#[member_name]') return {mode: 'member_name', decoration}
  return {mode: 'custom', decoration}
}

export function buildDisplayLayout(mode: DisplayLayoutMode): string {
  switch (mode) {
    case 'newline':
      return '#[identity]#[br]#[body]'
    case 'colon':
      return '#[identity]: #[body]'
    case 'space':
      return '#[identity] #[body]'
    case 'body_only':
      return '#[body]'
    default:
      return '#[identity]#[br]#[body]'
  }
}

export function parseDisplayLayout(raw: string): DisplayLayoutMode {
  const trimmed = String(raw || '').trim()
  if (!trimmed || trimmed === '#[identity]#[br]#[body]') return 'newline'
  if (trimmed === '#[identity]: #[body]' || trimmed === '#[identity]：#[body]') return 'colon'
  if (trimmed === '#[identity] #[body]') return 'space'
  if (trimmed === '#[body]') return 'body_only'
  return 'custom'
}

export type TgHtmlNode =
  | {type: 'text'; text: string}
  | {
      type: 'tag'
      tag: 'a' | 'b' | 'i' | 'u' | 's' | 'code' | 'pre' | 'blockquote' | 'tg-spoiler'
      href?: string
      children: TgHtmlNode[]
    }

const SUPPORTED_TAG_MAP: Record<string, Extract<TgHtmlNode, {type: 'tag'}>['tag']> = {
  a: 'a',
  b: 'b',
  strong: 'b',
  i: 'i',
  em: 'i',
  u: 'u',
  s: 's',
  del: 's',
  strike: 's',
  code: 'code',
  pre: 'pre',
  blockquote: 'blockquote',
  'tg-spoiler': 'tg-spoiler',
}

/**
 * Safely parses Telegram HTML subset into an AST for React rendering (zero dangerouslySetInnerHTML).
 */
export function parseTelegramHtml(html: string): TgHtmlNode[] {
  const root: TgHtmlNode[] = []
  const stack: Array<{
    rawTag: string
    node: Extract<TgHtmlNode, {type: 'tag'}>
  }> = []

  const append = (node: TgHtmlNode) => {
    const parent = stack[stack.length - 1]
    if (parent) parent.node.children.push(node)
    else root.push(node)
  }

  const tagRe = /<(\/?)([a-zA-Z][a-zA-Z0-9-]*)(\s[^>]*)?>/g
  let lastIdx = 0
  let m: RegExpExecArray | null

  while ((m = tagRe.exec(html)) !== null) {
    if (m.index > lastIdx) {
      append({type: 'text', text: decodeHtmlEntities(html.slice(lastIdx, m.index))})
    }
    const isClose = m[1] === '/'
    const rawTag = m[2].toLowerCase()
    const attrs = m[3] || ''
    const canonical = SUPPORTED_TAG_MAP[rawTag]

    if (!canonical) {
      append({type: 'text', text: decodeHtmlEntities(m[0])})
    } else if (!isClose) {
      let href: string | undefined
      if (canonical === 'a') {
        const hm = /\bhref\s*=\s*(?:"([^"]*)"|'([^']*)')/i.exec(attrs)
        href = hm ? decodeHtmlEntities(hm[1] ?? hm[2] ?? '') : undefined
      }
      const node: Extract<TgHtmlNode, {type: 'tag'}> = {
        type: 'tag',
        tag: canonical,
        ...(href ? {href} : {}),
        children: [],
      }
      append(node)
      stack.push({rawTag: canonical, node})
    } else {
      for (let i = stack.length - 1; i >= 0; i--) {
        if (stack[i].rawTag === canonical) {
          stack.splice(i)
          break
        }
      }
    }
    lastIdx = tagRe.lastIndex
  }

  if (lastIdx < html.length) {
    append({type: 'text', text: decodeHtmlEntities(html.slice(lastIdx))})
  }
  return root
}
