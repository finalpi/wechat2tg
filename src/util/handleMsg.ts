import { MessageTypeUtils } from './MessageTypeUtils'
import {config} from '../config'
import {recordTime} from './RecordTime'
import {formatTelegramTimeHtml} from './TelegramTime'
import {FormatUtils} from './FormatUtils'
import {formatMessageIdentity, formatMessageText, MessageIdentityKind, messageIdentityTemplate, resolveMessageTemplates} from './MessageTemplates'

export interface RecordLayoutRow {
  html: string
  imageId?: string
  day?: string
  time?: string
  unix?: number
  speakerHtml?: string
  speakerDot?: string
  bodyHtml?: string
  isImageOnly?: boolean
  turnBreak?: boolean
  showTime?: boolean
  customFormatted?: boolean
}

export interface RecordLayout {
  header: string
  title?: string
  meta?: string
  multiDays?: boolean
  rows: RecordLayoutRow[]
}

const DEFAULT_BOLD_COLON_TEMPLATE = /^<b>#\[(?:member_name|name|alias_first)\]: <\/b>$/
const DEFAULT_SENDER_LINK_TEMPLATE = /^(?:<b>)?<a href="https:\/\/wx\.invalid">#\[(?:wechat_name|member_name|name|alias_first)\](?:#\[[^\]]*member_tag[^\]]*\])?<\/a>(?:<\/b>)?(?:#\[ · <code>member_tag<\/code>\])?$/
const SPEAKER_DOTS = ['🔵', '🟢', '🟠', '🟣', '🔴', '🟡']

function formatRecordSpeaker(values: Record<string, unknown>, identity: {kind: MessageIdentityKind; name: string; memberName: string; topic?: string}): string {
  const template = messageIdentityTemplate(values, identity.kind)
  const formatted = formatMessageIdentity(values, identity)
  if (!formatted) {
    const fallback = FormatUtils.escapeHtml(identity.memberName || identity.name || '')
    return fallback ? `<b>${fallback}</b>` : ''
  }
  if (DEFAULT_BOLD_COLON_TEMPLATE.test(template)) {
    return formatted.replace(/^<b>([\s\S]*): <\/b>$/, '<b>$1</b>')
  }
  if (DEFAULT_SENDER_LINK_TEMPLATE.test(template)) {
    return `<b>${formatted.replace(/<\/?(?:b|a|code)\b[^>]*>/gi, '')}</b>`
  }
  return formatted
}

export interface NestedChatHistory {
  layout?: RecordLayout
  id: string
  title: string
  content: string
  nestedRecords: NestedChatHistory[]
  attachments: ChatHistoryAttachment[]
  entries?: ChatHistoryEntry[]
}

export interface ChatHistoryEntry {
  id: string
  sender: string
  time: string
  type: string
  text: string
  attachmentId?: string
  nestedId?: string
  url?: string
}

export interface ChatHistoryAttachment {
  id: string
  type: 'image' | 'file' | 'video' | 'emoji'
  title: string
  fileName: string
  sourceName: string
  payload: any
}

export interface ChatHistoryResult {
  layout?: RecordLayout
  content: string
  nestedRecords: NestedChatHistory[]
  attachments: ChatHistoryAttachment[]
  entries?: ChatHistoryEntry[]
}

const MAX_NESTED_HISTORY_DEPTH = 10

// 处理聊天记录
export async function getChatHistory(
  recordJson: any,
  msg: { type: () => any; text: () => string },
  typeName: { [key: string]: string },
  xmlToJson?: (xml: string) => any,
  idPrefix = '',
  context: {kind?: MessageIdentityKind; topic?: string} = {},
  depth = 0
): Promise<ChatHistoryResult> {
    try {
      const typeText = MessageTypeUtils.getTypeName(msg.type() + '')
      const typeLabel = `[${typeText}]`
      const escapedTypeText = FormatUtils.escapeHtml(typeText)
      const rawTitle = String(recordJson.recordinfo?.title || '').trim()
      const escapedRawTitle = rawTitle ? FormatUtils.escapeHtml(rawTitle) : ''
      const richTitle = escapedRawTitle || escapedTypeText
      const compatTitle = escapedRawTitle || escapedTypeText
      // 获取条数
      const itemCount = FormatUtils.escapeHtml(String(recordJson.recordinfo.datalist.count ?? ''))
      const dataItems = normalizeDataItems(recordJson.recordinfo.datalist.dataitem)
      if (dataItems.length === 0) {
        return {
          content: `<blockquote expandable><b>${compatTitle}</b>\n<i>共 ${itemCount || '0'} 条</i></blockquote>`,
          nestedRecords: [],
          attachments: []
        }
      }
      const times = dataItems.map(item=>recordTime(item.sourcetime,item.srcMsgCreateTime,item.srcmsgcreatetime,item.dataitemsource?.time))
      const days = [...new Set(times.map(t=>t.day).filter(Boolean))].sort()
      const multiDays = days.length > 1
      const titleDate = multiDays ? `${days[0]} ～ ${days[days.length - 1]}` : days[0]
      const countText = itemCount || String(dataItems.length)
      const speakerKeys = dataItems.map(item=>item.sourcename ? String(item.dataitemsource?.hashusername || item.sourcename) : '')
      const speakerMap = new Map<string, {index: number; name: string}>()
      for (const [i, key] of speakerKeys.entries()) {
        if (key && !speakerMap.has(key)) {
          speakerMap.set(key, {index: speakerMap.size, name: String(dataItems[i].sourcename || '')})
        }
      }
      const display = resolveMessageTemplates(config).MESSAGE_DISPLAY
      const standard = display === '#[identity]#[br]#[body]'
      const bodyOnly = display === '#[body]'
      const speakerNames = bodyOnly ? [] : [...speakerMap.values()].map(s => FormatUtils.escapeHtml(s.name)).filter(Boolean)
      const participantsText = speakerNames.length > 1
        ? (speakerNames.length <= 4 ? speakerNames.join('、') : `${speakerNames.slice(0, 3).join('、')} 等 ${speakerNames.length} 人`)
        : ''
      const meta = [titleDate, countText ? `共 ${countText} 条` : '', participantsText].filter(Boolean).join(' · ')
      const header = [richTitle, meta].filter(Boolean).join('\n')
      const layout:RecordLayout = {header, title: richTitle, meta, multiDays, rows: []}
      const compatLines: string[] = [`<b>${compatTitle}</b>`, ...(meta ? [`<i>${meta}</i>`] : []), '']
      let lastShownDay = ''
      let prevTime = ''
      let justInsertedDay = false
      const nestedRecords: NestedChatHistory[] = []
      const attachments: ChatHistoryAttachment[] = []

      // 创建数据类型映射
      let chatContent
      const dataTypeMap = {
        1: typeName.Text,
        2: typeName.Image,
        4: typeName.Video,
        5: typeName.Link,
        19: typeName.MiniApp
      }
      for (const [index, item] of dataItems.entries()) {
        // 获取数据类型
        const dataType = Number(item.datatype)
        const dataTypeName = MessageTypeUtils.getTypeName(dataTypeMap[dataType as keyof typeof dataTypeMap] + '')
        chatContent = ''
        if (dataType === 1) {
          chatContent = FormatUtils.escapeHtml(String(item.datadesc || ''))
        } else if (dataType === 5) {
          const linkTitle = FormatUtils.escapeHtml(String(item.datatitle || ''))
          const url = String(item.link || '')
          chatContent = /^https?:\/\//i.test(url) ? `<a href="${FormatUtils.escapeHtml(url)}">${linkTitle}</a>` : linkTitle
        } else if (isNestedChatHistory(item)) {
          const nestedTitle = String(item.datatitle || '').trim() || typeText
          if (depth < MAX_NESTED_HISTORY_DEPTH) {
            const nestedRecordJson = normalizeRecordJson(item.recordxml, xmlToJson)
            const nestedId = buildNestedId(idPrefix, index + 1)
            const nestedChatHistory = await getChatHistory(nestedRecordJson, msg, typeName, xmlToJson, nestedId, context, depth + 1)
            nestedRecords.push({
              id: nestedId,
              title: nestedTitle,
              content: nestedChatHistory.content,
              layout: nestedChatHistory.layout,
              nestedRecords: nestedChatHistory.nestedRecords,
              attachments: nestedChatHistory.attachments
            })
          }
          chatContent = FormatUtils.escapeHtml(nestedTitle)
        } else if (dataType === 2) {
          const attachment = buildImageAttachment(item, index)
          if (attachment) {
            attachments.push(attachment)
          }
          chatContent = `[${dataTypeName}]`
        } else if (dataType === 4) {
          const attachment = buildVideoAttachment(item, index)
          if (attachment) attachments.push(attachment)
          chatContent = `[${dataTypeName}]${item.datatitle ? ` ${FormatUtils.escapeHtml(String(item.datatitle))}` : ''}`
        } else if (dataType === 8) {
          const attachment = buildFileAttachment(item, index)
          if (attachment) {
            attachments.push(attachment)
          }
          chatContent = `[文件]${item.datatitle ? ` ${FormatUtils.escapeHtml(String(item.datatitle))}` : ''}`
        } else if (dataType === 19) {
          chatContent = `[${dataTypeName}]${item.datatitle ? ` ${FormatUtils.escapeHtml(String(item.datatitle))}` : ''}`
        } else if (dataType === 37) {
          const attachment = buildEmojiAttachment(item, index)
          if (attachment) {
            attachments.push(attachment)
          }
          chatContent = FormatUtils.escapeHtml(String(item.datadesc || '[动画表情]'))
        } else {
          chatContent = `[${dataTypeName || '不明'}]`
        }
        const {day, time, unix} = times[index]
        const name = String(item.sourcename || '')
        // A forwarded record's sender belongs to the original conversation. Use its
        // saved display name, not the current recipient's remark/group membership.
        const kind = String(item.dataitemsource?.realchatname || '').endsWith('@chatroom') ? 'room' : context.kind || 'room'
        const identity = {kind, name, memberName: name, topic: context.topic}
        const key = speakerKeys[index]
        // A missing date is a grouping boundary: never silently merge records across an unknown day.
        const sameDay = Boolean(day) && index > 0 && day === times[index - 1].day
        const sameTurn = standard && Boolean(key) && sameDay && key === speakerKeys[index - 1] && name === dataItems[index - 1].sourcename
        const turnBreak = !sameTurn
        const timeChanged = Boolean(time) && (turnBreak || time !== prevTime)
        const timePill = time ? (unix ? formatTelegramTimeHtml(unix, time, 't') : `<code>${time}</code>`) : ''
        const dayLabel = day ? (unix ? formatTelegramTimeHtml(unix, day, 'd') : day) : ''

        if (multiDays && day && day !== lastShownDay) {
          if (index > 0) compatLines.push('')
          compatLines.push(`<i>── ${dayLabel} ──</i>`)
          lastShownDay = day
          justInsertedDay = true
        }

        const visualAttachmentId = String(index + 1)
        const hasInlineVisual = dataType === 2 || (dataType === 37 && attachments.some(a => a.id === visualAttachmentId))
        const imageFields = hasInlineVisual ? {imageId: visualAttachmentId, isImageOnly: true} : {}
        const unixField = unix ? {unix} : {}
        if (standard) {
          const speakerHtml = name ? formatRecordSpeaker(config, identity) : ''
          const speakerDot = speakerMap.size > 1 && key ? SPEAKER_DOTS[speakerMap.get(key)!.index % SPEAKER_DOTS.length] : undefined
          if (turnBreak) {
            if (index > 0 && !justInsertedDay) compatLines.push('')
            const speakerLine = speakerHtml ? (timePill ? `${speakerHtml}  ${timePill}` : speakerHtml) : timePill
            const entry = [speakerLine, chatContent].filter(Boolean).join('\n')
            compatLines.push(entry)
            layout.rows.push({html: entry, ...imageFields, day, time, ...unixField, speakerHtml, ...(speakerDot ? {speakerDot} : {}), bodyHtml: chatContent, turnBreak: true, showTime: Boolean(time)})
          } else {
            const entry = timeChanged ? `${timePill}\n${chatContent}` : chatContent
            compatLines.push(entry)
            layout.rows.push({html: entry, ...imageFields, day, time, ...unixField, speakerHtml, ...(speakerDot ? {speakerDot} : {}), bodyHtml: chatContent, turnBreak: false, showTime: timeChanged})
          }
        } else if (bodyOnly) {
          const showT = Boolean(time) && (!sameDay || time !== prevTime || index === 0)
          const entry = showT ? `${timePill}\n${chatContent}` : chatContent
          compatLines.push(entry)
          layout.rows.push({html: entry, ...imageFields, day, time, ...unixField, bodyHtml: chatContent, turnBreak: !sameDay || index === 0, showTime: showT})
        } else {
          if (index > 0 && !justInsertedDay) compatLines.push('')
          const formatted = formatMessageText(config, identity, chatContent)
          const entry = timePill ? `${formatted}  ${timePill}` : formatted
          compatLines.push(entry)
          layout.rows.push({html: entry, ...imageFields, day, time, ...unixField, bodyHtml: formatted, turnBreak: true, showTime: Boolean(time), customFormatted: true})
        }
        justInsertedDay = false
        prevTime = time
      }
      // Telegram forbids nested blockquotes, including ones in user templates.
      const htmlText = `<blockquote expandable>${compatLines.join('\n').replace(/<\/?blockquote\b[^>]*>/gi, '')}</blockquote>`

      return {
        content: htmlText,
        layout,
        nestedRecords,
        attachments
      }

    } catch (error) {
      console.error('チャット履歴処理エラー:', error)
      return {
        content: `[${MessageTypeUtils.getTypeName(msg.type() + '')}]`,
        nestedRecords: [],
        attachments: []
      }
    }
  }

function isNestedChatHistory(item: any): boolean {
  return Number(item.datatype) === 17 && Boolean(item.recordxml)
}

function normalizeDataItems(dataitem: any): any[] {
  if (!dataitem) {
    return []
  }

  return Array.isArray(dataitem) ? dataitem : [dataitem]
}

function normalizeRecordJson(recordXmlOrJson: any, xmlToJson?: (xml: string) => any): any {
  if (typeof recordXmlOrJson === 'string') {
    if (!xmlToJson) {
      throw new Error('xmlToJson parser is required for nested chat history')
    }

    return xmlToJson(recordXmlOrJson)
  }

  if (recordXmlOrJson?.recordinfo) {
    return recordXmlOrJson
  }

  return {recordinfo: recordXmlOrJson}
}

function buildImageAttachment(item: any, index: number): ChatHistoryAttachment | undefined {
  const fileNo = item.cdndataurl
  const rawFileAesKey = item.cdndatakey
  const fileAesKey = decodeCdnKey(rawFileAesKey)
  const dataLen = Number(item.datasize || item.fullsize || 0)
  if (!fileNo || !rawFileAesKey) {
    return undefined
  }

  const dataFormat = normalizeImageFormat(item.datafmt)
  return {
    id: `${index + 1}`,
    type: 'image',
    title: '图片',
    fileName: `${item.dataid || `image-${index + 1}`}.${dataFormat}`,
    sourceName: item.sourcename || '',
    payload: {
      fileAesKey,
      rawFileAesKey,
      dataId:String(item.dataid || index + 1),
      fileNo,
      attachId: buildCdnAttachId(fileNo, fileAesKey),
      dataLen,
      fullMd5: item.fullmd5 || '',
      thumbFullMd5: item.thumbfullmd5 || '',
      msgId: item.srcMsgCreateTime || item.fromnewmsgid || '',
      newMsgId: item.fromnewmsgid || '',
      toWxid: item.dataitemsource?.hashusername || '',
      userName: item.dataitemsource?.hashusername || item.sourcename || ''
    }
  }
}

function buildFileAttachment(item: any, index: number): ChatHistoryAttachment | undefined {
  const cdnDataUrl = item.cdndataurl
  const rawCdnDataKey = item.cdndatakey
  const cdnDataKey = decodeCdnKey(rawCdnDataKey)
  const attachId = buildCdnAttachId(cdnDataUrl, cdnDataKey)
  const dataLen = Number(item.datasize || 0)
  if (!attachId || !dataLen) {
    return undefined
  }

  return {
    id: `${index + 1}`,
    type: 'file',
    title: item.datatitle || '文件',
    fileName: item.datatitle || `file-${index + 1}`,
    sourceName: item.sourcename || '',
    payload: {
      appId: item.appid || '',
      attachId,
      cdnDataUrl,
      cdnDataKey,
      rawCdnDataKey,
      dataLen,
      fullMd5: item.fullmd5 || '',
      userName: item.dataitemsource?.hashusername || item.sourcename || ''
    }
  }
}

function buildVideoAttachment(item: any, index: number): ChatHistoryAttachment | undefined {
  const cdnDataUrl = String(item.cdndataurl || '')
  const rawCdnDataKey = String(item.cdndatakey || '')
  if (!cdnDataUrl || !rawCdnDataKey) return undefined
  const title = String(item.datatitle || '视频')
  const name = String(item.datatitle || item.dataid || `video-${index + 1}`)
  const size = Number(item.datasize || item.fullsize || 0)
  return {
    id: `${index + 1}`,
    type: 'video',
    title,
    fileName: /\.mp4$/i.test(name) ? name : `${name}.mp4`,
    sourceName: String(item.sourcename || ''),
    payload: {
      cdnDataUrl,
      rawCdnDataKey,
      dataId: String(item.dataid || index + 1),
      dataLen: Number.isFinite(size) && size > 0 ? size : 0,
      fullMd5: String(item.fullmd5 || '')
    }
  }
}

function buildEmojiAttachment(item: any, index: number): ChatHistoryAttachment | undefined {
  const emoji = item.emojiitem
  if (!emoji || typeof emoji !== 'object') {
    return undefined
  }
  const cdnUrl = String(emoji.cdnurlstring || '').trim()
  const encryptUrl = String(emoji.encrypturlstring || '').trim()
  const tpUrl = String(emoji.tpurlstring || '').trim()
  const authKey = String(emoji.authkey || '').trim()
  const aesKey = String(emoji.aeskey || '').trim()
  const md5 = String(emoji.md5 || item.fullmd5 || '').trim()
  if (!cdnUrl && !(encryptUrl && aesKey) && !(tpUrl && aesKey)) {
    return undefined
  }
  const width = Number(emoji.uiemoticonwidth || 0)
  const height = Number(emoji.uiemoticonheight || 0)
  const emoticonType = Number(emoji.uiemoticontype || 0)
  const ext = emoticonType === 2 ? 'gif' : 'png'
  return {
    id: `${index + 1}`,
    type: 'emoji',
    title: String(item.datadesc || '表情'),
    fileName: `${md5 || item.dataid || `emoji-${index + 1}`}.${ext}`,
    sourceName: String(item.sourcename || ''),
    payload: {
      md5,
      cdnUrl,
      encryptUrl,
      tpUrl,
      authKey,
      aesKey,
      width: Number.isFinite(width) && width > 0 ? width : 0,
      height: Number.isFinite(height) && height > 0 ? height : 0,
      emoticonType: Number.isFinite(emoticonType) ? emoticonType : 0
    }
  }
}

function decodeCdnKey(key: string): string {
  if (!key || !/^[\da-f]+$/i.test(key) || key.length % 2 !== 0) {
    return key || ''
  }

  try {
    const decoded = Buffer.from(key, 'hex').toString('utf8')
    return /^[\x20-\x7E]+$/.test(decoded) ? decoded : key
  } catch {
    return key
  }
}

function normalizeImageFormat(format: string): string {
  const normalized = String(format || '').toLowerCase()
  if (['jpg', 'jpeg', 'png', 'gif', 'webp'].includes(normalized)) {
    return normalized
  }

  return 'jpg'
}

function buildCdnAttachId(cdnDataUrl: string, cdnDataKey: string): string {
  if (!cdnDataUrl) {
    return ''
  }

  if (cdnDataUrl.startsWith('@cdn_')) {
    return cdnDataUrl
  }

  return cdnDataKey ? `@cdn_${cdnDataUrl}_${cdnDataKey}_1` : cdnDataUrl
}

function buildNestedId(parentId: string, index: number): string {
  return parentId ? `${parentId}.${index}` : `${index}`
}

const MINIAPP_PAGE_URL_KEYS = [
  'redirect_h5', 'h5url', 'h5_url', 'weburl', 'web_url', 'url',
  'targeturl', 'target_url', 'redirect_url', 'redirect', 'link',
  'href', 'q', 'src', 'pageurl', 'page_url',
]
const MINIAPP_IMAGE_PARAM_RE = /^(?:share_?img|img|image|pic|icon|avatar|cover|thumb|logo|poster|bg)(?:_?url)?$/i
const MINIAPP_IMAGE_PATH_RE = /\.(?:png|jpe?g|gif|webp|bmp|svg|ico)(?:_\.webp)?$/i
const MINIAPP_PRIVATE_HOST_RE = /^(?:localhost|127\.\d+\.\d+\.\d+|10\.\d+\.\d+\.\d+|192\.168\.\d+\.\d+|172\.(?:1[6-9]|2\d|3[01])\.\d+\.\d+|0\.0\.0\.0|\[::1\]|\[?fe80:.*|\[?fc.*|\[?fd.*)$/i

function normalizeMiniProgramWebUrl(raw: unknown): string | undefined {
  if (typeof raw !== 'string') return undefined
  let candidate = raw.trim()
  if (!candidate || candidate.length > 4096) return undefined
  for (let i = 0; i < 2 && /^https?%3a/i.test(candidate); i++) {
    try { candidate = decodeURIComponent(candidate) } catch { break }
  }
  if (!/^https?:\/\//i.test(candidate) || candidate.length > 2048 || /[\u0000-\u001f\u007f\s]/.test(candidate)) {
    return undefined
  }
  try {
    const parsed = new URL(candidate)
    if (!['http:', 'https:'].includes(parsed.protocol)) return undefined
    if (!parsed.hostname || !parsed.hostname.includes('.') || parsed.username || parsed.password) return undefined
    if (MINIAPP_PRIVATE_HOST_RE.test(parsed.hostname)) return undefined
    // Skip WeChat's generic upgrade placeholder URL
    if (parsed.hostname === 'mp.weixin.qq.com' && parsed.pathname.startsWith('/mp/waerrpage')) return undefined
    // Skip standalone image assets (e.g. shareImg)
    if (MINIAPP_IMAGE_PATH_RE.test(parsed.pathname)) return undefined
    return parsed.href
  } catch {
    return undefined
  }
}

/**
 * Extract a directly openable public H5 URL embedded inside a WeChat mini-program
 * payload (e.g. Luckin Coffee `redirect_h5`, Tencent Docs `url`, Caoliao QR `q`,
 * or `<webviewshared>` / `<appmsg><url>`).
 */
export function extractMiniProgramWebUrl(appmsg: any): string | undefined {
  if (!appmsg || typeof appmsg !== 'object') return undefined

  // 1. Inspect <weappinfo><pagepath> query parameters (including hash query strings)
  const pagepath = String(appmsg.weappinfo?.pagepath ?? '').replace(/&amp;/gi, '&').trim()
  if (pagepath) {
    const querySources: string[] = []
    const qIdx = pagepath.indexOf('?')
    if (qIdx >= 0) querySources.push(pagepath.slice(qIdx + 1))
    const hashIdx = pagepath.indexOf('#')
    if (hashIdx >= 0) {
      const hashPart = pagepath.slice(hashIdx + 1)
      const hqIdx = hashPart.indexOf('?')
      if (hqIdx >= 0) querySources.push(hashPart.slice(hqIdx + 1))
    }
    const candidates = new Map<string, string>()
    const fallbacks: string[] = []
    for (const qs of querySources) {
      const params = new URLSearchParams(qs)
      for (const [key, value] of params.entries()) {
        const lower = key.toLowerCase()
        if (MINIAPP_IMAGE_PARAM_RE.test(lower)) continue
        const normalized = normalizeMiniProgramWebUrl(value)
        if (!normalized) continue
        if (!candidates.has(lower)) candidates.set(lower, normalized)
        fallbacks.push(normalized)
      }
    }
    for (const preferred of MINIAPP_PAGE_URL_KEYS) {
      const hit = candidates.get(preferred)
      if (hit) return hit
    }
    if (fallbacks.length > 0) return fallbacks[0]
  }

  // 2. Fallback to <webviewshared> or non-placeholder <appmsg><url>
  for (const field of [
    appmsg.webviewshared?.shareUrlOpen,
    appmsg.webviewshared?.shareUrlOriginal,
    appmsg.url,
  ]) {
    const normalized = normalizeMiniProgramWebUrl(field)
    if (normalized) return normalized
  }
  return undefined
}

// 处理小程序
export async function getMiniprogram(
  msgJson: any,
  msg: { type: () => any; text: () => string }
): Promise<string> {
    try {
      const appmsg = msgJson?.msg?.appmsg || {}
      const appName = String(appmsg.sourcedisplayname ?? '').trim()
      const title = String(appmsg.title ?? '').trim()
      const des = String(appmsg.des ?? '').trim()
      const webUrl = extractMiniProgramWebUrl(appmsg)
      const escapedUrl = webUrl ? FormatUtils.escapeHtml(webUrl) : ''
      const lines: string[] = []
      if (appName) {
        lines.push(!title && escapedUrl
          ? `<b><a href="${escapedUrl}">${FormatUtils.escapeHtml(appName)}</a></b>`
          : `<b>${FormatUtils.escapeHtml(appName)}</b>`)
      }
      if (title && title !== appName) {
        lines.push(escapedUrl
          ? `<a href="${escapedUrl}">${FormatUtils.escapeHtml(title)}</a>`
          : FormatUtils.escapeHtml(title))
      } else if (title && title === appName && escapedUrl && lines.length) {
        lines[0] = `<b><a href="${escapedUrl}">${FormatUtils.escapeHtml(appName)}</a></b>`
      }
      if (des && des !== title && des !== appName) lines.push(`<i>${FormatUtils.escapeHtml(des)}</i>`)
      if (lines.length) return lines.join('\n')
      return `[${MessageTypeUtils.getTypeName(msg.type() + '')}]`
    } catch (error) {
      console.error('小程序信息处理出错:', error)
      return `[${MessageTypeUtils.getTypeName(msg.type() + '')}]`
    }
  }