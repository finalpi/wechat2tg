import { MessageTypeUtils } from './MessageTypeUtils'
import {config} from '../config'
import {recordTime} from './RecordTime'
import {FormatUtils} from './FormatUtils'
import {formatMessageText, MessageIdentityKind,messageIdentityTemplate,resolveMessageTemplates} from './MessageTemplates'

export interface RecordLayout {header:string; rows:{html:string; imageId?:string}[]}
// Only the escaped name goes inside the native label, never the message text or an action.
function styleNameSlots(template:string,accent:boolean):string {
  const tag = accent ? '<tg-button type="disabled" style="primary">' : '<b>'
  return template.replace(/<[^>]+>|#\[(?:member_name|name|alias_first)\]/g,slot=>slot.startsWith('<') ? slot : tag + slot + (accent ? '</tg-button>' : '</b>'))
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
  type: 'image' | 'file' | 'video'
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
      // 获取标题
      // const title = recordJson.msg.appmsg.title;
      const title = FormatUtils.escapeHtml(`[${MessageTypeUtils.getTypeName(msg.type() + '')}]`)
      // 获取条数
      const itemCount = FormatUtils.escapeHtml(String(recordJson.recordinfo.datalist.count ?? ''))
      const dataItems = normalizeDataItems(recordJson.recordinfo.datalist.dataitem)
      if (dataItems.length === 0) {
        return {
          content: `<blockquote expandable>${title}\n件数: ${itemCount}\n</blockquote>`,
          nestedRecords: [],
          attachments: []
        }
      }
      const times = dataItems.map(item=>recordTime(item.sourcetime,item.srcMsgCreateTime,item.srcmsgcreatetime,item.dataitemsource?.time))
      const days = [...new Set(times.map(t=>t.day).filter(Boolean))].sort()
      const multiDays = days.length > 1
      const titleDate = multiDays ? `${days[0]}～${days[days.length - 1]}` : days[0]
      const header = [title,titleDate,`件数: ${itemCount || dataItems.length}`].filter(Boolean).join('\n')
      const layout:RecordLayout = {header,rows:[]}
      const speakerKeys = dataItems.map(item=>item.sourcename ? String(item.dataitemsource?.hashusername || item.sourcename) : '')
      const speakers = new Map([...new Set(speakerKeys.filter(Boolean))].map((key,i)=>[key,i]))
      const display = resolveMessageTemplates(config).MESSAGE_DISPLAY
      let chatHistory = `${header}\n`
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
          const title = FormatUtils.escapeHtml(String(item.datatitle || ''))
          const url = String(item.link || '')
          chatContent = /^https?:\/\//i.test(url) ? `<a href="${FormatUtils.escapeHtml(url)}">${title}</a>` : title
        } else if (isNestedChatHistory(item)) {
          const nestedTitle = item.datatitle || `[${MessageTypeUtils.getTypeName(msg.type() + '')}]`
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
          chatContent = `[${MessageTypeUtils.getTypeName(msg.type() + '')}]\n${FormatUtils.escapeHtml(String(nestedTitle))}`
        } else if (dataType === 2) {
          const attachment = buildImageAttachment(item, index)
          if (attachment) {
            attachments.push(attachment)
          }
          chatContent = `[${dataTypeName}]`
        } else if (dataType === 4) {
          const attachment = buildVideoAttachment(item, index)
          if (attachment) attachments.push(attachment)
          chatContent = `[${dataTypeName}]${item.datatitle ? `\n${FormatUtils.escapeHtml(String(item.datatitle))}` : ''}`
        } else if (dataType === 8) {
          const attachment = buildFileAttachment(item, index)
          if (attachment) {
            attachments.push(attachment)
          }
          chatContent = `[文件]\n${FormatUtils.escapeHtml(String(item.datatitle || ''))}`.trim()
        } else if (dataType === 19) {
          chatContent = `[${dataTypeName}]\n${FormatUtils.escapeHtml(String(item.datatitle || ''))}`
        } else {
          chatContent = `[${dataTypeName || '不明'}]`
        }
        const {day,time} = times[index]
        const chatTime = multiDays ? [day,time].filter(Boolean).join(' ') : time

        // A forwarded record's sender belongs to the original conversation. Use its
        // saved display name, not the current recipient's remark/group membership.
        const name = String(item.sourcename || '')
        const kind = String(item.dataitemsource?.realchatname || '').endsWith('@chatroom') ? 'room' : context.kind || 'room'
        const identity = {kind,name,memberName:name,topic:context.topic}
        const timePrefix = chatTime ? `<i>${chatTime}</i>\n` : ''
        const line = timePrefix + formatMessageText(config,identity,chatContent)
        chatHistory += `${line}\n`
        let richLine = line
        const key = speakerKeys[index]
        const standard = display === '#[identity]#[br]#[body]'
        if(key && standard && index > 0 && key === speakerKeys[index - 1] && name === dataItems[index - 1].sourcename && day === times[index - 1].day){
          richLine = timePrefix + chatContent
        }else if(speakers.size > 1 && key){
            const accent = speakers.get(key) % 2 === 0
            const template = messageIdentityTemplate(config,kind)
            // Default prefixes are already bold. Drop that wrapper so the label is not nested in bold.
            const prefix = template.replace(/^<b>(#\[(?:member_name|name|alias_first)\]: )<\/b>$/,'$1')
            const values = {...config,[`${kind.toUpperCase()}_MESSAGE_GROUP`]:styleNameSlots(prefix,accent),MESSAGE_DISPLAY:styleNameSlots(display,accent)}
            richLine = standard ? formatMessageText(values,identity,timePrefix + chatContent)
              : timePrefix + formatMessageText(values,identity,chatContent)
        }
        layout.rows.push({html:richLine,...(dataType === 2 ? {imageId:String(index + 1)} : {})})
      }
      // Telegram forbids nested blockquotes, including ones in user templates.
      const htmlText = `<blockquote expandable>${chatHistory.replace(/<\/?blockquote\b[^>]*>/gi, '')}</blockquote>`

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

// 处理小程序
export async function getMiniprogram(
  msgJson: any,
  msg: { type: () => any; text: () => string }
): Promise<string> {
    try {
      // 获取标题
      const miniprogramTitle = FormatUtils.escapeHtml(String(msgJson.msg.appmsg.title ?? ''))

      // 适配Telegram的HTML模式
      const htmlText = `[${MessageTypeUtils.getTypeName(msg.type() + '')}]\n${miniprogramTitle}`

      return htmlText

    } catch (error) {
      console.error('小程序信息处理出错:', error)
      return `[${MessageTypeUtils.getTypeName(msg.type() + '')}]`
    }
  }