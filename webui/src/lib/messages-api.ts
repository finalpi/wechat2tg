import {ApiError, request} from './api'
import {getLocale, tr} from './i18n'

export type ContactCategory = 'person' | 'group' | 'official' | 'service' | 'enterprise' | 'unknown'
export type ContactCounts = Partial<Record<ContactCategory, number>>
export interface OfficialMenuButton {
  name: string
  kind: 'group' | 'url' | 'unsupported'
  url?: string
  copyText?: string
  reason?: 'event' | 'miniapp' | 'wechat' | 'unknown'
  children?: OfficialMenuButton[]
}
export interface OfficialMenuResult {available: boolean; menu: {buttons: OfficialMenuButton[]} | null; reason?: 'notSynced' | 'notOfficial'}
export interface H5ResolveResult {
  originalUrl: string
  resolvedUrl: string
  usedWechatAuth: boolean
  entryPath: string
}

export interface Contact {
  wxId: string
  name: string
  nickname: string
  kind: 'contact' | 'group'
  category?: ContactCategory
  indexLetter?: string
  hasAvatar: boolean
  lastActivity: number
  lastSequence: number
  lastBody: string
  lastType: string
  lastDirection?: 'incoming' | 'outgoing' | ''
  lastSenderName?: string
  unsyncedCount: number
}

export interface BlacklistEntry {
  wxid: string
  name: string
  kind: number
  note: string
  source: string
  created_at: number
  updated_at: number
}

export interface ForwardTargetResult {
  wxId: string
  ok: boolean
  partial?: boolean
  messages?: ChatMessage[]
  error?: string
}

export interface ForwardResponse {
  ok: boolean
  mode: 'single' | 'merged'
  results: ForwardTargetResult[]
}

export function splitConversationPreview(contact: Pick<Contact, 'wxId' | 'name' | 'nickname' | 'kind' | 'lastActivity' | 'lastBody' | 'lastType' | 'lastDirection' | 'lastSenderName'>): {sender?: string; text: string} {
  const rawBody = (contact.lastBody || '').replace(/\s+/g, ' ').trim()
  const type = (contact.lastType || '').trim().toLowerCase()
  let text = (rawBody.startsWith('<?xml') || rawBody.startsWith('<msg')) && rawBody.includes('bigheadimgurl=')
    ? tr('[名片]', '[Contact Card]')
    : rawBody
  if (!text) {
    if ((contact.lastActivity || 0) <= 0) {
      return {text: contact.nickname && contact.nickname !== contact.name ? contact.nickname : ''}
    }
    switch (type) {
      case 'image': text = tr('[图片]', '[Image]'); break
      case 'video': text = tr('[视频]', '[Video]'); break
      case 'voice': text = tr('[语音]', '[Voice]'); break
      case 'audio': text = tr('[音频]', '[Audio]'); break
      case 'emoji':
      case 'sticker': text = tr('[表情]', '[Sticker]'); break
      case 'file': text = tr('[文件]', '[File]'); break
      case 'link':
      case 'official_account':
      case 'article': text = tr('[链接]', '[Link]'); break
      case 'miniapp':
      case 'mini_app': text = tr('[小程序]', '[Mini Program]'); break
      case 'chat_histroy':
      case 'chat_history': text = tr('[聊天记录]', '[Chat History]'); break
      case 'location': text = tr('[位置]', '[Location]'); break
      case 'contact': text = tr('[名片]', '[Contact Card]'); break
      case 'red_packet': text = tr('[红包]', '[Red Packet]'); break
      case 'transfer': text = tr('[转账]', '[Transfer]'); break
      case 'video_channel':
      case 'video_account': text = tr('[视频号]', '[Channels]'); break
      case 'solitaire': text = tr('[接龙]', '[Group Note]'); break
      case 'quote': text = tr('[引用消息]', '[Quoted Message]'); break
      case 'revoke_notice': text = tr('撤回了一条消息', 'Recalled a message'); break
      default: text = tr('[消息]', '[Message]'); break
    }
  }
  if (type === 'system' || type === 'revoke_notice') return {text}
  if (contact.lastDirection === 'outgoing') {
    return {sender: tr('我', 'You'), text}
  }
  if (contact.kind === 'group') {
    const sender = (contact.lastSenderName || '').trim()
    if (sender && sender !== contact.wxId && sender !== contact.name) {
      return {sender, text}
    }
  }
  return {text}
}

export function formatConversationPreview(contact: Pick<Contact, 'wxId' | 'name' | 'nickname' | 'kind' | 'lastActivity' | 'lastBody' | 'lastType' | 'lastDirection' | 'lastSenderName'>): string {
  const {sender, text} = splitConversationPreview(contact)
  return sender ? `${sender}: ${text}` : text
}
export interface MediaFile {id: string; name: string; kind: string; mime: string; size: number}
export interface CachedSticker {
  md5: string
  totalLen: number
  attachmentId: string
  mime: string
  width: number
  height: number
  label: string
  favorite: boolean
  source: string
  wechatMd5Verified: boolean
  useCount: number
  createdAt: number
  lastUsedAt: number
}
export interface TransferProgress {loaded: number; total: number | null; percent: number | null}
export interface AiReplyResult {
  ok: boolean
  mode?: 'reply' | 'analyze'
  suggestion: string
  suggestions?: string[]
  model?: string
  contextLimit?: number
  historyCount?: number
  supportsVision?: boolean
  visionUsed?: boolean
  imageCount?: number
  docCount?: number
}
export interface AiStatusResult {
  ok: boolean
  configured: boolean
  apiUrl: string
  model: string
  contextLimit: number
  supportsVision?: boolean
}
export interface MomentPhoto {
  type?: string
  url?: string
  thumb?: string
}
export interface MomentVideo {
  type?: string
  url?: string
  thumb?: string
  duration?: number
}
export interface MomentLike {
  username?: string
  name: string
  time?: number
}
export interface MomentComment {
  id?: number
  username?: string
  name: string
  content: string
  replyToName?: string
  time?: number
}
export interface MomentItem {
  id: string
  username: string
  name: string
  time: number
  text: string
  title?: string
  likes: number
  comments: number
  likeList?: MomentLike[]
  commentList?: MomentComment[]
  photoCount: number
  videoCount?: number
  photos?: MomentPhoto[]
  videos?: MomentVideo[]
  savedPhotos?: number[]
  savedVideos?: {index: number; hasThumb: boolean}[]
  source?: 'live' | 'saved'
}
export interface ContactProfileInfo {
  ok: boolean
  wxId: string
  nickname: string
  remark: string
  alias: string
  sex: number
  region: string
  signature: string
  description: string
  savedMomentsCount: number
  dailyMomentsEnabled: boolean
}
export interface MomentsArchiveResult {
  ok: boolean
  total: number
  added: number
  savedPhotos: number
  savedVideos?: number
  complete: boolean
}
export interface SavedMomentContact {
  wxId: string
  name: string
  count: number
  latestTime: number
  savedPhotoCount: number
  dailyEnabled: boolean
}
export interface MomentsPage {
  ok: boolean
  items: MomentItem[]
  nextMaxId: string
  md5: string
  tip?: string
}
export interface SavedMomentsPage {
  ok: boolean
  items: MomentItem[]
  contacts: SavedMomentContact[]
  total: number
  offset: number
  hasMore: boolean
}
export interface TranscriptAttachment {path: string; id: string; type: string; name?: string; title?: string; size?: number}
export interface Transcript {
  path: string
  title: string
  content: string
  entries?: {id: string; sender: string; time: string; type: string; text: string; attachmentId?: string; nestedId?: string; url?: string}[]
  attachments: TranscriptAttachment[]
  children: Transcript[]
  truncated: boolean
}
export interface Article {title?:string;description?:string;url?:string;coverPath?:string}
export interface RedPacketResult {state:'ready'|'opening'|'received'|'unavailable'|'unknown';canOpen:boolean;amountFen?:number;reason?:string;confirmation?:string}
export interface ChatMessage {
  id: number
  requestId?: string
  wxId: string
  remoteId?: string
  senderId?: string
  senderName?: string
  senderDisplayName?: string
  senderHasAvatar?: boolean
  body: string
  bodyFormat?: string
  direction: 'incoming' | 'outgoing'
  type: string
  status: string
  timestamp: number
  attachmentId?: string
  telegramStatus: string
  revokeTelegramStatus?: string
  telegramTracked?: boolean
  revokeStatus?: string
  canRevoke?: boolean
  revokeDeadline?: number
  revokeUnavailableReason?: string
  details?: {
    title?: string; description?: string; url?: string; coverPath?:string; mime?: string; size?: number
    wxId?: string; alias?: string; province?: string; city?: string; avatarUrl?: string
    cardKind?: 'person' | 'official' | 'enterprise'; canAddFriend?: boolean
    articles?: Article[]
    redPacket?: {title:string;coverPath?:string;canOpen:boolean}
    videoAccount?: {nickname?: string; description?: string; durationSec?: number; isLive?: boolean; coverPath?: string; canPlay?: boolean}
    durationSec?: number
    durationMs?: number
    canTranscribe?: boolean
    transcriptText?: string
    replyTo?: {id?: number; remoteId: string; wxId?: string; name?: string; preview?: string; type?: string}
    attachmentUnavailable?: boolean
  } | null
  transcript?: Transcript
  transcriptAttachments?: TranscriptAttachment[]
}
export interface MessageUpdates {messages: ChatMessage[]; serverTime: number}
export interface HistoryPage extends MessageUpdates {hasMore: boolean; before: number}
export interface ContactsPage {contacts: Contact[]; hasMore: boolean; offset: number; directoryAvailable: boolean; counts?: ContactCounts; total?: number; countsScope?: 'cached'}
interface TelegramPollingStatus {
  state:'starting'|'healthy'|'retrying'|'stalled'|'stopped'; healthy:boolean; inFlight:boolean
  lastAttemptAt:number|null; lastSuccessAt:number|null; lastFailureAt:number|null
  lastError:string|null; consecutiveFailures:number; lastDurationMs:number|null; requestTimeoutMs:number
}
export interface MessageStatus {available: boolean; wechatOnline: boolean; wechatAuthAvailable?: boolean; telegramOnline?: boolean; telegramEnabled?: boolean; mode?: string; telegramPolling?:TelegramPollingStatus; directoryAvailable: boolean; demo?: boolean}
export interface WechatAuthStatus {
  online: boolean
  wxid?: string | null
  nickname?: string | null
  deviceType: string
  deviceName?: string | null
  supportedDeviceTypes: string[]
  hasSavedSession: boolean
  state: 'idle' | 'qr_ready' | 'scanned' | 'logged_in' | 'expired' | 'cancelled' | 'error' | string
  qrDataUrl?: string | null
  expiresAt?: number | null
  message?: string | null
}
export interface TelegramAuthStatus {
  enabled: boolean
  botConnected: boolean
  botId?: number | null
  botUsername?: string | null
  botError?: string | null
  mtprotoConfigured: boolean
  mtprotoReady: boolean
  userAuthorized: boolean
  userSummary?: string | null
  step: 'idle' | 'awaiting_code' | 'awaiting_password' | 'authorized' | string
  passwordHint?: string | null
  message?: string | null
}
export interface Member {wxId: string; name: string; nickname: string; displayName: string; hasAvatar: boolean}
export interface MembersPage {members: Member[]; hasMore: boolean; offset: number; total: number}
export interface RoomManagementInfo {
  roomWxId: string
  selfWxId: string
  name: string
  ownerWxId: string
  isOwner: boolean
  isAdmin: boolean
  memberCount: number
  announcement: string
  announcementEditor: string
  announcementPublishTime: number
}
export interface SendMessage {
  wxId: string
  body: string
  requestId: string
  attachmentId?: string
  replyToId?: number
  mentions?: {memberIds?: string[]; all?: boolean; inline?: boolean}
}

const query = (values: Record<string, string | number | boolean>) => new URLSearchParams(Object.entries(values).map(([key, value]) => [key, String(value)]))
export const messagesApi = {
  status: (token: string, signal?: AbortSignal) => request<MessageStatus>('/api/messages/status', token, {signal}),
  contacts: async (token: string, q = '', kind = 'all', offset = 0, signal?: AbortSignal, order?: 'letter') => {
    const page = await request<ContactsPage>(`/api/contacts?${query({q, kind, offset})}${order === 'letter'?'&order=letter':''}`, token, {signal,cache:'no-store'})
    let shiftedFilehelper = false
    const contacts = page.contacts.map(contact => {
      if (contact.wxId !== 'filehelper') return contact
      const wasUnknown = !contact.category || contact.category === 'unknown'
      if (wasUnknown) shiftedFilehelper = true
      const fallbackName = tr('文件传输助手', 'File Transfer')
      const name = !contact.name || contact.name.toLowerCase() === 'filehelper' ? fallbackName : contact.name
      const nickname = !contact.nickname || contact.nickname.toLowerCase() === 'filehelper' ? fallbackName : contact.nickname
      return {
        ...contact,
        name,
        nickname,
        category: wasUnknown ? 'person' as ContactCategory : contact.category,
      }
    })
    const counts = shiftedFilehelper && page.counts
      ? {
          ...page.counts,
          person: (page.counts.person || 0) + 1,
          unknown: Math.max(0, (page.counts.unknown || 0) - 1),
        }
      : page.counts
    return {...page, contacts, counts}
  },
  officialMenu: (token: string, wxId: string, signal?: AbortSignal) =>
    request<OfficialMenuResult>(`/api/contacts/menu?${query({wxId})}`, token, {signal}),
  resolveH5: (token: string, url: string, wxId?: string, signal?: AbortSignal) =>
    request<H5ResolveResult>('/api/h5/resolve', token, {
      method: 'POST',
      body: JSON.stringify({url, ...(wxId ? {wxId} : {})}),
      signal,
    }),
  history: (token: string, wxId: string, q = '', before = 0, signal?: AbortSignal) =>
    request<HistoryPage>(`/api/messages?${query({wxId, q, before})}`, token, {signal}),
  updates: (token: string, wxId: string, ids: number[], signal?: AbortSignal, q = '') => {
    const valid = [...new Set(ids.filter(id => Number.isSafeInteger(id) && id > 0))]
    if (!valid.length || valid.length > 100) throw new Error(tr('消息更新每次需要 1–100 个有效 ID。', 'Message updates require 1–100 valid IDs per request.'))
    return request<MessageUpdates>(`/api/messages/updates?${query({wxId, ids: valid.join(','), q})}`, token, {signal})
  },
  locate: (token: string, wxId: string, target: {id?: number; remoteId?: string}, signal?: AbortSignal) =>
    request<HistoryPage & {targetId: number; hasNewer: boolean}>(`/api/messages/locate?${query({wxId, ...(target.id ? {id: target.id} : {}), ...(target.remoteId ? {remoteId: target.remoteId} : {})})}`, token, {signal}),
  members: (token: string, wxId: string, q = '', offset = 0, refresh = false, signal?: AbortSignal) =>
    request<MembersPage>(`/api/groups/members?${query({wxId, q, offset, refresh})}`, token, {signal}),
  groupInfo: (token: string, wxId: string, signal?: AbortSignal) =>
    request<RoomManagementInfo>(`/api/groups/info?${query({wxId})}`, token, {signal}),
  createGroup: (token: string, memberWxIds: string[], name = '') =>
    request<{roomWxId: string; name: string; memberWxIds: string[]}>('/api/groups/create', token, {
      method: 'POST',
      body: JSON.stringify({memberWxIds, ...(name.trim() ? {name: name.trim()} : {})}),
    }),
  inviteGroupMembers: (token: string, wxId: string, memberWxIds: string[]) =>
    request<{roomWxId: string; memberWxIds: string[]; mode: 'added' | 'invited'}>('/api/groups/invite', token, {
      method: 'POST',
      body: JSON.stringify({wxId, memberWxIds}),
    }),
  renameGroup: (token: string, wxId: string, name: string) =>
    request<{roomWxId: string; name: string}>('/api/groups/name', token, {
      method: 'PATCH',
      body: JSON.stringify({wxId, name}),
    }),
  setGroupAnnouncement: (token: string, wxId: string, announcement: string) =>
    request<{roomWxId: string; announcement: string}>('/api/groups/announcement', token, {
      method: 'PATCH',
      body: JSON.stringify({wxId, announcement}),
    }),
  setRemark: (token: string, wxId: string, value: string) =>
    request<{ok: boolean; wxId: string; remark: string}>('/api/contacts/remark', token, {
      method: 'PATCH',
      body: JSON.stringify({wxId, value}),
    }),
  setGroupNickname: (token: string, wxId: string, value: string) =>
    request<{ok: boolean}>('/api/groups/nickname', token, {
      method: 'PATCH',
      body: JSON.stringify({wxId, value}),
    }),
  createSolitaire: (token: string, wxId: string, title: string, first: string, tail?: string) =>
    request<{ok: boolean; outcome: 'joined' | 'unknown'; title?: string; remoteId?: string}>('/api/groups/solitaire', token, {
      method: 'POST',
      body: JSON.stringify({wxId, title, first, ...(tail ? {tail} : {})}),
    }),
  joinSolitaire: (token: string, body: {wxId: string; messageId?: number; remoteId?: string; entry?: string}) =>
    request<{ok: boolean; outcome: 'joined' | 'unknown'; entry?: string; title?: string; remoteId?: string}>('/api/groups/solitaire/join', token, {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  sendLocation: (token: string, wxId: string, latitude: number, longitude: number, title = '', address = '') =>
    request<{ok: boolean; message?: ChatMessage}>('/api/messages/location', token, {
      method: 'POST',
      body: JSON.stringify({wxId, latitude, longitude, title, address}),
    }),
  aiStatus: (token: string, signal?: AbortSignal) =>
    request<AiStatusResult>('/api/ai/status', token, {signal, cache: 'no-store'}),
  aiSetContext: (token: string, limit: number) =>
    request<{ok: boolean; contextLimit: number}>('/api/ai/context', token, {
      method: 'PATCH',
      body: JSON.stringify({limit}),
    }),
  aiReply: (
    token: string,
    wxId: string,
    prompt = '',
    limit?: number,
    signal?: AbortSignal,
    options?: {mode?: 'auto' | 'reply' | 'analyze'; focusMessageId?: number},
  ) =>
    request<AiReplyResult>('/api/ai/reply', token, {
      method: 'POST',
      signal,
      body: JSON.stringify({
        wxId,
        prompt,
        ...(limit ? {limit} : {}),
        ...(options?.mode && options.mode !== 'auto' ? {mode: options.mode} : {}),
        ...(options?.focusMessageId ? {focusMessageId: options.focusMessageId} : {}),
      }),
    }),
  moments: (token: string, options?: {wxId?: string; maxId?: string; md5?: string; signal?: AbortSignal}) => {
    const params: Record<string, string | number | boolean> = {}
    if (options?.wxId) params.wxId = options.wxId
    if (options?.maxId && options.maxId !== '0') params.maxId = options.maxId
    if (options?.md5) params.md5 = options.md5
    const qs = Object.keys(params).length ? `?${query(params)}` : ''
    return request<MomentsPage>(`/api/moments${qs}`, token, {signal: options?.signal, cache: 'no-store'})
  },
  savedMoments: (token: string, options?: {wxId?: string; q?: string; offset?: number; limit?: number; signal?: AbortSignal}) => {
    const params: Record<string, string | number | boolean> = {}
    if (options?.wxId) params.wxId = options.wxId
    if (options?.q?.trim()) params.q = options.q.trim()
    if (options?.offset) params.offset = options.offset
    if (options?.limit) params.limit = options.limit
    const qs = Object.keys(params).length ? `?${query(params)}` : ''
    return request<SavedMomentsPage>(`/api/moments/saved${qs}`, token, {signal: options?.signal, cache: 'no-store'})
  },
  momentPhotoPath: (wxId: string, postId: string, index: number) =>
    `/api/moments/photo/${encodeURIComponent(wxId)}/${encodeURIComponent(postId)}/${index}`,
  momentVideoPath: (wxId: string, postId: string, index: number) =>
    `/api/moments/video/${encodeURIComponent(wxId)}/${encodeURIComponent(postId)}/${index}`,
  momentVideoThumbPath: (wxId: string, postId: string, index: number) =>
    `/api/moments/video-thumb/${encodeURIComponent(wxId)}/${encodeURIComponent(postId)}/${index}`,
  momentMediaProxyPath: (url: string) => `/api/moments/media?${query({url})}`,
  archiveMoments: (token: string, wxId: string) =>
    request<MomentsArchiveResult>('/api/moments/archive', token, {
      method: 'POST',
      body: JSON.stringify({wxId}),
    }),
  setMomentsDaily: (token: string, wxId: string, enabled: boolean) =>
    request<{ok: boolean; wxId: string; enabled: boolean}>('/api/moments/daily', token, {
      method: 'PATCH',
      body: JSON.stringify({wxId, enabled}),
    }),
  contactProfile: (token: string, wxId: string, signal?: AbortSignal) =>
    request<ContactProfileInfo>(`/api/contacts/profile?${query({wxId})}`, token, {signal, cache: 'no-store'}),
  commentMoment: (token: string, id: string, content: string, commentType: 1 | 2) =>
    request<{ok: boolean}>('/api/moments/comment', token, {
      method: 'POST',
      body: JSON.stringify({id, content, comment_type: commentType}),
    }),
  quitGroup: (token: string, wxId: string) =>
    request<{roomWxId: string}>('/api/groups/quit', token, {
      method: 'POST',
      body: JSON.stringify({wxId, confirm: true}),
    }),
  deleteFriend: (token: string, wxId: string) =>
    request<{wxId: string}>('/api/contacts/delete', token, {
      method: 'POST',
      body: JSON.stringify({wxId, confirm: true}),
    }),
  blacklist: (token: string, signal?: AbortSignal) =>
    request<{blacklist: BlacklistEntry[]}>('/api/blacklist', token, {signal, cache: 'no-store'}),
  addBlacklist: (token: string, entry: Pick<BlacklistEntry, 'wxid' | 'name' | 'kind'> & Partial<BlacklistEntry>) =>
    request<{ok: boolean; entry: BlacklistEntry}>('/api/blacklist', token, {
      method: 'POST',
      body: JSON.stringify({
        wxid: entry.wxid,
        name: entry.name,
        kind: entry.kind,
        note: entry.note ?? '',
        source: entry.source ?? 'webui',
        created_at: entry.created_at ?? 0,
        updated_at: entry.updated_at ?? 0,
      }),
    }),
  removeBlacklist: (token: string, wxId: string) =>
    request<{ok: boolean; deleted: boolean}>(`/api/blacklist/${encodeURIComponent(wxId)}`, token, {
      method: 'DELETE',
    }),
  addFriendFromCard: (token: string, messageId: number, greeting = '') =>
    request<{ok: boolean; wxId: string; nickname?: string}>('/api/contacts/add-from-card', token, {
      method: 'POST',
      body: JSON.stringify({messageId, ...(greeting.trim() ? {greeting: greeting.trim()} : {})}),
    }),
  friendRequests: (token: string, signal?: AbortSignal) =>
    request<{requests: PendingFriendRequest[]}>('/api/friend-requests', token, {signal, cache: 'no-store'}),
  acceptFriendRequest: (token: string, frToken: string) =>
    request<{ok: boolean; wxId?: string; nickname?: string}>(`/api/friend-requests/${encodeURIComponent(frToken)}/accept`, token, {
      method: 'POST',
      body: '{}',
    }),
  dismissFriendRequest: (token: string, frToken: string) =>
    request<{ok: boolean}>(`/api/friend-requests/${encodeURIComponent(frToken)}/dismiss`, token, {
      method: 'POST',
      body: '{}',
    }),
  wechatAuthStatus: (token: string, signal?: AbortSignal) =>
    request<WechatAuthStatus>('/api/wechat/auth/status', token, {signal, cache: 'no-store'}),
  wechatStartQr: (token: string, options?: {deviceType?: string; force?: boolean}) =>
    request<WechatAuthStatus>('/api/wechat/auth/qr', token, {
      method: 'POST',
      body: JSON.stringify(options || {}),
    }),
  wechatCancelQr: (token: string) =>
    request<WechatAuthStatus>('/api/wechat/auth/cancel', token, {method: 'POST', body: '{}'}),
  wechatRelogin: (token: string) =>
    request<WechatAuthStatus>('/api/wechat/auth/relogin', token, {method: 'POST', body: '{}'}),
  wechatLogout: (token: string) =>
    request<WechatAuthStatus>('/api/wechat/auth/logout', token, {method: 'POST', body: '{}'}),
  telegramAuthStatus: (token: string, signal?: AbortSignal) =>
    request<TelegramAuthStatus>('/api/telegram/auth/status', token, {signal, cache: 'no-store'}),
  telegramRequestCode: (token: string, phone: string) =>
    request<TelegramAuthStatus>('/api/telegram/auth/code', token, {
      method: 'POST',
      body: JSON.stringify({phone}),
    }),
  telegramSubmitCode: (token: string, code: string) =>
    request<TelegramAuthStatus>('/api/telegram/auth/verify', token, {
      method: 'POST',
      body: JSON.stringify({code}),
    }),
  telegramSubmitPassword: (token: string, password: string) =>
    request<TelegramAuthStatus>('/api/telegram/auth/password', token, {
      method: 'POST',
      body: JSON.stringify({password}),
    }),
  telegramCancelLogin: (token: string) =>
    request<TelegramAuthStatus>('/api/telegram/auth/cancel', token, {method: 'POST', body: '{}'}),
  telegramLogout: (token: string) =>
    request<TelegramAuthStatus>('/api/telegram/auth/logout', token, {method: 'POST', body: '{}'}),
  send: (token: string, body: SendMessage) => request<ChatMessage>('/api/messages', token, {method: 'POST', body: JSON.stringify(body)}),
  forward: (
    token: string,
    body: {
      targetWxIds: string[]
      messageIds: number[]
      mode: 'single' | 'merged'
      title?: string
      note?: string
    },
  ) =>
    request<ForwardResponse>('/api/messages/forward', token, {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  redPacket: (token:string,id:number) => request<RedPacketResult>(`/api/messages/${id}/red-packet`,token),
  openRedPacket: (token:string,id:number,confirmation:string) => request<RedPacketResult>(`/api/messages/${id}/red-packet`,token,{method:'POST',body:JSON.stringify({confirm:true,confirmation})}),
  sync: (token: string, id: number, confirm = false) => request<{id: number; telegramStatus: string; revokeTelegramStatus?: string}>(`/api/messages/${id}/sync`, token, {method: 'POST', body: JSON.stringify({confirm})}),
  transcribe: (token: string, id: number, force = false) => request<{id: number; text: string; provider: string}>(`/api/messages/${id}/transcribe`, token, {method: 'POST', body: JSON.stringify({force})}),
  revoke: (token: string, id: number, requestId: string, confirmUncertain = false) =>
    request<{id: number; revokeStatus: string; revokeTelegramStatus: string}>(`/api/messages/${id}/revoke`, token, {method: 'POST', body: JSON.stringify({requestId, confirm: true, confirmUncertain})}),
  media: (token: string, id: number, signal?: AbortSignal) => request<MediaFile>(`/api/media/message/${id}`, token, {signal}),
  transcriptMedia: (token: string, id: number, path: string, attachment: string, signal?: AbortSignal) =>
    request<MediaFile>(`/api/media/transcript/${id}?${query({path, id: attachment})}`, token, {signal}),
  stickers: (token: string, options?: {q?: string; filter?: 'all' | 'favorites' | 'recent'}, signal?: AbortSignal) => {
    const params: Record<string, string> = {}
    if (options?.q) params.q = options.q
    if (options?.filter) params.filter = options.filter
    const qs = query(params)
    return request<{stickers: CachedSticker[]; total: number}>(`/api/stickers${qs ? `?${qs}` : ''}`, token, {signal, cache: 'no-store'})
  },
  syncStickersHistory: (token: string) =>
    request<{ok: boolean; imported: number; total: number; stickers: CachedSticker[]}>('/api/stickers/sync-history', token, {method: 'POST', body: '{}'}),
  saveStickerFromMessage: (token: string, messageId: number) =>
    request<{ok: boolean; sticker: CachedSticker}>(`/api/stickers/from-message/${messageId}`, token, {method: 'POST', body: '{}'}),
  uploadSticker: async (token: string, file: File, label = ''): Promise<{ok: boolean; sticker: CachedSticker}> => {
    if (!file.size) throw new Error(tr('文件为空。', 'File is empty.'))
    if (file.size > 5 * 1024 * 1024) throw new Error(tr('表情文件不能超过 5 MB。', 'Sticker cannot exceed 5 MB.'))
    const params: Record<string, string> = {name: file.name}
    if (label.trim()) params.label = label.trim()
    return request<{ok: boolean; sticker: CachedSticker}>(
      `/api/stickers/upload?${query(params)}`,
      token,
      {
        method: 'POST',
        headers: {'Content-Type': 'application/octet-stream'},
        body: file,
      },
    )
  },
  updateSticker: (token: string, md5: string, patch: {favorite?: boolean; label?: string}) =>
    request<{ok: boolean; sticker: CachedSticker}>(`/api/stickers/${encodeURIComponent(md5)}`, token, {
      method: 'PATCH',
      body: JSON.stringify(patch),
    }),
  deleteSticker: (token: string, md5: string) =>
    request<{ok: boolean; md5: string}>(`/api/stickers/${encodeURIComponent(md5)}`, token, {method: 'DELETE'}),
  sendSticker: (token: string, body: {wxId: string; md5: string; requestId: string}) =>
    request<ChatMessage>('/api/stickers/send', token, {method: 'POST', body: JSON.stringify(body)}),
  upload: (
    token: string,
    file: File,
    voice: boolean,
    options?: {onProgress?: (progress: TransferProgress) => void; signal?: AbortSignal},
  ): Promise<MediaFile> => {
    if (!file.size) return Promise.reject(new Error(tr('文件为空。', 'File is empty.')))
    if (file.size > 50 * 1024 * 1024) return Promise.reject(new Error(tr('文件不能超过 50 MB。', 'File cannot exceed 50 MB.')))
    return new Promise((resolve, reject) => {
      const xhr = new XMLHttpRequest()
      const signal = options?.signal
      const onProgress = options?.onProgress
      let lastEmit = 0
      const emit = (loaded: number, total: number, force = false) => {
        if (!onProgress) return
        const now = performance.now()
        if (!force && now - lastEmit < 50 && loaded < total) return
        lastEmit = now
        const effectiveTotal = total > 0 ? total : file.size
        const percent = effectiveTotal > 0 ? Math.min(100, Math.round((loaded / effectiveTotal) * 100)) : null
        onProgress({loaded, total: effectiveTotal > 0 ? effectiveTotal : null, percent})
      }
      const onAbort = () => xhr.abort()
      if (signal) {
        if (signal.aborted) {
          reject(new DOMException('Aborted', 'AbortError'))
          return
        }
        signal.addEventListener('abort', onAbort, {once: true})
      }
      const cleanup = () => signal?.removeEventListener('abort', onAbort)
      xhr.open('POST', `/api/media?${query({name: file.name, type: voice ? 'voice' : 'auto'})}`)
      xhr.setRequestHeader('Authorization', `Bearer ${token}`)
      xhr.setRequestHeader('Accept-Language', getLocale())
      xhr.setRequestHeader('Content-Type', 'application/octet-stream')
      xhr.responseType = 'text'
      xhr.upload.onprogress = event => {
        const total = event.lengthComputable && event.total > 0 ? event.total : file.size
        emit(event.loaded, total, event.loaded >= total)
      }
      xhr.upload.onload = () => emit(file.size, file.size, true)
      xhr.onabort = () => {
        cleanup()
        reject(new DOMException('Aborted', 'AbortError'))
      }
      xhr.onerror = () => {
        cleanup()
        reject(new ApiError(tr('无法连接服务，请检查网络。', 'Unable to connect to the server. Please check your network.'), 'networkError', 0))
      }
      xhr.onload = () => {
        cleanup()
        let body: Record<string, unknown> = {}
        try {
          body = xhr.responseText ? JSON.parse(xhr.responseText) : {}
        } catch {
          body = {}
        }
        if (xhr.status < 200 || xhr.status >= 300) {
          let fallback = 'uploadFailed'
          if (xhr.status === 401) fallback = 'unauthorized'
          else if (xhr.status === 413) fallback = 'mediaTooLarge'
          const code = typeof body?.error === 'string' && body.error ? body.error : fallback
          reject(new ApiError(code, code, xhr.status))
          return
        }
        if (!body || typeof body.id !== 'string') {
          reject(new ApiError('uploadFailed', 'uploadFailed', xhr.status))
          return
        }
        resolve(body as unknown as MediaFile)
      }
      emit(0, file.size, true)
      xhr.send(file)
    })
  },
  blob: async (
    token: string,
    path: string,
    signal?: AbortSignal,
    options?: {onProgress?: (progress: TransferProgress) => void; totalHint?: number},
  ) => {
    let response: Response
    try {
      response = await fetch(path, {headers: {Authorization: `Bearer ${token}`, 'Accept-Language': getLocale()}, signal})
    } catch (e) {
      if (e instanceof DOMException && e.name === 'AbortError') throw e
      throw new ApiError(tr('无法连接服务，请检查网络。', 'Unable to connect to the server. Please check your network.'), 'networkError', 0)
    }
    if (!response.ok) {
      const body = await response.json().catch(() => ({}))
      const fallback = response.status === 401 ? 'unauthorized' : 'mediaMissing'
      const code = typeof body?.error === 'string' && body.error ? body.error : fallback
      throw new ApiError(code, code, response.status)
    }
    const onProgress = options?.onProgress
    if (!onProgress || !response.body) {
      return response.blob()
    }
    const headerLen = Number(response.headers.get('Content-Length') || 0)
    let total: number | null = null
    if (headerLen > 0) total = headerLen
    else if (options?.totalHint && options.totalHint > 0) total = options.totalHint
    const contentType = response.headers.get('Content-Type') || ''
    const reader = response.body.getReader()
    const chunks: BlobPart[] = []
    let loaded = 0
    let lastEmit = 0
    const emit = (force = false) => {
      const now = performance.now()
      if (!force && now - lastEmit < 50) return
      lastEmit = now
      const percent = total ? Math.min(100, Math.round((loaded / total) * 100)) : null
      onProgress({loaded, total, percent})
    }
    emit(true)
    try {
      for (;;) {
        const {done, value} = await reader.read()
        if (done) break
        if (value) {
          chunks.push(value as unknown as BlobPart)
          loaded += value.byteLength
          emit(false)
        }
      }
    } catch (e) {
      if (e instanceof DOMException && e.name === 'AbortError') throw e
      throw new ApiError(tr('无法连接服务，请检查网络。', 'Unable to connect to the server. Please check your network.'), 'networkError', 0)
    }
    emit(true)
    return new Blob(chunks, contentType ? {type: contentType} : undefined)
  },
}

const errors: Record<string, [string, string]> = {
  networkError: ['无法连接服务，请检查网络。', 'Unable to connect to the server. Please check your network.'],
  requestPending: ['上一条请求正在提交或等待回执。请先查看聊天记录，避免重复发送。', 'Previous request is still being submitted or awaiting receipt. Check chat history before retrying.'],
  requestAlreadyProcessed: ['这条请求已经处理过，请在聊天记录中确认结果。', 'This request was already processed. Please check the chat history.'],
  invalidMessageCombination: ['请分开发送文字和附件，引用消息不能同时带附件或艾特。', 'Send text and attachments separately; quoted replies cannot include attachments or mentions.'],
  invalidMentions: ['请重新选择群成员。不能同时艾特所有人和个别成员。', 'Please reselect group members. Cannot mention @all and specific members together.'],
  revokeUncertain: ['上次撤回结果尚未确认，请先核对微信。', 'Previous recall status is unconfirmed. Please check WeChat first.'],
  revokeUnknown: ['上次撤回结果尚未确认，请先核对微信。', 'Previous recall status is unconfirmed. Please check WeChat first.'],
  revokeAlreadyAttempted: ['这条消息已尝试撤回，请先在微信里确认结果。', 'Recall was already attempted for this message. Please check WeChat.'],
  revokeUnavailable: ['缺少微信回执或已超过可撤回时间。', 'Missing WeChat receipt or past the recall time limit.'],
  revokeExpired: ['已超过微信可撤回时间限制。', 'Past the WeChat recall time window.'],
  revokeOwnOnly: ['仅支持撤回自己发送的消息。', 'Only your own sent messages can be recalled.'],
  revokeRejected: ['微信拒绝了撤回请求，可能已超时或不支持撤回。', 'WeChat rejected the recall request; it may have expired or is unsupported.'],
  syncUnavailable: ['当前消息或会话不支持同步。', 'Sync is not supported for this message or conversation.'],
  automaticGroupCreationDisabled: ['已关闭自动建群，且该会话尚未绑定 Telegram 群组或话题。', 'Automatic group creation is disabled and this chat is not bound to a Telegram group or topic.'],
  syncMediaTooLarge: ['附件超过手动同步的 45 MiB 限制，请使用原消息的文件转发。', 'Attachment exceeds the 45 MiB manual sync limit. Forward the file from the original message instead.'],
  redPacketUnavailable: ['红包已失效、原始数据不足或不属于当前微信账号，请在微信查看。', 'Red packet expired, missing metadata, or belongs to another account. Please check in WeChat.'],
  redPacketConfirmationExpired: ['确认已过期，请重新查看红包后确认。', 'Confirmation expired. Please open the red packet again to confirm.'],
  coverUnavailable: ['封面图暂不可用。', 'Cover image is unavailable.'],
  avatarUnavailable: ['头像暂不可用。', 'Avatar is unavailable.'],
  voiceTranscribeFailed: ['语音转文字失败，请稍后重试。', 'Voice transcription failed. Please try again later.'],
  voiceTranscribeUnavailable: ['当前语音暂不支持转文字或原消息已过期。', 'Transcription is unavailable for this voice message or it has expired.'],
  tencentAsrNotConfigured: ['未配置腾讯云 ASR 密钥，可在设置中改用微信原生引擎或填写密钥。', 'Tencent ASR credentials are not configured. Switch to native WeChat engine or fill in the keys in Settings.'],
  videoAccountUnavailable: ['视频号内容暂不可用，请在微信客户端查看。', 'Channels video is unavailable here. Please view it in WeChat.'],
  demoReadOnly: ['演示模式不支持上传附件或修改服务配置；可以预览示例附件、模拟发送文字。', 'Demo mode is read-only for uploads and config changes; you can preview sample media and send test text.'],
  demoLimit: ['本次演示消息已达上限，请重启 dev:webui 重置。', 'Demo message limit reached. Restart dev:webui to reset.'],
  wechatOffline: ['微信未连接，暂时无法发送。', 'WeChat is offline. Unable to send right now.'],
  messagesUnavailable: ['消息服务未连接。', 'Messaging service is unavailable.'],
  telegramOffline: ['Telegram 未连接。', 'Telegram is offline.'],
  sendQueueFull: ['发送队列已满，请稍后重试。', 'Send queue is full. Please try again shortly.'],
  mediaMissing: ['附件暂不可用。', 'Attachment is unavailable.'],
  downloadTooLarge: ['附件超过下载限制。', 'Attachment exceeds the download size limit.'],
  invalidTranscriptReference: ['聊天记录附件引用无效。', 'Invalid chat history attachment reference.'],
  emptyMedia: ['上传的文件为空。', 'Uploaded file is empty.'],
  messageMissing: ['消息不存在。', 'Message not found.'],
  invalidRequestId: ['请求标识格式无效，请刷新页面后重试。', 'Invalid request ID. Please refresh and try again.'],
  mediaTooLarge: ['文件不能超过 50 MB。', 'File cannot exceed 50 MB.'],
  invalidVoiceFormat: ['请选择音频文件。', 'Please select an audio file.'],
  recipientMissing: ['联系人不存在。', 'Recipient not found.'],
  syncUncertain: ['同步结果未知，重试可能重复。', 'Sync outcome is uncertain; retrying may cause duplicates.'],
  telegramQueued: ['消息正在同步。', 'Message is currently syncing to Telegram.'],
  messageExcluded: ['此消息不参与同步。', 'This message is excluded from sync.'],
  messageNotSubmitted: ['消息尚未发送成功。', 'Message has not been delivered yet.'],
  requestConflict: ['请求内容冲突，请刷新后重试。', 'Request conflict. Please refresh and try again.'],
  groupMembersUnavailable: ['无法获取群成员。', 'Unable to load group members.'],
  mentionMemberMissing: ['群成员已变更，请重新选择。', 'Group member list changed. Please reselect.'],
  mentionTextTooLong: ['带艾特的消息正文过长，请精简后再试。', 'Message with mentions is too long. Please shorten it.'],
  mentionsTextOnly: ['艾特成员仅支持文字消息。', 'Mentions are only supported on text messages.'],
  mentionsGroupOnly: ['仅群聊支持艾特成员。', 'Mentions are only supported in group chats.'],
  mentionAllExclusive: ['不能同时艾特所有人和个别成员。', 'Cannot mention @all and individual members at the same time.'],
  attachmentTextSeparate: ['请分开发送文字和附件。', 'Please send text and attachments separately.'],
  quoteUnavailable: ['此消息无法引用。', 'This message cannot be quoted.'],
  quoteTextOnly: ['引用回复仅支持文字。', 'Quoted replies support text only.'],
  quoteWrongConversation: ['只能引用当前会话中的消息。', 'You can only quote messages from the current conversation.'],
  quoteMentionsUnsupported: ['引用消息不支持同时艾特成员。', 'Quoted replies cannot include mentions.'],
  unauthorized: ['访问令牌已失效，请重新登录。', 'Access token expired or invalid. Please sign in again.'],
  notRoomAdmin: ['权限不足：仅群主或群管理员可以修改群名称和群公告。', 'Permission denied: only the group owner or admins can edit the name or announcement.'],
  tooFewMembers: ['选择的好友人数不足（创建群聊至少需要 2 位好友）。', 'Select at least 2 friends to create a group.'],
  tooManyMembers: ['单次最多选择 40 位好友。', 'Select at most 40 friends at once.'],
  invalidMember: ['包含不支持的联系人。', 'Selection includes an unsupported contact.'],
  invalidRoom: ['当前不是有效的微信群聊。', 'Not a valid WeChat group chat.'],
  invalidFriend: ['仅支持删除普通微信好友。', 'Only regular WeChat friends can be deleted.'],
  invalidCard: ['无法解析该名片信息。', 'Unable to parse this contact card.'],
  unsupportedCard: ['暂不支持直接添加该类型名片。', 'Adding this type of contact card is not supported.'],
  emptyName: ['群名称不能为空。', 'Group name cannot be empty.'],
  tooLong: ['输入内容超过长度限制。', 'Input exceeds the maximum length.'],
  manageFailed: ['微信管理操作失败，请稍后重试。', 'WeChat management action failed. Please try again.'],
  endpointUnsupported: ['当前 wx2tg-server 协议服务端不支持此接口，请升级服务端镜像。', 'Current wx2tg-server does not support this endpoint. Please upgrade the server image.'],
  aiNotConfigured: ['AI 尚未配置，请先前往「设置 → AI 与语音」填写 API 地址和密钥。', 'AI is not configured. Go to Settings → AI & Voice to set the API URL and key.'],
  aiBusy: ['已有 AI 请求正在生成，请稍候再试。', 'Another AI request is in progress. Please wait a moment.'],
  aiModelRequired: ['请先在设置中填写 AI 模型名称。', 'Please configure an AI model name in Settings first.'],
  aiInvalidURL: ['AI API 地址格式无效，请检查设置。', 'Invalid AI API URL. Please check Settings.'],
  aiUnauthorized: ['AI 服务拒绝了密钥或权限，请检查 API Key。', 'AI service rejected the API key or permissions.'],
  aiEndpointMissing: ['AI 接口地址不存在，请检查 API URL。', 'AI endpoint not found. Please check the API URL.'],
  aiRateLimited: ['AI 服务触发限流，请稍后再试。', 'AI service rate limit exceeded. Please try again later.'],
  aiRequestRejected: ['AI 服务拒绝了请求参数，请检查模型配置。', 'AI service rejected the request parameters. Check your model config.'],
  aiConnectionFailed: ['无法连接 AI 服务，请检查网络或 API 地址。', 'Unable to connect to the AI service. Check network or API URL.'],
  aiResponseTooLarge: ['AI 返回内容过长，请缩小上下文后重试。', 'AI response too large. Reduce the context limit and try again.'],
  aiInvalidResponse: ['AI 返回格式异常，请稍后重试。', 'Invalid response from AI service. Please try again.'],
  qrcodeUnavailable: ['获取微信二维码名片失败，请稍后重试。', 'Failed to fetch WeChat QR code. Please try again.'],
  wechatSendRejected: ['微信未受理本次发送（会话刚重连或当前对象不支持发言），请点击重试。', 'WeChat rejected the message (session may have reconnected or recipient cannot receive messages). Please retry.'],
  invalidUrl: ['网页链接格式无效。', 'Invalid URL format.'],
  blockedTargetUrl: ['不支持访问内网或受限地址。', 'Private or restricted network addresses are not allowed.'],
  blockedResolvedUrl: ['目标跳转地址受限，请直接复制链接打开。', 'Redirect target is restricted. Copy the link to open it directly.'],
  invalidSolitaire: ['用法：/solitaire 标题 | 首条内容 [| 尾注]', 'Usage: /solitaire title | first entry [| footer]'],
  solitaireRejected: ['微信拒绝了本次接龙请求，请检查内容后重试。', 'WeChat rejected the solitaire request. Please check the content and retry.'],
  invalidLocation: ['坐标无效，请使用：/location 纬度 经度 [名称] [地址]', 'Invalid coordinates. Use: /location lat lng [name] [address]'],
  stickerNotFound: ['表情包不存在或已被移除。', 'Sticker not found or already removed.'],
  notStickerMessage: ['该消息不是表情或图片，无法添加到表情包。', 'Only sticker or image messages can be saved to the sticker pack.'],
  unsupportedStickerFormat: ['仅支持 GIF / PNG / JPG / WebP 格式的表情图片。', 'Only GIF, PNG, JPG, and WebP images are supported as stickers.'],
  invalidMd5: ['表情标识格式无效。', 'Invalid sticker MD5.'],
  emptyUpload: ['上传的文件为空。', 'Uploaded file is empty.'],
  fileTooLarge: ['表情文件不能超过 5 MB。', 'Sticker cannot exceed 5 MB.'],
}
export interface PendingFriendRequest {
  token: string
  fromUsername: string
  nickname: string
  content: string
  scene: number
  createdAt: number
}

export function messageError(error: unknown) {
  if (error instanceof ApiError) {
    const pair = errors[error.code]
    const base = pair
      ? tr(pair[0], pair[1])
      : (error.message && error.message !== error.code
        ? error.message
        : tr('操作失败（{code}）。', 'Action failed ({code}).', {code: error.code}))
    return error.detail ? `${base} (${error.detail})` : base
  }
  return error instanceof Error ? error.message : tr('操作失败，请重试。', 'Action failed. Please try again.')
}

export function mergeMessages(current: ChatMessage[], incoming: ChatMessage[]) {
  const rows = new Map(current.map(row => [row.id, row]))
  for (const row of incoming) rows.set(row.id, {...rows.get(row.id), ...row})
  return [...rows.values()].sort((a, b) => a.timestamp - b.timestamp || a.id - b.id)
}
