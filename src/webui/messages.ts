import {AppDataSource, getGeWeChatDataSource} from '../data-sourse'
import {AbstractClient} from '../base/BaseClient'
import {BindGroup} from '../entity/BindGroup'
import {WxContact} from '../entity/WxContact'
import {WxRoom} from '../entity/WxRoom'
import {Message} from '../entity/Message'
import {WebMessageStore} from './message-store'
import {messageEvents,MessageChange} from './message-events'
import {WebMediaStore,MediaFile} from './media'
import {Message as WxMessage, isOfficialAccountVerifyFlag, parseStoredOfficialMenu, OfficialMenu} from 'wx2tg-puppet'
import {cachedDirectory, CachedContact, contactIndexLetter, compareCategoryContacts, matchesContactKind} from './contact-directory'
import {TelegramGroupOperateService} from '../service/TelegramGroupOperateService'
import {BindGroupService} from '../service/BindGroupService'
import {BlacklistService} from '../service/BlacklistService'
import {ConfigurationService} from '../service/ConfigurationService'
import {config} from '../config'
import BaseMessage from '../base/BaseMessage'
import {loadAvatar} from './avatars'
import {parseTranscript,transcriptAttachments,publicTranscriptAttachments,publicTranscript} from './transcripts'
import {MAX_DOWNLOAD_BYTES} from './media'
import {createGroupMentionService,normalizeMentions,Mentions} from './mentions'
import {quoteReference,quoteXML,sendQuote} from './quotes'
import {revokePayload,revokeWechat,revokePolicy} from './revoke'
import {annotateTelegramRecall} from './telegram-recall'
import {cleanMediaBody} from './message-body'
import {quoteReplyText} from './quote-reply'
import {readLinkDetails,linkArticles,publicLinkDetails,articleText} from './articles'
import {loadArticleCover} from '../util/ArticleCover'
import {downloadWechatMedia} from '../util/WechatFileDownload'
import {setWechatFileNotice} from '../util/WechatFileNotice'
import {OfficialAccountTopic} from '../entity/OfficialAccountTopic'
import {ChatTopic} from '../entity/ChatTopic'
import {conversationMessages, originalTelegramMessage, telegramConversationRecents} from './telegram-history'
import {isSameTelegramDestination} from '../util/TelegramTopicUtils'
import {formatMessageIdentity, formatMessageQuote, formatMessageText, isFallbackSelfIdentity, messageIdentityTemplate, messageIdentityKind, templateUsesMemberName} from '../util/MessageTemplates'
import {createGroupMemberNameResolver} from '../service/GroupMemberNameService'
import {getChatHistory} from '../util/handleMsg'
import {decodeHTML} from 'entities'
import {readWechatRedPacket} from '../util/WechatRedPacket'
import {loadRedPacketCover} from '../util/RedPacketCover'
import {decorateRedPacketMessage} from '../util/RedPacketMessage'
import {redPacketService} from '../service/RedPacketService'
import {redPacketOwnedBy} from './red-packets'
import {
    createWechatGroup,
    getWechatRoomManagementInfo,
    GroupManageError,
    inviteWechatGroupMembers,
    quitWechatGroup,
    setWechatGroupAnnouncement,
    setWechatGroupName,
} from '../service/WechatGroupManageService'
import {deleteWechatFriend, FriendRemarkError} from '../service/WechatFriendRemarkService'
import {syncSingleWechatRoom} from '../service/WechatSyncService'
import {MediaRetryService, MediaRetryOutcome} from '../service/MediaRetryService'
import {WxRoomRepository} from '../repository/WxRoomRepository'
import {WxContactRepository} from '../repository/WxContactRepository'

export interface MessageCenterAdapter {
    telegramDisplayStatus?():Promise<unknown>
    probeTelegramCustomEmoji?():Promise<unknown>
    subscribe?(listener:(event:MessageChange)=>void):()=>void
    updates?(wxId:string,ids:number[],query?:string):Promise<unknown>
    status(): Promise<unknown>
    contacts(query: string, kind: string, offset: number, order?: 'letter'): Promise<unknown>
    officialMenu?(wxId: string): Promise<{available: boolean; menu: OfficialMenu | null; reason?: 'notSynced' | 'notOfficial'}>
    history(wxId: string, before: number, query: string): Promise<unknown>
    locate(wxId:string,id?:number,remoteId?:string):Promise<unknown>
    send(wxId: string, body: string, requestId: string, attachmentId?:string,mentions?:Mentions,replyToId?:number): Promise<unknown>
    groupMembers(wxId:string,query:string,offset:number,refresh?:boolean):Promise<unknown>
    revoke(id:number,requestId:string,confirmUncertain?:boolean):Promise<unknown>
    conversations(offset:number):Promise<unknown>
    newMessages(cursor:number|undefined,wxId:string|undefined,limit:number):Promise<unknown>
    sendStatus(requestId:string):Promise<unknown>
    upload?(name:string,preference:string,stream:AsyncIterable<Uint8Array>):Promise<unknown>
    media?(id:string):Promise<MediaFile>
    mediaThumbnail?(id:string):Promise<string>
    attachment?(messageId:number):Promise<MediaFile>
    sync?(messageId:number,confirm:boolean):Promise<unknown>
    avatar?(wxId:string,roomId?:string):Promise<Buffer>
    articleCover?(messageId:number,index:number):Promise<Buffer>
    redPacketCover?(messageId:number):Promise<Buffer>
    redPacketStatus?(messageId:number):Promise<unknown>
    openRedPacket?(messageId:number,confirmation:string):Promise<unknown>
    transcriptAttachment?(messageId:number,path:string,id:string):Promise<MediaFile>
    groupInfo?(wxId:string):Promise<unknown>
    createGroup?(memberWxIds:string[],name?:string):Promise<unknown>
    inviteGroupMembers?(wxId:string,memberWxIds:string[]):Promise<unknown>
    renameGroup?(wxId:string,name:string):Promise<unknown>
    setGroupAnnouncement?(wxId:string,announcement:string):Promise<unknown>
    quitGroup?(wxId:string):Promise<unknown>
    deleteFriend?(wxId:string):Promise<unknown>
}
export class MessageCenterError extends Error {
    constructor(public code: string, public status = 400, message?: string) {super(message || code)}
}

function parsePrivateMessageJSON(value:string) {
    try {return JSON.parse(value)}
    catch {throw new MessageCenterError('messageDataUnavailable',409)}
}

function parseSafeWechatXml(raw:unknown) {
    if(typeof raw !== 'string' || !raw || raw.length > 2 * 1024 * 1024 || /<!\s*(?:DOCTYPE|ENTITY)\b/i.test(raw))throw new MessageCenterError('messageDataUnavailable',409)
    return WxMessage.getXmlToJson(raw)
}

export function createMessageCenter(store = WebMessageStore.getInstance(),media = new WebMediaStore(store),options: {retryWorker?: boolean} = {}): MessageCenterAdapter {
    const mentionService = createGroupMentionService(()=>client()?.hasLogin ? (client() as any)?.wxInfo?.wxid || '' : '')
    let groupMemberName: ReturnType<typeof createGroupMemberNameResolver>
    const revoking = new Map<number,Promise<any>>(),revokeSync = new Map<number,Promise<void>>()
    const syncRevocation = (id:number,confirm = false)=>{
        if(revokeSync.has(id))return
        const operation = (async()=>{
            await store.run('UPDATE inbox SET revokeTelegramStatus=\'syncing\' WHERE id=?',[id])
            try{
                if(synchronization.has(id))await synchronization.get(id)
                const row = await store.byId(id)
                let original = await originalTelegramMessage(AppDataSource, row.wxId, row.remoteId, (client() as any)?.wxInfo?.wxid)
                const detail = row.details ? JSON.parse(row.details) : {}, telegram = detail.telegram
                if (!original?.tgBotMsgId && detail.origin === 'telegram' && telegram) {
                    const legacy = await AppDataSource.getRepository(BindGroup).findOneBy({wxId: row.wxId})
                    const chatId = Number(telegram.chatId), messageId = Number(telegram.messageId)
                    const threadId = telegram.threadId === undefined ? undefined : Number(telegram.threadId)
                    const owned = telegram.conversationWxId === row.wxId || (!threadId && legacy?.chatId === chatId)
                    if (owned && Number.isSafeInteger(chatId) && Number.isSafeInteger(messageId) && messageId > 0
                        && (threadId === undefined || Number.isSafeInteger(threadId) && threadId > 0)) {
                        original = Object.assign(new Message(), {chatId, threadId, tgBotMsgId: messageId, conversationWxId: row.wxId})
                    }
                }
                if(original?.tgBotMsgId){
                    const bot:any = AbstractClient.getSpyClient('botClient')
                    if(!bot?.hasLogin || !bot.client?.telegram)throw new Error('offline')
                    const language = (await ConfigurationService.getInstance().getConfig()).language
                    const notice = language === 'en-US' ? 'Message revoked' : '消息已撤回'
                    await annotateTelegramRecall(store,bot.client.telegram,row.wxId,row.remoteId,original.chatId,original,'',notice,undefined,confirm)
                }
                await store.run('UPDATE inbox SET revokeTelegramStatus=\'synced\' WHERE id=?',[id])
            }catch(error){
                const uncertain = error?.code === 'revokeNotificationPending'
                    || (await store.all('SELECT status FROM telegram_recalls WHERE status=\'unknown\' AND key LIKE ? LIMIT 1',[`%:${(await store.byId(id))?.remoteId || ''}`]).catch(()=>[])).length > 0
                await store.run('UPDATE inbox SET revokeTelegramStatus=? WHERE id=?',[uncertain ? 'unknown' : 'failed',id])
            }
        })()
        revokeSync.set(id,operation);void operation.finally(()=>revokeSync.delete(id)).catch(() => undefined)
    }
    const imported = new Set<string>()
    const importing = new Map<string,Promise<void>>(),backfills = new Map<string,Promise<void>>(),transcriptCache = new Map<number,any>()
    let sendQueue = Promise.resolve()
    let pending = 0
    let accepting = Promise.resolve()
    const client = () => AbstractClient.getSpyClient('wxClient')
    let ownershipRepair:Promise<void>|undefined
    let ownershipRepairedFor = ''
    const repairOwnership = async()=>{
        const selfId = (client() as any)?.wxInfo?.wxid
        if(!selfId)return
        if(ownershipRepairedFor !== selfId){ownershipRepairedFor = selfId;ownershipRepair = undefined}
        if(!ownershipRepair){
            const task = (async()=>{
                const wrong = await store.all('SELECT * FROM inbox WHERE wxId=? AND hidden=0 AND requestId IS NULL',[selfId])
                for(const row of wrong){
                    const legacy = /^legacy:(\d+)$/.exec(row.remoteId || '')
                    const m = await AppDataSource.getRepository(Message).createQueryBuilder('m')
                        .leftJoin(BindGroup, 'b', 'b.chatId = m.chatId AND m.threadId IS NULL')
                        .select(['COALESCE(m.conversationWxId, b.wxId) AS wxId', 'm.wxSenderId AS wxSenderId', 'm.toWxid AS toWxid'])
                        .where(legacy ? 'm.id = :lookup' : 'm.wxMsgId = :lookup', {lookup: legacy ? Number(legacy[1]) : row.remoteId})
                        .orderBy('m.tgBotMsgId', 'DESC').limit(1).getRawOne()
                    let peer = m?.wxId || (m?.wxSenderId === selfId ? m.toWxid : m?.wxSenderId)
                    if(!peer && row.source){try { const s = JSON.parse(row.source);peer = [s.FromUserName,s.ToUserName].find(id=>id && id !== selfId) } catch { /* Malformed optional metadata leaves the existing fallback in place. */ }}
                    if(!peer || peer === selfId)continue
                    const existing = (await store.all('SELECT id FROM inbox WHERE wxId=? AND remoteId=?',[peer,row.remoteId]))[0]
                    if(existing){
                        await store.run('UPDATE inbox SET attachmentId=COALESCE(attachmentId,?),source=COALESCE(source,?) WHERE id=?',[row.attachmentId,row.source,existing.id])
                        await store.run('UPDATE inbox SET hidden=1 WHERE id=?',[row.id])
                    }else await store.run('UPDATE inbox SET wxId=? WHERE id=?',[peer,row.id])
                }
            })()
            ownershipRepair = task
            void task.catch(()=>{if(ownershipRepair === task)ownershipRepair = undefined})
        }
        await ownershipRepair
    }
    const synchronization = new Map<number,Promise<void>>()
    const publicMessage = (row: {id: number; source?: string; details?: string; [key: string]: unknown}) => {
        const safe = {...row}
        if (row.type === 'quote' && !row.body) {
            const reply = quoteReplyText(row.source)
            if (reply !== undefined) {safe.body = reply; safe.bodyFormat = 'plain'}
        }
        delete safe.source
        let details: unknown = null
        try { if (row.details) details = JSON.parse(row.details) }
        catch { /* Malformed stored metadata must not expose raw protocol data. */ }
        if(row.type === 'link')details = row.revokeStatus === 'revoked' ? {} : publicLinkDetails(readLinkDetails(row.source,details),row.id)
        return {...safe, details}
    }
    const escape = (text:string)=>String(text || '').replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;')
    const avatar = async(wxId:string,roomId?:string)=>{
        let url = ''
        if(getGeWeChatDataSource().isInitialized){
            const group = wxId.endsWith('@chatroom')
            const row:any = await getGeWeChatDataSource().getRepository(group ? WxRoom as any : WxContact as any).findOneBy(group ? {chatroomId:wxId} : {userName:wxId})
            url = row?.smallHeadImgUrl || row?.bigHeadImgUrl || ''
        }
        if(!url)url = (await AppDataSource.getRepository(BindGroup).findOneBy({wxId}))?.avatarLink || ''
        if(!url && roomId){
            const target = await recipient(roomId)
            if(target.kind !== 'group')throw new MessageCenterError('mentionsGroupOnly')
            const member = (await mentionService.members(roomId)).find(member=>member.wxId === wxId)
            url = member?.avatarUrl || ''
        }
        return loadAvatar(url)
    }
    const reconcile = async(wxId?:string)=>{
        const scope = wxId ? ' AND wxId=?' : '',params = wxId ? [wxId] : []
        await store.run('UPDATE inbox SET telegramStatus=\'unverified\' WHERE telegramTracked=0 AND telegramStatus IN (\'none\',\'pending\',\'syncing\',\'unknown\',\'failed\')' + scope,params)
        const pending = await store.all('SELECT DISTINCT remoteId FROM inbox WHERE telegramStatus IN (\'unverified\',\'pending\',\'syncing\',\'unknown\',\'failed\') AND remoteId IS NOT NULL' + scope,params)
        for(let start = 0;start < pending.length;start += 400){
            const ids = pending.slice(start,start + 400).map(p=>p.remoteId)
            const rows = await AppDataSource.getRepository(Message).createQueryBuilder('m').select(['m.wxMsgId','m.tgBotMsgId']).where('m.wxMsgId IN (:...ids) AND m.tgBotMsgId > 0',{ids}).getMany()
            if(rows.length)await store.run(`UPDATE inbox SET telegramStatus='synced' WHERE remoteId IN (${rows.map(()=>'?').join(',')})`,rows.map(r=>r.wxMsgId))
        }
    }
    const attachmentDownloads = new Map<string,Promise<MediaFile>>()
    const downloadOnce = (key:string,download:()=>Promise<MediaFile>)=>{
        const pending = attachmentDownloads.get(key)
        if(pending)return pending
        const operation = download().finally(()=>attachmentDownloads.delete(key))
        attachmentDownloads.set(key,operation)
        return operation
    }
    const attachment = (messageId:number)=>downloadOnce(`message:${messageId}`,async()=>{
        const row = await store.byId(messageId)
        if(!row)throw new MessageCenterError('mediaMissing',404)
        if(row.attachmentId)return media.get(row.attachmentId)
        if(!row.source)throw new MessageCenterError('mediaMissing',404)
        const msg = new WxMessage(parsePrivateMessageJSON(row.source))
        const box = await downloadWechatMedia(msg,(client() as any)?.wxInfo?.wxid,row.wxId,config.BASE_API)
        if(!box)throw new MessageCenterError('mediaMissing',404)
        const buffer = await box.toBuffer()
        const result = await media.save(box.name || 'attachment.bin','auto',(async function*(){yield buffer})(),msg.type() === 'file' ? 'wechat-file' : 'download')
        await store.run('UPDATE inbox SET attachmentId=? WHERE id=?',[result.id,messageId])
        return media.get(result.id)
    })
    const transcriptDownload = (messageId:number,nestedPath:string,attachmentId:string)=>downloadOnce(`transcript:${messageId}:${nestedPath}:${attachmentId}`,async()=>{
        const row = await store.byId(messageId)
        if(!row || row.hidden || !row.source)throw new MessageCenterError('mediaMissing',404)
        const cacheKey = `transcript:${messageId}:${nestedPath}:${attachmentId}`
        const cached = (await store.all('SELECT attachmentId FROM transcript_media WHERE cacheKey=?',[cacheKey]))[0]
        if(cached)return media.get(cached.attachmentId)
        const records = await parseTranscript(row.source)
        const found = transcriptAttachments(records).find(a=>a.path === nestedPath && a.attachment.id === attachmentId)?.attachment
        if(!found)throw new MessageCenterError('mediaMissing',404)
        if(Number(found.payload?.dataLen) > MAX_DOWNLOAD_BYTES)throw new MessageCenterError('downloadTooLarge',413)
        const bot = AbstractClient.getSpyClient('botClient') as any
        if(!bot?.downloadChatHistoryAttachment)throw new MessageCenterError('messagesUnavailable',503)
        const source = parsePrivateMessageJSON(row.source)
        const stored = Object.assign(new Message(),{wxMsgId:row.remoteId,msgId:String(source.MsgId || ''),toWxid:source.ToUserName,wxSenderId:row.senderId,source_text:source.Content})
        const buffer = await bot.downloadChatHistoryAttachment(found,stored)
        const file = await media.save(found.fileName || 'attachment.bin','auto',(async function*(){yield buffer})(),'download')
        await store.run('INSERT INTO transcript_media(cacheKey,attachmentId) VALUES(?,?) ON CONFLICT(cacheKey) DO UPDATE SET attachmentId=excluded.attachmentId',[cacheKey,file.id])
        return media.get(file.id)
    })
    const sync = async(id:number,confirm = false)=>{
        await reconcile()
        const row = await store.byId(id)
        if(row?.hidden)throw new MessageCenterError('messageExcluded',409)
        if(!row || !row.remoteId || !['submitted','received'].includes(row.status))throw new MessageCenterError('messageNotSubmitted',409)
        if(row.revokeStatus === 'revoked'){syncRevocation(id,confirm);return {id,telegramStatus:'syncing'}}
        if(row.details){try { if(JSON.parse(row.details).origin === 'telegram')return {id:row.id,telegramStatus:'synced'} } catch { /* Malformed optional metadata leaves the existing fallback in place. */ }}
        if(row.telegramStatus === 'synced')return {id:row.id,telegramStatus:'synced'}
        if(row.telegramStatus === 'excluded')throw new MessageCenterError('messageExcluded',409)
        const bot = AbstractClient.getSpyClient('botClient') as any
        if(!bot?.hasLogin || !bot.mirrorWebUI)throw new MessageCenterError('telegramOffline',503)
        if(synchronization.has(id) || await bot.isWebUISyncActive?.(row.remoteId))throw new MessageCenterError('telegramQueued',409)
        if(['unknown','unverified'].includes(row.telegramStatus) && !confirm)throw new MessageCenterError('syncUncertain',409)
        if(!await store.claimSync(id))throw new MessageCenterError('telegramQueued',409)
        const operation = (async()=>{
            try {
                const isBlacklisted = await BlacklistService?.getInstance?.()?.isBlocked(row.wxId).catch(() => false)
                if (isBlacklisted) throw new MessageCenterError('messageExcluded', 409)
                const bindings = BindGroupService.getInstance()
                const legacy = await bindings.getByWxId(row.wxId)
                const directory = getGeWeChatDataSource().isInitialized
                    ? await getGeWeChatDataSource().getRepository(WxContact).findOneBy({userName: row.wxId}) : null
                let binding = await bindings.resolveWechat(row.wxId, directory?.remark || directory?.nickName || legacy?.alias || legacy?.name || row.wxId)
                if(!binding){
                    if (!config.AUTO_CREATE_GROUPS) throw new MessageCenterError('automaticGroupCreationDisabled', 409)
                    const user = AbstractClient.getSpyClient('userMTPClient')
                    if(!user?.hasLogin)throw new Error('bindingUnavailable')
                    const sdk = client()?.client
                    const room = row.wxId.endsWith('@chatroom') ? await sdk.Room.find({id:row.wxId}) : null
                    const contact = room ? null : await sdk.Contact.find({id:row.wxId})
                    const b = Object.assign(new BindGroup(),{wxId:row.wxId,type:room ? 1 : 0,name:room?.name || contact?.name?.() || row.wxId,alias:room?.remark || contact?._alias || '',isReceive:true})
                    binding = await new TelegramGroupOperateService(BindGroupService.getInstance(),user.client).createGroup(b)
                    if(!binding?.chatId)throw new Error('bindingUnavailable')
                }
                if (!binding.isReceive) throw new MessageCenterError('messageExcluded', 409)
                const source = row.source ? JSON.parse(row.source) : null
                const language = (await ConfigurationService.getInstance().getConfig()).language
                const self = (client() as any)?.wxInfo
                const ownName = self?.nickName || (language === 'en-US' ? 'Me' : '我')
                const room = row.wxId.endsWith('@chatroom')
                const kind = messageIdentityKind(row.wxId, isOfficialAccountVerifyFlag(directory?.verifyFlag), binding.threadId, binding.forumCategory)
                const roomInfo = room && getGeWeChatDataSource().isInitialized
                    ? await getGeWeChatDataSource().getRepository(WxRoom).findOneBy({chatroomId:row.wxId}) : null
                const topic = roomInfo?.nickName || binding.name || ''
                const identityFor = async(senderId:string, fallback:string, legacyHtml = false)=>{
                    const contact = senderId && getGeWeChatDataSource().isInitialized
                        ? await getGeWeChatDataSource().getRepository(WxContact).findOneBy({userName:senderId}) : null
                    // Only old imports contain rendered prefixes; plain names may legitimately include '<'.
                    let fallbackName = String(fallback || senderId)
                    if(legacyHtml)fallbackName = decodeHTML(fallbackName.replace(/<[^>]*>/g,'')).replace(/^👤\s*/,'').replace(/ · WebUI$/,'').trim()
                    const rawName = senderId === self?.wxid ? ownName : contact?.nickName || ''
                    const name = rawName || fallbackName
                    const alias = senderId === self?.wxid ? '' : contact?.remark || ''
                    let memberName = name
                    if(room && (templateUsesMemberName(messageIdentityTemplate(config,kind)) || templateUsesMemberName(config.MESSAGE_DISPLAY))){
                        groupMemberName ??= createGroupMemberNameResolver(()=>client()?.hasLogin ? (client() as any)?.wxInfo?.wxid || '' : '')
                        memberName = await groupMemberName(row.wxId,senderId,name)
                    }
                    const resolvedName = rawName || (fallbackName === senderId ? memberName : fallbackName) || name
                    return {kind,name:resolvedName,alias:alias !== resolvedName ? alias : '',topic,memberName,self:Boolean(senderId && senderId === self?.wxid)}
                }
                const senderId = row.senderId || (row.direction === 'outgoing' ? self?.wxid || '' : room ? '' : row.wxId)
                const identity = await identityFor(senderId,row.direction === 'outgoing' ? ownName : row.senderName,row.bodyFormat === 'telegram_html')
                const message:BaseMessage = {id:row.remoteId,wxId:row.wxId,conversationWxId:row.wxId,chatId:binding.chatId,threadId:binding.threadId,senderId,sender:formatMessageIdentity(config,identity),preserveSenderHeader:isFallbackSelfIdentity(config,identity),memberName:identity.memberName,content:escape(row.body),type:0,createTime:row.timestamp,toWxid:row.wxId,msgId:String(source?.ClientMsgId || source?.MsgId || row.remoteId)}
                if(row.type === 'red_packet')await decorateRedPacketMessage(message,row.source || '',redPacketOwnedBy(row.source,self?.wxid || '') ? self.wxid : '',row.direction === 'outgoing')
                if (row.type === 'solitaire' || row.type === 'quote') {
                    message.source_type = row.type
                    message.source_text = source?.xml || source?.Content
                }
                const detail = row.type === 'quote' ? await detailsFor(row) : row.details ? JSON.parse(row.details) : {}
                if(detail.replyTo){
                    const original = await AppDataSource.getRepository(Message).findOneBy({
                        wxMsgId: detail.replyTo.remoteId,
                        chatId: binding.chatId,
                        ...(binding.threadId === undefined ? {} : {threadId: binding.threadId}),
                    })
                    if(original?.tgBotMsgId > 0 && isSameTelegramDestination(original, binding.chatId, binding.threadId))message.param = {reply_id:original.tgBotMsgId}
                    else {
                        const quotedIdentity = await identityFor(detail.replyTo.senderId || '',detail.replyTo.name || '')
                        message.content = `${formatMessageQuote(config,quotedIdentity,escape(detail.replyTo.preview))}\n${message.content}`
                    }
                }
                if(row.type === 'file' && (source?.xml || source?.Content) && Number(source.MsgType) === 49){
                    setWechatFileNotice(message,source.xml || source.Content)
                }else if(row.attachmentId || ['image','video','voice','audio','emoji','file'].includes(row.type)){
                    const file = await attachment(id),prepared = await media.prepare(file)
                    message.type = 1;message.file = {file:prepared.buffer,fileName:prepared.name,duration:prepared.duration,sendType:prepared.sendType}
                    message.sender = formatMessageText(config,identity,message.content)
                }else if(source && row.type === 'location'){message.type = 5;message.source_text = source.Content}
                else if(source && row.type === 'contact'){message.type = 4;message.source_text = source.Content;message.businessCardId = (await detailsFor(row)).wxId}
                else if(source && row.type === 'chat_histroy'){
                    const xml = source.xml || source.Content
                    const record = parseSafeWechatXml(parseSafeWechatXml(xml).msg?.appmsg?.recorditem)
                    const history = await getChatHistory(record,{type:()=>WxMessage.Type.ChatHistroy,text:()=>row.body},WxMessage.Type,parseSafeWechatXml,'',{kind,topic})
                    message.source_type = WxMessage.Type.ChatHistroy;message.source_text = xml
                    message.content = history.content
                    message.param = {...message.param,recordLayout:history.layout,nestedChatHistories:history.nestedRecords,chatHistoryAttachments:history.attachments}
                }
                else if(!['text','quote','solitaire','red_packet'].includes(row.type)){
                    const details = await detailsFor(row)
                    if(row.type === 'link'){
                        message.articles = linkArticles(details)
                        message.source_type = 'link';message.source_text = row.source
                        message.content = articleText(message.articles) || '[链接]'
                    }else message.content = [escape(details.title || `[${row.type}]`),escape(details.description || ''),details.url ? `<a href="${escape(details.url).replace(/"/g,'&quot;')}">${escape(details.url)}</a>` : ''].filter(Boolean).join('\n')
                }
                if(await bot.isWebUISyncActive?.(row.remoteId)){await store.run('UPDATE inbox SET telegramStatus=\'pending\' WHERE id=?',[id]);return}
                let result = await bot.mirrorWebUI(message)
                // If a deleted forum/topic was just auto-recovered during send, re-resolve the fresh destination and retry once.
                if (!result.success && !result.deliveryUncertain && binding.threadId && binding.threadId > 1) {
                    const resolvedName = directory?.remark || directory?.nickName || legacy?.alias || legacy?.name || row.wxId
                    const refreshed = await bindings.resolveWechat(row.wxId, resolvedName).catch(() => undefined)
                    if (refreshed && (refreshed.chatId !== binding.chatId || refreshed.threadId !== binding.threadId)) {
                        const retried: BaseMessage = {...message, chatId: refreshed.chatId, threadId: refreshed.threadId}
                        if (retried.param?.reply_id) {
                            const nextParam = {...retried.param}
                            delete nextParam.reply_id
                            retried.param = nextParam
                        }
                        result = await bot.mirrorWebUI(retried)
                    }
                }
                await store.run('UPDATE inbox SET telegramStatus=? WHERE id=?',[result.success ? 'synced' : result.deliveryUncertain || result.skipRetry ? 'unknown' : 'failed',id])
            }catch(error){await store.run('UPDATE inbox SET telegramStatus=? WHERE id=?',[error?.code === 'messageExcluded' ? 'excluded' : 'failed',id])}
        })()
        synchronization.set(id,operation)
        void operation.finally(()=>synchronization.delete(id)).catch(() => undefined)
        return {id:row.id,telegramStatus:'syncing'}
    }
    const retryTelegramOrigin = async(row:any):Promise<MediaRetryOutcome>=>{
        const wx = client() as any
        const bot = AbstractClient.getSpyClient('botClient') as any
        if(!wx?.hasLogin || !bot?.hasLogin)return 'retry'
        let details:any = {}
        try{details = JSON.parse(row.details || '{}')}catch{return 'final'}
        if(details?.origin !== 'telegram' || !row.attachmentId)return 'final'
        const telegramId = Number(details.telegram?.messageId)
        if(!Number.isSafeInteger(telegramId) || telegramId <= 0)return 'final'
        const bindings = BindGroupService.getInstance()
        const legacy = await bindings.getByWxId(row.wxId)
        const binding = await bindings.resolveWechat(row.wxId, legacy?.alias || legacy?.name || row.wxId)
        if(!binding || !binding.isReceive)return 'final'
        const receipts = await AppDataSource.getRepository(Message).find({where:{chatId:binding.chatId,tgBotMsgId:telegramId},order:{id:'DESC'}})
        // A native receipt already exists: the earlier attempt reached WeChat.
        if(receipts.some(receipt => receipt.wxMsgId && receipt.wxMsgId !== '0'))return 'delivered'
        const source = receipts.find(receipt => !receipt.wxMsgId || receipt.wxMsgId === '0')
        const file = await media.get(row.attachmentId).catch(() => null)
        if(!file)return 'final'
        let prepared
        try{prepared = await media.prepare(file)}catch{return 'retry'}
        const message:BaseMessage = {
            id:String(telegramId), senderId:row.senderId || '', wxId: '', sender: details.sender || '',
            chatId:binding.chatId, threadId:binding.threadId, conversationWxId:row.wxId,
            content:row.body || '', type:0, retry:true, ...(source ? {retryLegacyId:source.id} : {}),
        }
        if(prepared){
            message.type = 1
            message.content = ''
            message.file = {file:prepared.buffer, fileName:prepared.name, duration:prepared.duration, sendType:prepared.sendType}
        }
        const replyRemote = String(details.replyTo?.remoteId || '')
        if(replyRemote){
            const original = await AppDataSource.getRepository(Message).findOneBy({wxMsgId:replyRemote, chatId:binding.chatId})
            if(original?.tgBotMsgId > 0 && isSameTelegramDestination(original, binding.chatId, binding.threadId))message.param = {...(message.param || {}), reply_id:original.tgBotMsgId}
        }
        const success = await wx.sendMessage(message)
        const current = await store.byId(row.id)
        if(current?.status === 'submitted')return 'delivered'
        // A successful send without a native receipt is uncertain: retrying could duplicate it.
        return success === false ? 'retry' : 'final'
    }
    const detailsFor = async(row:any)=>{
        const saved = row.details ? parsePrivateMessageJSON(row.details) : null
        if(row.type === 'solitaire'){
            try {
                const message = new WxMessage(JSON.parse(row.source || '{}'))
                return {title: message.type() === WxMessage.Type.Solitaire ? message.text() : row.body || '[接龙]'}
            } catch { return {title: row.body || '[接龙]'} }
        }
        if(row.type === 'link'){
            const cached = Array.isArray(saved?.articles) && saved.articleLayoutVersion === 2
            const details = readLinkDetails(cached ? undefined : row.source,saved)
            // The source is immutable after capture. Avoid reparsing the same
            // article XML on every poll, but leave source-less rows uncached.
            if((row.source || cached) && JSON.stringify(details) !== row.details)await store.run('UPDATE inbox SET details=? WHERE id=?',[JSON.stringify(details),row.id])
            return details
        }
        // The SDK parses XML numbers into JS Numbers. Recover the reference receipt
        // from the original XML so uint64 IDs stay exact, including cached details.
        let referenceId = ''
        if(row.type === 'quote' && row.source){
            try { const source = JSON.parse(row.source),raw = String(source.xml || source.Content || '')
            const reference = raw.match(/<refermsg\b[^>]*>([\s\S]*?)<\/refermsg>/i)?.[1]
            referenceId = reference?.match(/<svrid>\s*(?:<!\[CDATA\[)?([1-9]\d{0,19})(?:\]\]>)?\s*<\/svrid>/i)?.[1] || '' } catch { /* Malformed optional metadata leaves the existing fallback in place. */ }
        }
        if(saved && (row.type !== 'quote' || saved.replyTo)){
            if(referenceId && saved.replyTo.remoteId !== referenceId){
                saved.replyTo.remoteId = referenceId
                await store.run('UPDATE inbox SET details=? WHERE id=?',[JSON.stringify(saved),row.id])
            }
            return saved
        }
        if(!row.source)return {}
        try{
            const source = JSON.parse(row.source),xml = parseSafeWechatXml(source.xml || source.Content)
            const app = xml.msg?.appmsg,location = xml.msg?.location
            const details:any = row.type === 'link' ? {title:app?.title || '',description:app?.des || '',url:/^https?:\/\//i.test(app?.url || '') ? app.url : ''} : row.type === 'location' ? {title:location?.['@_label'] || location?.['@_poiname'] || '',latitude:Number(location?.['@_x']),longitude:Number(location?.['@_y'])} : row.type === 'contact' ? {title:xml.msg?.['@_nickname'] || '',wxId:xml.msg?.['@_username'] || ''} : {title:app?.title || ''}
            if(row.type === 'quote' && app?.refermsg){
                const ref = app.refermsg,refType = Number(ref.type) || 1
                let preview = refType === 1 ? String(ref.content || '') : `[${refType === 3 ? '图片' : refType === 34 ? '语音' : refType === 43 ? '视频' : refType === 49 ? '文件或链接' : '消息'}]`
                if(refType === 49){try { const quoted = parseSafeWechatXml(String(ref.content || ''));preview = quoted.msg?.appmsg?.title || quoted.appmsg?.title || preview } catch { /* Malformed optional metadata leaves the existing fallback in place. */ }}
                details.replyTo = {remoteId:referenceId || (typeof ref.svrid === 'string' ? ref.svrid : Number.isSafeInteger(ref.svrid) ? String(ref.svrid) : ''),senderId:String(ref.chatusr || ''),name:String(ref.displayname || ref.chatusr || ''),preview:preview.slice(0,500),type:refType}
            }
            await store.run('UPDATE inbox SET details=? WHERE id=?',[JSON.stringify(details),row.id])
            return details
        }catch{return {}}
    }
    const buildContactList = async (query: string, kind: string, order?: 'letter') => {
        await repairOwnership()
        const available = getGeWeChatDataSource().isInitialized
        const contacts: CachedContact[] = []
        if (available) {
            // Room rows win over duplicate contacts; SDK metadata wins over bindings/topics.
            for (const [entity, type] of [[WxRoom, 'group'], [WxContact, 'contact']] as const) {
                const qb = getGeWeChatDataSource().getRepository(entity as any).createQueryBuilder('c')
                const id = type === 'contact' ? 'userName' : 'chatroomId'
                const rows = await qb.select([`c.${id}`,'c.nickName','c.remark','c.pyInitial','c.quanPin','c.remarkPyInitial','c.smallHeadImgUrl',...(type === 'contact' ? ['c.bigHeadImgUrl','c.verifyFlag','c.serviceType'] : [])]).getMany()
                contacts.push(...rows.map((c: any): CachedContact => ({wxId:c[id],name:c.remark || c.nickName || c[id],nickname:c.nickName || '',kind:type === 'group' || c[id].endsWith('@chatroom') ? 'group' : 'contact',hasAvatar:Boolean(c.smallHeadImgUrl || c.bigHeadImgUrl),verifyFlag:c.verifyFlag,serviceType:c.serviceType,indexLetter:contactIndexLetter(c.remark || c.nickName || c[id],c.remark ? [c.remarkPyInitial] : [c.pyInitial,c.quanPin])})))
            }
        }
        const bindings = await AppDataSource.getRepository(BindGroup).find()
        const officialTopics = await AppDataSource.getRepository(OfficialAccountTopic).find()
        const chatTopics = await AppDataSource.getRepository(ChatTopic).find().catch(() => [] as ChatTopic[])
        const allTopics = [
            ...officialTopics.map(t => ({wxId:t.wxId,name:t.name || t.wxId,nickname:t.name || '',kind:t.wxId.endsWith('@chatroom') ? 'group' as const : 'contact' as const,hasAvatar:false})),
            ...chatTopics.map(t => ({wxId:t.wxId,name:t.alias || t.name || t.wxId,nickname:t.name || '',kind:t.wxId.endsWith('@chatroom') || t.type === 1 ? 'group' as const : 'contact' as const,hasAvatar:Boolean(t.avatarLink)})),
        ]
        const directory = cachedDirectory(contacts,
            bindings.map(b => ({wxId:b.wxId,name:b.alias || b.name || b.wxId,nickname:b.name || '',kind:b.wxId.endsWith('@chatroom') || b.type === 1 ? 'group' : 'contact',hasAvatar:Boolean(b.avatarLink)})),
            allTopics, query)
        await reconcile()
        const legacy = await telegramConversationRecents(AppDataSource)
        const recent = new Map(legacy.map(r=>[r.wxId,{...r,body:'',type:'text'}]))
        for(const row of await store.recents())if(row.timestamp >= (recent.get(row.wxId) as any)?.timestamp || !recent.has(row.wxId))recent.set(row.wxId,row)
        const unconfirmed = new Map<string,Set<string>>()
        for(const row of await store.all('SELECT wxId,remoteId,id FROM inbox WHERE hidden=0 AND revokeStatus<>\'revoked\' AND telegramTracked=1 AND telegramStatus IN (\'pending\',\'syncing\',\'failed\') AND (direction=\'incoming\' OR status=\'submitted\')')){if(!unconfirmed.has(row.wxId))unconfirmed.set(row.wxId,new Set());unconfirmed.get(row.wxId).add(row.remoteId || `journal:${row.id}`)}
        const unique = directory.contacts.filter(c=>matchesContactKind(c,kind)).map(c=>({...c,lastActivity:Number((recent.get(c.wxId) as any)?.timestamp) || 0,lastSequence:Number((recent.get(c.wxId) as any)?.sequence) || 0,lastBody:String((recent.get(c.wxId) as any)?.body || '').slice(0,100),lastType:(recent.get(c.wxId) as any)?.type || 'text',unsyncedCount:unconfirmed.get(c.wxId)?.size || 0})).sort((a,b)=>(kind === 'all' && order !== 'letter' ? b.lastActivity - a.lastActivity || b.lastSequence - a.lastSequence : 0) || (order === 'letter' || !['all','contact','group'].includes(kind) ? compareCategoryContacts(a,b) : a.name.localeCompare(b.name)) || a.wxId.localeCompare(b.wxId))
        return {unique, available, directory}
    }
    const list = async (query: string, kind: string, offset: number, order?: 'letter') => {
        const {unique, available, directory} = await buildContactList(query, kind, order)
        return {contacts: unique.slice(offset, offset + 60), hasMore: unique.length > offset + 60, offset: offset + 60, directoryAvailable: available, counts: directory.counts, total: directory.total, countsScope: directory.countsScope}
    }
    const recipient = async (wxId: string) => {
        if (getGeWeChatDataSource().isInitialized) {
            const group = wxId.endsWith('@chatroom')
            const found = await getGeWeChatDataSource().getRepository(group ? WxRoom as any : WxContact as any).findOneBy(group ? {chatroomId: wxId} : {userName: wxId})
            if (found) return {wxId, kind: group ? 'group' : 'contact'}
            if(group && await getGeWeChatDataSource().getRepository(WxContact).findOneBy({userName:wxId}))return {wxId,kind:'group'}
        }
        const binding = await AppDataSource.getRepository(BindGroup).findOneBy({wxId})
        if (!binding) {
            const chatTopic = await AppDataSource.getRepository(ChatTopic).findOneBy({wxId}).catch(() => null)
            if (chatTopic) return {wxId, kind: wxId.endsWith('@chatroom') || chatTopic.type === 1 ? 'group' : 'contact'}
            if (await AppDataSource.getRepository(OfficialAccountTopic).findOneBy({wxId})) return {wxId, kind: 'contact'}
            throw new MessageCenterError('recipientMissing', 404)
        }
        return {wxId, kind: wxId.endsWith('@chatroom') || binding.type === 1 ? 'group' : 'contact'}
    }
    const legacyQuery = (wxId: string) => conversationMessages(AppDataSource, wxId, (client() as any)?.wxInfo?.wxid)
    const legacyMessages = async(wxId:string,rows:Message[]):Promise<any[]>=>{
        const selfId = (client() as any)?.wxInfo?.wxid
        const journal = await store.all('SELECT details FROM inbox WHERE wxId=? AND requestId IS NOT NULL',[wxId]),covered = new Set<string>()
        for(const row of journal){try { const d = JSON.parse(row.details || '{}');if(d.origin === 'telegram' && d.telegram)covered.add(`${d.telegram.chatId}:${d.telegram.messageId}:${d.telegram.part}`) } catch { /* Malformed optional metadata leaves the existing fallback in place. */ }}
        return rows.filter(m=>m.type !== 6 && !(selfId && m.wxSenderId === selfId && covered.has(`${m.chatId}:${m.tgBotMsgId}:${m.type === 0 ? 'text' : 'media'}`))).map(m=>{
            const outgoing = Boolean(selfId && m.wxSenderId === selfId)
            const kindMap = {image:'image',voice:'voice',video:'video',emoji:'emoji',file:'file',location:'location',contact:'contact',link:'link',quote:'quote',solitaire:'solitaire',red_packet:'red_packet',chat_histroy:'chat_histroy',function_msg:'function_msg',unknown:'unknown',file_start:'file_start',new_monment_timeline:'new_monment_timeline'}
            const type = kindMap[m.source_type] || ({3:'image',34:'voice',43:'video',47:'emoji',49:'file',48:'location',42:'contact'}[Number(m.source_type)]) || (m.type === 0 ? 'text' : 'file')
            const typeCodes = {image:3,voice:34,video:43,emoji:47,file:49,link:49,quote:49,solitaire:49,red_packet:49,location:48,contact:42,text:1}
            return {wxId,remoteId:m.wxMsgId && m.wxMsgId !== '0' ? m.wxMsgId : `legacy:${m.id}`,senderId:m.wxSenderId || '',senderName:m.sender || '',body:cleanMediaBody(type,String(m.content || (m.type === 0 && type === 'text' ? m.source_text : '') || '').slice(0,8000),m.source_text),direction:outgoing ? 'outgoing' : 'incoming',type,status:outgoing ? 'submitted' : 'received',timestamp:m.createTime || 0,telegramStatus:m.tgBotMsgId > 0 ? 'synced' : 'unverified',bodyFormat:'telegram_html',source:m.source_text ? JSON.stringify({MsgId:String(m.msgId || 0),FromUserName:wxId.endsWith('@chatroom') ? wxId : m.wxSenderId,ToUserName:m.toWxid,NewMsgId:m.wxMsgId,CreateTime:m.createTime,MsgType:Number(m.source_type) || typeCodes[type],Content:m.source_text,xml:m.source_text}) : null}
        })
    }
    const loadHistory = async(wxId:string,waitBackfill = false)=>{
        if(!imported.has(wxId) && !importing.has(wxId)){
            const initial = (async()=>{
                const old = await (await legacyQuery(wxId)).orderBy('m.id','DESC').take(500).getMany()
                const converted = await legacyMessages(wxId,old.reverse())
                await store.importHistory(converted.slice(-60))
                imported.add(wxId)
                if(converted.length > 60){
                    const pending = new Promise<void>((resolve,reject)=>setImmediate(()=>store.importHistory(converted.slice(0,-60)).then(resolve,reject))).catch(()=>{imported.delete(wxId)}).finally(()=>backfills.delete(wxId))
                    backfills.set(wxId,pending)
                }
            })()
            importing.set(wxId,initial)
            void initial.finally(()=>importing.delete(wxId)).catch(() => undefined)
        }
        if(importing.has(wxId))await importing.get(wxId)
        if(waitBackfill && backfills.has(wxId))await backfills.get(wxId)
    }
    const enrichHistory = async(result:any)=>{
        const senderIds = [...new Set(result.messages.map(m=>m.senderId).filter(Boolean))]
        const directory = new Map()
        if(senderIds.length && getGeWeChatDataSource().isInitialized){
            const rows = await getGeWeChatDataSource().getRepository(WxContact).createQueryBuilder('c').select(['c.userName','c.nickName','c.remark','c.smallHeadImgUrl','c.bigHeadImgUrl']).where('c.userName IN (:...ids)',{ids:senderIds}).getMany()
            for(const c of rows)directory.set(c.userName,c)
        }
        const ids = result.messages.map(m=>m.id)
        const sources = new Map((ids.length ? await store.all(`SELECT * FROM inbox WHERE id IN (${ids.map(()=>'?').join(',')})`,ids) : []).map(row=>[row.id,row]))
        for(const item of result.messages){
            const row = sources.get(item.id)
            if(!row)continue
            item.body = cleanMediaBody(item.type,item.body,row.source)
            if (item.type === 'quote' && !item.body) {
                const reply = quoteReplyText(row.source)
                if (reply !== undefined) {item.body = reply; item.bodyFormat = 'plain'}
            }
            const policy = revokePolicy(row);item.revokeDeadline = policy.deadline;item.revokeWindowSeconds = policy.windowSeconds
            try{revokePayload(row,(client() as any)?.wxInfo?.wxid || '');item.canRevoke = !['revoking','revoked'].includes(row.revokeStatus)}catch(e){item.canRevoke = false;item.revokeUnavailableReason = e?.code || 'revokeUnavailable'}
            if(item.type === 'chat_histroy' || row.source && /\[聊天记录\]/.test(item.body || '')){
                try{
                    if(!transcriptCache.has(item.id)){
                        const parsed = await parseTranscript(row.source)
                        transcriptCache.set(item.id,{body:parsed.content.slice(0,50000),attachments:publicTranscriptAttachments(parsed),tree:publicTranscript(parsed)})
                        if(transcriptCache.size > 100)transcriptCache.delete(transcriptCache.keys().next().value)
                    }
                    const cached = transcriptCache.get(item.id)
                    item.transcriptAttachments = cached.attachments;item.transcript = cached.tree
                    if(item.type === 'chat_histroy'){item.body = cached.body;item.bodyFormat = 'telegram_html'}
                }catch{
                    item.transcriptAttachments = []
                    item.transcript = {path:'root',title:'',content:'',children:[],attachments:[],truncated:true}
                    // Never expose the source XML or protocol values as fallback text.
                    if(item.type === 'chat_histroy'){item.body = '';item.bodyFormat = 'plain'}
                }
            }
            if(item.type === 'chat_histroy')item.details = {title:item.transcript?.title || ''}
            else if((!item.details || ['quote','link'].includes(item.type)) && item.type !== 'text')item.details = await detailsFor(row)
            if(item.type === 'link')item.details = item.revokeStatus === 'revoked' ? {} : publicLinkDetails(item.details,item.id)
            if(item.type === 'red_packet'){
                const packet = readWechatRedPacket(row.source,item.direction === 'outgoing')
                item.body = '';item.bodyFormat = 'plain'
                item.details = {redPacket:{title:packet?.title || '微信红包',
                    ...(packet?.coverUrl && item.revokeStatus !== 'revoked' ? {coverPath:`/api/media/red-packet/${item.id}`} : {}),
                    canOpen:Boolean(packet?.claimable && client()?.hasLogin && item.revokeStatus !== 'revoked' && redPacketOwnedBy(row.source,(client() as any)?.wxInfo?.wxid || ''))}}
            }
            const sender = directory.get(item.senderId)
            item.senderDisplayName = sender?.remark || sender?.nickName || String(item.senderName || item.senderId || '').replace(/<[^>]*>/g,'').replace(/^👤\s*/,'').trim()
            item.senderHasAvatar = Boolean(sender?.smallHeadImgUrl || sender?.bigHeadImgUrl)
        }
        return {...result,serverTime:Math.floor(Date.now() / 1000)}
    }
    const packetTarget = async(id:number,claim = false)=>{
        if(!Number.isSafeInteger(id) || id < 1)throw new MessageCenterError('invalidRequest')
        const owner = (client() as any)?.wxInfo?.wxid || '',row = await store.byId(id)
        if(!row || row.hidden || row.type !== 'red_packet' || row.revokeStatus === 'revoked')throw new MessageCenterError('redPacketUnavailable',404)
        const packet = readWechatRedPacket(row.source,row.direction === 'outgoing')
        if(!packet || claim && (!client()?.hasLogin || !packet.claimable || !redPacketOwnedBy(row.source,owner)))throw new MessageCenterError('redPacketUnavailable',409)
        await recipient(row.wxId)
        if(owner !== ((client() as any)?.wxInfo?.wxid || ''))throw new MessageCenterError('redPacketUnavailable',409)
        const guard = async()=>{
            const current = await store.byId(id)
            return Boolean(client()?.hasLogin && owner === (client() as any)?.wxInfo?.wxid && current && !current.hidden && current.revokeStatus !== 'revoked'
                && current.wxId === row.wxId && current.remoteId === row.remoteId && current.source === row.source)
        }
        return {row,owner,packet,guard}
    }
    if(options.retryWorker)new MediaRetryService().start({
        store,
        retry:retryTelegramOrigin,
        log:line=>console.warn(line),
    })
    return {
        redPacketCover:async(id)=>{
            const target = await packetTarget(id)
            if(!target.packet.coverUrl)throw new MessageCenterError('coverUnavailable',404)
            const image = await loadRedPacketCover(target.packet.coverUrl)
            if(!await target.guard())throw new MessageCenterError('coverUnavailable',404)
            return image
        },
        redPacketStatus:async(id)=>{
            const target = await packetTarget(id,true),service = redPacketService()
            const entry = await service.register({accountId:target.owner,conversation:target.row.wxId,remoteId:target.row.remoteId,source:target.row.source})
            if(!await target.guard())throw new MessageCenterError('redPacketUnavailable',409)
            return service.prepare(entry.token,`webui:${id}`)
        },
        openRedPacket:async(id,confirmation)=>{
            const target = await packetTarget(id,true),service = redPacketService()
            const entry = await service.register({accountId:target.owner,conversation:target.row.wxId,remoteId:target.row.remoteId,source:target.row.source})
            return service.open(entry.token,confirmation,`webui:${id}`,target.guard)
        },
        telegramDisplayStatus:async()=>{
            const bot = AbstractClient.getSpyClient('botClient') as any
            if(!bot?.getTelegramDisplayStatus)throw new MessageCenterError('telegramOffline',503)
            return bot.getTelegramDisplayStatus()
        },
        probeTelegramCustomEmoji:async()=>{
            const bot = AbstractClient.getSpyClient('botClient') as any
            if(!bot?.probeTelegramCustomEmoji)throw new MessageCenterError('telegramOffline',503)
            return bot.probeTelegramCustomEmoji()
        },
        subscribe:listener=>{
            const unsubscribeStore = store.subscribe(listener),unsubscribeShared = messageEvents.subscribe(listener)
            return ()=>{unsubscribeStore();unsubscribeShared()}
        },
        updates:async(wxId,ids,query = '')=>{
            if(!wxId || wxId.length > 256 || !Array.isArray(ids) || !ids.length || ids.length > 100 || ids.some(id=>!Number.isSafeInteger(id) || id < 1))throw new MessageCenterError('invalidRequest')
            if(typeof query !== 'string' || query.length > 100)throw new MessageCenterError('invalidRequest')
            await recipient(wxId)
            const hasQuery = Boolean(query)
            const escaped = hasQuery ? `%${query.replace(/[\\%_]/g, char => '\\' + char)}%` : ''
            const rows = await store.all(`SELECT * FROM inbox WHERE hidden=0 AND wxId=? AND id IN (${ids.map(()=>'?').join(',')})${hasQuery ? ' AND body LIKE ? ESCAPE \'\\\'' : ''} ORDER BY timestamp,id`,hasQuery ? [wxId,...ids,escaped] : [wxId,...ids])
            const messages = rows.map(({source,details,...message})=>{
                void source // Private protocol source must never cross the HTTP boundary.
                let parsed = null
                try {parsed = details ? JSON.parse(details) : null} catch { /* Preserve message visibility if legacy display metadata is malformed. */ }
                return {...message,details:parsed}
            })
            return enrichHistory({messages})
        },
        status: async () => {
            await repairOwnership()
            const bot = AbstractClient.getSpyClient('botClient')
            const telegramPolling = bot?.getPollingHealth?.()
            return {available:true,wechatOnline:Boolean(client()?.hasLogin),
                telegramOnline:Boolean(bot?.hasLogin && (!telegramPolling || telegramPolling.healthy)),
                ...(telegramPolling ? {telegramPolling} : {}),directoryAvailable:getGeWeChatDataSource().isInitialized}
        },
        upload:(name,preference,stream)=>media.save(name,preference,stream),
        media:id=>media.get(id),attachment,
        mediaThumbnail:id=>media.thumbnail(id),
        avatar,
        articleCover:async(id,index)=>{
            if(!Number.isSafeInteger(id) || id < 1 || !Number.isSafeInteger(index) || index < 0 || index >= 20)throw new MessageCenterError('invalidRequest')
            await repairOwnership()
            const owner = (client() as any)?.wxInfo?.wxid
            const row = await store.byId(id)
            if(!row || row.hidden || row.type !== 'link' || row.revokeStatus === 'revoked')throw new MessageCenterError('coverUnavailable',404)
            await recipient(row.wxId)
            const article = linkArticles(await detailsFor(row))[index]
            if(!article?.coverUrl)throw new MessageCenterError('coverUnavailable',404)
            const image = await loadArticleCover(article.coverUrl)
            const current = await store.byId(id)
            if(owner !== (client() as any)?.wxInfo?.wxid || !current || current.hidden || current.revokeStatus === 'revoked'
                || current.wxId !== row.wxId || current.remoteId !== row.remoteId)throw new MessageCenterError('coverUnavailable',404)
            return image
        },
        transcriptAttachment:transcriptDownload,
        sync,
        contacts: list,
        officialMenu: async wxId => {
            if (typeof wxId !== 'string' || !wxId.trim() || wxId.length > 256) throw new MessageCenterError('invalidRequest')
            const target = await recipient(wxId)
            if (target.kind === 'group' || wxId.endsWith('@openim')) return {available:false,menu:null,reason:'notOfficial'}
            const row = getGeWeChatDataSource().isInitialized
                ? await getGeWeChatDataSource().getRepository(WxContact).findOne({where:{userName:wxId},select:['userName','verifyFlag','officialMenu']}) : null
            const official = isOfficialAccountVerifyFlag(row?.verifyFlag)
            if (official === false) return {available:false,menu:null,reason:'notOfficial'}
            // Topic hints can label the directory, but never authorize menu metadata.
            const menu = official === true ? parseStoredOfficialMenu(row?.officialMenu) : null
            return menu ? {available:true,menu} : {available:false,menu:null,reason:'notSynced'}
        },
        revoke:async(id,requestId,confirmUncertain = false)=>{
            if(!/^[a-zA-Z0-9-]{16,80}$/.test(requestId || ''))throw new MessageCenterError('invalidRequest')
            if(!client()?.hasLogin)throw new MessageCenterError('wechatOffline',503)
            const row = await store.byId(id),selfId = (client() as any)?.wxInfo?.wxid || ''
            if(!selfId)throw new MessageCenterError('wechatOffline',503)
            if(row?.type === 'revoke_notice')throw new MessageCenterError('revokeUnavailable',409)
            if(!row || row.hidden || row.direction !== 'outgoing' || row.senderId !== selfId)throw new MessageCenterError('revokeOwnOnly',403)
            const previous = (await store.all('SELECT id FROM inbox WHERE revokeRequestId=?',[requestId]))[0]
            if(previous && previous.id !== id)throw new MessageCenterError('requestConflict',409)
            if(row.revokeStatus === 'revoked')return {id,revokeStatus:'revoked',revokeTelegramStatus:row.revokeTelegramStatus}
            if(row.revokeStatus === 'revoking'){if(row.revokeRequestId === requestId && revoking.has(id))return revoking.get(id);throw new MessageCenterError('revokeInProgress',409)}
            if(row.revokeRequestId === requestId && row.revokeStatus !== 'none')return {id,revokeStatus:row.revokeStatus,revokeTelegramStatus:row.revokeTelegramStatus}
            if(row.revokeStatus === 'unknown' && !confirmUncertain)throw new MessageCenterError('revokeUnknown',409)
            const payload = revokePayload(row,selfId)
            let claimed:boolean
            try{claimed = await store.claimRevoke(id,requestId)}catch(e){if(e?.code === 'SQLITE_CONSTRAINT' || e?.code === '23505')throw new MessageCenterError('requestConflict',409);throw e}
            if(!claimed)throw new MessageCenterError('revokeInProgress',409)
            const operation = (async()=>{
                try{await revokeWechat(payload);await store.observeRevoke(row.wxId,row.remoteId);syncRevocation(id)}
                catch(e){await store.run('UPDATE inbox SET revokeStatus=? WHERE id=? AND revokeStatus<>\'revoked\'',[e?.code === 'revokeRejected' ? 'failed' : 'unknown',id])}
                const result = await store.byId(id);return {id,revokeStatus:result.revokeStatus,revokeTelegramStatus:result.revokeTelegramStatus}
            })()
            revoking.set(id,operation);try{return await operation}finally{revoking.delete(id)}
        },
        groupMembers:async(wxId,query,offset,refresh = false)=>{
            const target = await recipient(wxId)
            if(target.kind !== 'group')throw new MessageCenterError('mentionsGroupOnly')
            let members = await mentionService.members(wxId,refresh)
            if(getGeWeChatDataSource().isInitialized && members.length){
                const contacts = await getGeWeChatDataSource().getRepository(WxContact).createQueryBuilder('c').select(['c.userName','c.remark','c.nickName','c.smallHeadImgUrl','c.bigHeadImgUrl']).where('c.userName IN (:...ids)',{ids:members.map(m=>m.wxId)}).getMany()
                const map = new Map(contacts.map(c=>[c.userName,c]))
                members = members.map(m=>({...m,remark:map.get(m.wxId)?.remark || '',hasAvatar:m.hasAvatar || Boolean(map.get(m.wxId)?.smallHeadImgUrl || map.get(m.wxId)?.bigHeadImgUrl)}))
            }
            const q = query.toLocaleLowerCase(),filtered = members.filter(m=>[m.name,m.nickname,m.wxId,(m as any).remark].some(v=>v?.toLocaleLowerCase().includes(q)))
            return {wxId,members:filtered.slice(offset,offset + 100).map(({avatarUrl,...member})=>{void avatarUrl;return member}),total:filtered.length,hasMore:filtered.length > offset + 100,offset:offset + 100}
        },
        conversations:async offset=>{
            const {unique} = await buildContactList('', 'all')
            const contacts = unique.filter(c=>c.lastActivity > 0)
            return {conversations:contacts.slice(offset,offset + 60),hasMore:contacts.length > offset + 60,offset:offset + 60}
        },
        newMessages:async(cursor,wxId,limit)=>{
            await repairOwnership()
            const maximum = await store.cursor()
            if(cursor === undefined)return {messages:[],cursor:maximum,hasMore:false}
            if(cursor > maximum)throw new MessageCenterError('cursorAhead')
            const rows = await store.all('SELECT * FROM inbox WHERE hidden=0 AND telegramTracked=1 AND direction=\'incoming\' AND id>? AND id<=? AND (CAST(? AS TEXT) IS NULL OR wxId=?) ORDER BY id LIMIT ?',[cursor,maximum,wxId || null,wxId || null,limit + 1])
            const hasMore = rows.length > limit
            const messages = rows.slice(0,limit).map(publicMessage)
            return {messages,cursor:hasMore ? messages[messages.length - 1].id : maximum,hasMore}
        },
        sendStatus:async requestId=>{
            const row = await store.byRequest(requestId)
            if(!row || row.hidden)throw new MessageCenterError('messageMissing',404)
            return publicMessage(row)
        },
        history: async (wxId, before, query) => {
            await repairOwnership()
            await recipient(wxId)
            await loadHistory(wxId,Boolean(before || query))
            await store.ensureRevokeNotices(wxId)
            await reconcile(wxId)
            return enrichHistory(await store.history(wxId,before,query))
        },
        locate:async(wxId,id,remoteId)=>{
            if(!wxId || wxId.length > 256 || (id !== undefined && (!Number.isSafeInteger(id) || id < 1)) || (remoteId !== undefined && (!/^[1-9]\d{0,19}$/.test(remoteId) || BigInt(remoteId) > 18446744073709551615n)) || (!id && !remoteId))throw new MessageCenterError('invalidRequest')
            await repairOwnership()
            await recipient(wxId)
            if(importing.has(wxId))await importing.get(wxId)
            if(backfills.has(wxId))await backfills.get(wxId)
            let target = id ? await store.byId(id) : await store.byRemoteId(wxId,remoteId)
            if(id && (!target || target.wxId !== wxId || target.hidden || (remoteId && target.remoteId !== remoteId)))throw new MessageCenterError('messageMissing',404)
            if(!target && remoteId){
                const qb = await legacyQuery(wxId)
                const original = await qb.clone().andWhere('m.wxMsgId=:remoteId',{remoteId}).orderBy('m.id','DESC').getOne()
                if(!original || original.type === 6)throw new MessageCenterError('messageMissing',404)
                const [older,newer] = await Promise.all([
                    qb.clone().andWhere('m.id<:targetId',{targetId:original.id}).orderBy('m.id','DESC').take(26).getMany(),
                    qb.clone().andWhere('m.id>:targetId',{targetId:original.id}).orderBy('m.id','ASC').take(25).getMany()
                ])
                await store.importHistory(await legacyMessages(wxId,[...older.reverse(),original,...newer]))
                target = await store.byRemoteId(wxId,remoteId)
            }
            if(!target || target.hidden || target.wxId !== wxId)throw new MessageCenterError('messageMissing',404)
            await store.ensureRevokeNotices(wxId)
            await reconcile(wxId)
            const result = await store.context(wxId,target.id)
            if(!result)throw new MessageCenterError('messageMissing',404)
            return enrichHistory(result)
        },
        send: async (wxId, body, requestId,attachmentId,mentionInput,replyToId) => {
            const mentions = normalizeMentions(mentionInput),hasMentions = mentions.all || mentions.memberIds.length > 0
            if(replyToId !== undefined && (!Number.isSafeInteger(replyToId) || replyToId < 1))throw new MessageCenterError('quoteUnavailable')
            if(replyToId && attachmentId)throw new MessageCenterError('quoteTextOnly')
            if(replyToId && hasMentions)throw new MessageCenterError('quoteMentionsUnsupported')
            if(hasMentions && attachmentId)throw new MessageCenterError('mentionsTextOnly')
            if(hasMentions && !body.trim())throw new MessageCenterError('invalidMentions')
            if(attachmentId && body.trim())throw new MessageCenterError('attachmentTextSeparate')
            const operation = accepting.then(async () => {
            const previous = await store.byRequest(requestId)
            if (previous) {
                const details = previous.details ? parsePrivateMessageJSON(previous.details) : {},oldMentions = normalizeMentions(details.mentions ? {all:details.mentions.all,memberIds:details.mentions.members.map(m=>m.wxId),inline:details.mentions.inline} : undefined)
                if (previous.wxId !== wxId || (details.mentions ? details.text : previous.body) !== body || (previous.attachmentId || '') !== (attachmentId || '') || JSON.stringify(oldMentions) !== JSON.stringify(mentions) || (details.replyTo?.id || 0) !== (replyToId || 0)) throw new MessageCenterError('requestConflict', 409)
                return previous
            }
            const target = await recipient(wxId)
            if (!client()?.hasLogin) throw new MessageCenterError('wechatOffline', 503)
            if (pending >= 100) throw new MessageCenterError('sendQueueFull', 503)
            const mention = hasMentions ? await mentionService.resolve(wxId,body,mentions) : null
            const reference = replyToId ? quoteReference(await store.byId(replyToId),wxId,(client() as any)?.wxInfo?.wxid || '') : null
            const quote = reference ? quoteXML(body,reference) : null
            if(mention && mention.text.length > 4000)throw new MessageCenterError('mentionTextTooLong')
            const file = attachmentId ? await media.get(attachmentId) : null
            const publicRef = reference ? {...reference} : null
            if (publicRef) delete publicRef.content
            const message = await store.insert({requestId,wxId,body:mention?.text || body,direction:'outgoing',status:'sending',type:file?.kind || 'text',attachmentId:attachmentId || null,telegramStatus:'none',details:reference ? JSON.stringify({replyTo:publicRef}) : mention ? JSON.stringify({text:body,mentions:mention.mentions}) : file ? JSON.stringify({title:file.name,size:file.size,mime:file.mime}) : null,source:quote ? JSON.stringify({MsgType:49,Content:quote,xml:quote,FromUserName:(client() as any)?.wxInfo?.wxid,ToUserName:wxId}) : null,timestamp:Math.floor(Date.now() / 1000)})
            pending++
            sendQueue = sendQueue.then(async () => {
                let attempted = false,release = () => undefined
                try {
                    if (!client()?.hasLogin) throw new Error('offline')
                    const api = client().client
                    const destination = target.kind === 'group' ? await api.Room.find({id: wxId}) : await api.Contact.find({id: wxId})
                    if (!destination) throw new Error('missing')
                    const prepared = file ? await media.prepare(file) : null
                    const payload = prepared?.payload || body
                    release = store.beginSend(wxId)
                    let timer: NodeJS.Timeout
                    attempted = true
                    const result: any = await Promise.race([
                        quote ? sendQuote(wxId,(client() as any)?.wxInfo?.wxid || '',quote) : mention ? mentionService.send(wxId,mention.text,mention.at) : target.kind === 'group' ? destination.say(payload, null) : destination.say(payload),
                        new Promise((_, reject) => {timer = setTimeout(() => reject(new Error('timeout')), 180000)}),
                    ]).finally(() => clearTimeout(timer))
                    const candidate = result?.newMsgId || result?.msgId
                    const remoteId = candidate && !['undefined','null','0'].includes(String(candidate)) ? String(candidate) : null
                    if(remoteId){
                        const current = await store.byRequest(requestId),source = current.source ? JSON.parse(current.source) : {}
                        let wireType = quote ? 49 : ({image:3,emoji:47,video:43,voice:34,audio:49,file:49}[file?.kind] || 1)
                        if(file?.kind === 'file' && /\.(jpg|jpeg|png|gif|bmp|webp)$/i.test(prepared.name))wireType = 3
                        await store.run('UPDATE inbox SET source=? WHERE requestId=?',[JSON.stringify({...source,MsgType:source.MsgType || wireType,...(wireType === 49 ? {AppType:quote ? 57 : 6} : {}),ClientMsgId:String(result.msgId || ''),MsgId:String(result.msgId || ''),CreateTime:Number(result.createTime) || current.timestamp}),requestId])
                    }
                    if (remoteId) {
                        store.rememberManagedReceipt(wxId, String(remoteId))
                        await store.run('DELETE FROM inbox WHERE wxId = ? AND remoteId = ? AND requestId IS NULL', [wxId, String(remoteId)])
                    }
                    await store.run('UPDATE inbox SET status=?,remoteId=?,telegramStatus=?,senderId=?,telegramTracked=? WHERE requestId=?',[remoteId ? 'submitted' : 'unknown',remoteId,remoteId ? 'pending' : 'none',(client() as any)?.wxInfo?.wxid || '',remoteId ? 1 : 0,requestId])
                    release()
                    if(remoteId){
                        const mirror = async()=>{try{await sync(message.id);if(file && synchronization.has(message.id))await synchronization.get(message.id)}catch(error){if(error?.code === 'messageExcluded')await store.run('UPDATE inbox SET telegramStatus=\'excluded\' WHERE id=?',[message.id]).catch(()=>undefined);else if(error?.code !== 'telegramOffline' && error?.code !== 'telegramQueued')await store.run('UPDATE inbox SET telegramStatus=\'failed\' WHERE id=?',[message.id]).catch(()=>undefined)}}
                        void mirror()
                    }
                } catch(error) {
                    // Timeout and network errors can occur after delivery. Never retry automatically.
                    await store.run('UPDATE inbox SET status=? WHERE requestId=?',[error?.code === 'wechatSendRejected' ? 'failed' : attempted ? 'unknown' : 'failed',requestId]).catch(()=>undefined)
                    if(error?.code === 'wechatSendRejected'){
                        try{
                            const row = await store.byRequest(requestId),details = row?.details ? JSON.parse(row.details) : {}
                            await store.run('UPDATE inbox SET details=? WHERE requestId=?',[JSON.stringify({...details,error:'wechatSendRejected'}),requestId])
                        }catch{ /* Preserve failure status even if optional detail metadata fails. */ }
                    }
                } finally {release();pending = Math.max(0, pending - 1)}
                await new Promise(resolve => setTimeout(resolve, 700))
            }).catch(() => undefined)
            return message
            })
            accepting = operation.then(() => undefined, () => undefined)
            return operation.then(publicMessage)
        },
        async groupInfo(wxId: string) {
            if (!client()?.hasLogin) throw new MessageCenterError('wechatOffline', 503, '微信尚未登录')
            try {
                return await getWechatRoomManagementInfo(wxId, {
                    getCachedOwner: async (id: string) => {
                        const rooms = await WxRoomRepository.getInstance().getAll().catch(() => [])
                        return rooms.find(r => r.chatroomId === id)?.chatRoomOwner || ''
                    },
                })
            } catch (err: any) {
                throw mapManageError(err)
            }
        },
        async createGroup(memberWxIds: string[], name = '') {
            if (!client()?.hasLogin) throw new MessageCenterError('wechatOffline', 503, '微信尚未登录')
            try {
                const res = await createWechatGroup(memberWxIds, name)
                await syncSingleWechatRoom(res.roomWxId).catch(() => undefined)
                messageEvents.publish({type: 'contacts'})
                return res
            } catch (err: any) {
                throw mapManageError(err)
            }
        },
        async inviteGroupMembers(wxId: string, memberWxIds: string[]) {
            if (!client()?.hasLogin) throw new MessageCenterError('wechatOffline', 503, '微信尚未登录')
            try {
                const res = await inviteWechatGroupMembers(wxId, memberWxIds, {
                    getCachedOwner: async (id: string) => {
                        const rooms = await WxRoomRepository.getInstance().getAll().catch(() => [])
                        return rooms.find(r => r.chatroomId === id)?.chatRoomOwner || ''
                    },
                })
                await syncSingleWechatRoom(wxId).catch(() => undefined)
                await mentionService.members(wxId, true).catch(() => undefined)
                messageEvents.publish({type: 'contacts'})
                return res
            } catch (err: any) {
                throw mapManageError(err)
            }
        },
        async renameGroup(wxId: string, name: string) {
            if (!client()?.hasLogin) throw new MessageCenterError('wechatOffline', 503, '微信尚未登录')
            try {
                const res = await setWechatGroupName(wxId, name, {
                    getCachedOwner: async (id: string) => {
                        const rooms = await WxRoomRepository.getInstance().getAll().catch(() => [])
                        return rooms.find(r => r.chatroomId === id)?.chatRoomOwner || ''
                    },
                })
                await syncSingleWechatRoom(wxId).catch(() => undefined)
                try {
                    const bindService = new BindGroupService()
                    const bindItem = await bindService.getBindingByWxId(wxId)
                    if (bindItem && bindItem.type === 1) {
                        bindItem.name = res.name
                        await bindService.createOrUpdate(bindItem)
                    }
                } catch { /* Best-effort binding title update. */ }
                messageEvents.publish({type: 'contacts'})
                return res
            } catch (err: any) {
                throw mapManageError(err)
            }
        },
        async setGroupAnnouncement(wxId: string, announcement: string) {
            if (!client()?.hasLogin) throw new MessageCenterError('wechatOffline', 503, '微信尚未登录')
            try {
                return await setWechatGroupAnnouncement(wxId, announcement, {
                    getCachedOwner: async (id: string) => {
                        const rooms = await WxRoomRepository.getInstance().getAll().catch(() => [])
                        return rooms.find(r => r.chatroomId === id)?.chatRoomOwner || ''
                    },
                })
            } catch (err: any) {
                throw mapManageError(err)
            }
        },
        async quitGroup(wxId: string) {
            if (!client()?.hasLogin) throw new MessageCenterError('wechatOffline', 503, '微信尚未登录')
            try {
                const res = await quitWechatGroup(wxId)
                await WxRoomRepository.getInstance().deleteByChatroomId(wxId).catch(() => undefined)
                try {
                    const bindService = new BindGroupService()
                    const binding = await bindService.getBindingByWxId(wxId)
                    if (binding) await bindService.removeByChatIdOrWxId(binding.chatId, wxId)
                } catch { /* Best-effort binding cleanup. */ }
                messageEvents.publish({type: 'contacts'})
                return res
            } catch (err: any) {
                throw mapManageError(err)
            }
        },
        async deleteFriend(wxId: string) {
            if (!client()?.hasLogin) throw new MessageCenterError('wechatOffline', 503, '微信尚未登录')
            try {
                const res = await deleteWechatFriend(wxId)
                await WxContactRepository.getInstance().deleteByUserName(wxId).catch(() => undefined)
                try {
                    const bindService = new BindGroupService()
                    const binding = await bindService.getBindingByWxId(wxId)
                    if (binding) await bindService.removeByChatIdOrWxId(binding.chatId, wxId)
                } catch { /* Best-effort binding cleanup. */ }
                messageEvents.publish({type: 'contacts'})
                return res
            } catch (err: any) {
                throw mapManageError(err)
            }
        },
    }
}

function mapManageError(err: any): MessageCenterError {
    if (err instanceof MessageCenterError) return err
    if (err instanceof GroupManageError || err instanceof FriendRemarkError) {
        const status = err.code === 'notRoomAdmin' ? 403
            : err.code === 'wechatOffline' ? 503
                : ['invalidRoom', 'invalidMember', 'invalidFriend', 'emptyName', 'tooLong', 'tooFewMembers', 'tooManyMembers'].includes(err.code) ? 400
                    : err.code === 'endpointUnsupported' ? 501
                        : 502
        return new MessageCenterError(err.code, status, err.message)
    }
    return new MessageCenterError('manageFailed', 502, String(err?.message || '操作失败'))
}