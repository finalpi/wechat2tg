import fs from 'node:fs'
import {Emoji, Voice, WxBot} from 'wx2tg-puppet'
import {loginApi} from 'wx2tg-puppet/dist/api/LoginApi'
import {Message as WxMessage} from 'wx2tg-puppet'
import {ConfigurationService} from '../service/ConfigurationService'
import QRCode from 'qrcode'
import {config} from '../config'
import {TelegramGroupOperateService} from '../service/TelegramGroupOperateService'
import {BindGroupService} from '../service/BindGroupService'
import {BlacklistService} from '../service/BlacklistService'
import {UserMTProtoClient} from './UserMTProtoClient'
import {BindGroup} from '../entity/BindGroup'
import {FormatUtils} from '../util/FormatUtils'
import {formatMessageIdentity, formatMessageQuote, isFallbackSelfIdentity, messageIdentityTemplate, messageIdentityKind, templateUsesMemberName} from '../util/MessageTemplates'
import {AbstractClient} from '../base/BaseClient'
import BaseMessage from '../base/BaseMessage'
import {ClientFactory} from './factory/ClientFactory'
import {SimpleMessageSendQueueHelper} from '../util/SimpleMessageSendQueueHelper'
import {Markup, Telegraf} from 'telegraf'
import {MessageService} from '../service/MessageService'
import {Message} from '../entity/Message'
import {FileUtils} from '../util/FileUtils'
import {setWechatFileNotice} from '../util/WechatFileNotice'
import {getGeWeChatDataSource} from '../data-sourse'
import {messageEvents} from '../webui/message-events'
import {ConverterHelper} from '../util/FfmpegUtils'
import {MessageTypeUtils} from '../util/MessageTypeUtils'
import {EmojiConverter} from '../util/EmojiUtils'
import {extractMiniProgramWebUrl, getChatHistory, getMiniprogram} from '../util/handleMsg'
import {WeVideo} from 'wx2tg-puppet'
import {FileBox} from 'file-box'
import I18n from '../i18n'
import {LogUtils} from '../util/LogUtil'
import {WebMessageStore} from '../webui/message-store'
import {isControlMessage} from '../webui/message-visibility'
import {wechatRedPacketNotice,readPayMsgRedPacket} from '../util/WechatRedPacket'
import {decorateRedPacketMessage} from '../util/RedPacketMessage'
import {decorateTransferMessage,observeTransferReceipt} from '../util/TransferMessage'
import {TelegramOutbox,TelegramOutboxEntry} from '../webui/telegram-outbox'
import {quoteXML,sendQuote} from '../webui/quotes'
import {revokeWechat} from '../webui/revoke'
import {withNativeWechatReceipt} from '../webui/wechat-receipt'
import {sendWechatLocation} from '../util/WechatLocation'
import {sendWechatLargeFile, shouldUseWechatLargeFileUpload} from '../util/WechatLargeFile'
import {tryDownloadWechatTpMedia, type TpMediaKind} from '../util/WechatTpMedia'
import {extractVideoFrameCover, extractWechatVideoMeta} from '../util/TelegramVideoCover'
import {fitWechatVideo, WECHAT_VIDEO_SEND_LIMIT} from '../util/WechatVideo'
import {isWechatNetworkError, isWechatOversizedVideoError, WECHAT_TRANSPORT_RETRY_DELAYS_MS} from '../util/WechatSendErrors'
import {buildWechatChannelsPreview} from '../util/WechatChannels'
import {getWechatCallStatus, formatWechatCallStatus} from '../util/WechatCallStatus'
import {isSameTelegramDestination} from '../util/TelegramTopicUtils'
import {WechatAccountClassificationService} from '../service/WechatAccountClassificationService'
import {detectWechatSelfMention, linkWechatSelfMentionsHtml} from '../util/WechatSelfMention'
import {ChatForumService} from '../service/ChatForumService'
import {createGroupMemberNameResolver} from '../service/GroupMemberNameService'
import {createGroupMentionService} from '../webui/mentions'
import {solitaireJoins} from '../service/SolitaireService'
import {emitWechatAutomation} from '../automation/events'
import {LoginQrDelivery} from '../util/LoginQrDelivery'
import {loginEvent} from '../util/LoginDiagnostics'
import {readLinkDetails,linkArticles,articleText} from '../webui/articles'
import {
    buildRemarkCallbackData,
    fetchFriendCardProfile,
    formatNewFriendCardHtml,
    isEditableFriendWxId,
    isNewFriendAddedNotice,
} from '../service/WechatFriendRemarkService'


export class WeChatClient extends AbstractClient {
    get wxInfo() {
        return this._wxInfo
    }

    private configurationService = ConfigurationService.getInstance()
    private groupOperate: TelegramGroupOperateService
    private bindGroupService: BindGroupService
    private sendQueueHelper: SimpleMessageSendQueueHelper
    private scanMsgId: number = undefined
    private qrDelivery?: LoginQrDelivery
    private messageService: MessageService
    private friendshipList = []
    private _wxInfo
    private groupMemberName?: ReturnType<typeof createGroupMemberNameResolver>
    private telegramOutbox?:TelegramOutbox
    private telegramSendContexts?:WeakMap<BaseMessage,{entry:TelegramOutboxEntry|null;journal?:TelegramOutbox;binding:BindGroup;legacy?:Message}>
    // 登陆时间
    private startTime
    private loginReady: Promise<void> | undefined
    // 正在创建的群组 Map，用于防止并发创建重复群组
    private creatingGroups: Map<string, Promise<BindGroup>> = new Map()

    private static instance = undefined

    static getInstance(): WeChatClient {
        if (!WeChatClient.instance) {
            WeChatClient.instance = new WeChatClient()
        }
        return WeChatClient.instance
    }

    private constructor() {
        super()
        // 重新初始化 logger，使用固定的类别名（避免被 NODE_ENV 影响）
        this.logger = LogUtils.config().getLogger('WechatBot')
        this.groupOperate = new TelegramGroupOperateService(BindGroupService.getInstance(), UserMTProtoClient.getInstance().client)
        this.bindGroupService = BindGroupService.getInstance()
        this.messageService = MessageService.getInstance()
        this.client = new WxBot({
            baseUrl: config.BASE_API,
            databasePath: 'storage/db/puppet.db',
            deviceType: config.DEVICE_TYPE,
            mode: config.MODE,
            callbackPort: parseInt(config.CALLBACK_PORT),
            ProxyIp: config.WX_PROXY_HOST,
            ProxyUser: config.WX_PROXY_USERNAME,
            ProxyPassword: config.WX_PROXY_PASSWORD
        })
        this.hasReady = true
        this.init()
        this.sendQueueHelper = new SimpleMessageSendQueueHelper(this.sendTextMsg.bind(this), 150)
    }

    getFriendShipByWxId(wxId: string) {
        return this.friendshipList.find(item => item.formId === wxId)
    }

    getCardByWxId(wxId: string) {
        return this.friendshipList.find(item => item.username === wxId)
    }

    private outboundJournal(){
        if(process.env.WEBUI_ENABLED === 'false')return undefined
        try{return this.telegramOutbox || (this.telegramOutbox = TelegramOutbox.getInstance())}
        catch{this.logger.warn('WebUI Telegram send journal is unavailable');return undefined}
    }

    private async recordTelegramJournal<T>(action:()=>Promise<T>,fallback:T):Promise<T>{
        try{return await action()}
        catch{this.logger.warn('WebUI Telegram send journal could not be updated');return fallback}
    }

    private reportWechatSendFailure(message:BaseMessage,error:any,notice = '消息发送失败！'){
        this.logger.error(error)
        const bot:Telegraf = WeChatClient.getSpyClient('botClient')?.client
        if(bot?.telegram)void bot.telegram.sendMessage(message.chatId,notice,{message_thread_id:message.threadId,reply_parameters:{message_id:parseInt(message.id)}}).catch(()=>undefined)
    }

    private markWechatRejection(error:any){
        const msg = String(error?.message || '')
        // A timeout or reset can happen after WeChat accepted the message, so it
        // is not proof of rejection: keep the result unknown for manual review.
        const network = isWechatNetworkError(error)
        if(error && typeof error === 'object' && (error.code === 'wechatSendRejected' || (!network && (/(?:发送|上传)(?:文本|图片|文件|引用|语音|视频|表情)(?:消息)?失败[:：]/.test(msg) || (error.response?.status >= 400 && error.response?.status < 500)))))error.deliveryRejected = true
        if (/用户可能退出|已退出登录|未找到登录信息|登录上下文不存在|登录.*(?:失效|过期)/.test(msg)) {
            this.hasLogin = false
            this.loginReady = undefined
            loginEvent('session-expired-on-send', {source: 'bridge'})
        }
        return error
    }

    private async saveTelegramWechatReceipt(context:{legacy?:Message;binding:BindGroup},message:BaseMessage,receipt:any,sourceType:string,sourceText?:string){
        if(!receipt?.newMsgId || ['undefined','null','0'].includes(String(receipt.newMsgId)))return
        try{
            const entity = context.legacy || Object.assign(new Message(),{chatId:message.chatId,threadId:message.threadId,conversationWxId:context.binding.wxId,tgBotMsgId:parseInt(message.id),wxSenderId:this._wxInfo?.wxid || '',type:message.type,content:message.content})
            entity.wxMsgId = String(receipt.newMsgId);entity.msgId = String(receipt.msgId || '');entity.createTime = Number(receipt.createTime) || Math.floor(Date.now() / 1000);entity.toWxid = receipt.toWxid || context.binding.wxId;entity.source_type = sourceType
            if(sourceText !== undefined)entity.source_text = sourceText
            context.legacy = await this.messageService.createOrUpdate(entity) || entity
        }catch{this.logger.warn('WeChat send succeeded but its legacy receipt could not be saved')}
    }

    private async sendTextMsg(message: BaseMessage) {
        const contexts = this.telegramSendContexts || (this.telegramSendContexts = new WeakMap())
        let context = contexts.get(message),attempted = false,release = ()=>undefined
        try{
            if(!context){
                const binding = await this.bindGroupService.resolveTelegram(message.chatId, message.threadId)
                if(!binding)return
                message.threadId = binding.threadId ?? message.threadId
                message.conversationWxId = binding.wxId
                const journal = this.outboundJournal(),entry = journal ? await this.recordTelegramJournal(()=>journal.begin(message,{wxId:binding.wxId,selfId:this._wxInfo?.wxid || '',selfName:this._wxInfo?.nickName}),null) : null
                if(entry?.duplicate)return
                context = {entry,journal,binding};contexts.set(message,context)
            }
            const {binding,journal,entry} = context
            if(!this.hasReady || !this.hasLogin)throw new Error('wechatOffline')
            const quoteMsg = message.param?.replyMessageId ? await this.messageService.getByBotMsgId(binding.chatId,message.param.replyMessageId,message.threadId) : null
            const destination = binding.type === 0 ? await this.client.Contact.find({id:binding.wxId}) : await this.client.Room.find({id:binding.wxId})
            if(!destination)throw new Error('recipientMissing')
            let body = String(message.content ?? ''),source = body,wireType = 1,appType:number|undefined,reference:Message|null = null
            const explicitAt = binding.type !== 0 && typeof message.param?.at === 'string' ? message.param.at.trim() : ''
            const senderPrefix = config.TELEGRAM_SENDER_NAME_PREFIX && message.sender && message.sender !== '{me}' ? message.sender.trim() : ''
            if(senderPrefix && !explicitAt && !/^@all(?:\s|$)/i.test(body.trimStart())){body = `${senderPrefix}: ${body}`;source = body}
            if(!explicitAt && quoteMsg && /^[1-9]\d{0,19}$/.test(String(quoteMsg.wxMsgId || ''))){
                reference = quoteMsg;wireType = 49;appType = 57
                const types = {text:1,image:3,voice:34,video:43,emoji:47,file:49,link:49,quote:49,chat_histroy:49,location:48,contact:42}
                source = quoteXML(body,{id:quoteMsg.id || 0,remoteId:String(quoteMsg.wxMsgId),wxId:binding.wxId,senderId:quoteMsg.wxSenderId || binding.wxId,name:String(quoteMsg.sender || quoteMsg.wxSenderId || '').replace(/<[^>]*>/g,''),type:Number(quoteMsg.source_type) || types[quoteMsg.source_type] || 1,preview:String(quoteMsg.content || '').slice(0,500),content:String(quoteMsg.source_text || quoteMsg.content || '')})
            }else if(!explicitAt && binding.type !== 0 && body.startsWith('@all')){
                body = '@所有人\u2005' + body.replace('@all','').trimStart();source = body
            }
            if(journal)release = await this.recordTelegramJournal(()=>journal.attempt(entry,{body,quote:reference,wireType,appType,source}),()=>undefined)
            attempted = true
            let result: any
            if (explicitAt) {
                const mentionSvc = createGroupMentionService(() => this._wxInfo?.wxid || '')
                result = await mentionSvc.send(binding.wxId, body, explicitAt)
                this.logger.debug(`群 @ 消息已发送: to=${binding.wxId}, at=${explicitAt}, newMsgId=${result?.newMsgId || ''}`)
            } else if (reference) {
                result = await sendQuote(binding.wxId,this._wxInfo?.wxid || '',source)
            } else if (binding.type !== 0 && String(message.content).startsWith('@all')) {
                result = await destination.say(String(message.content).replace('@all',''),'@all')
            } else {
                result = await destination.say(body)
            }
            if(journal)await this.recordTelegramJournal(()=>journal.complete(entry,result,{wireType,appType,source}),undefined)
            await this.saveTelegramWechatReceipt(context,message,result,reference ? 'quote' : 'text',source)
            const reactionMsgId = Number(message.param?.mentionReactionMessageId || 0)
            if (explicitAt && reactionMsgId > 0) {
                const bot: Telegraf = WeChatClient.getSpyClient('botClient')?.client
                if (bot?.telegram) {
                    void (bot.telegram as any).setMessageReaction?.(message.chatId, reactionMsgId, [{type: 'emoji', emoji: '👌'}]).catch(() => undefined)
                }
            }
        }catch(error){
            const rejection = this.markWechatRejection(error)
            if(context?.journal)await this.recordTelegramJournal(()=>context.journal.fail(context.entry,rejection,{attempted}),undefined)
            if(!attempted){
                // Safe to retry before the message ever reached WeChat.
                throw error
            }
            this.reportWechatSendFailure(message,error)
        }finally{try{release()}catch{this.logger.warn('Telegram send echo tracking could not be released')}}
    }

    async login(): Promise<boolean> {
        if (!WeChatClient.getSpyClient('wxClient')) {
            const clientFactory = new ClientFactory()
            WeChatClient.addSpyClient({
                interfaceId: 'wxClient',
                client: clientFactory.create('wxClient')
            })
        }
        if (this.scanMsgId) {
            const tgBotClient: Telegraf = WeChatClient.getSpyClient('botClient').client
            this.configurationService.getConfig().then(config => {
                tgBotClient.telegram.sendMessage(config.chatId, '请扫描二维码登录,第一次登录加载时间较长，请耐心等待', {
                    reply_parameters: {
                        message_id: this.scanMsgId
                    }
                })
            })
            return
        }
        // Callback mode can deliver messages before start() resolves.
        this.startTime = Math.floor(Date.now() / 1000)
        this.client.start().then(async () => {
            const ds = getGeWeChatDataSource()
            const ready = ds.isInitialized ? Promise.resolve() : ds.initialize()
            ready.then(() => {
                this.logger.info('DataSource initialized')
                messageEvents?.publish({type: 'status'})
                messageEvents?.publish({type: 'contacts'})
            }).catch((e) => {
                this.logger.error('DataSource initialize failed', e)
            })
        })
        return true
    }

    private waitForLogin(): Promise<void> {
        if (!this.loginReady) {
            const pending = (async () => {
                for (let attempt = 0; attempt < 3; attempt++) {
                    try {
                        const info = await this.client.info()
                        if (!info?.wxid) throw new Error('微信账号信息尚未就绪')
                        this._wxInfo = info
                        this.hasLogin = true
                        return
                    } catch (error) {
                        if (attempt === 2) throw error
                        await new Promise(resolve => setTimeout(resolve, 1000))
                    }
                }
            })()
            this.loginReady = pending
            // A transient failure must not leave every subsequent message behind a rejected gate.
            void pending.catch(() => {
                if (this.loginReady === pending) this.loginReady = undefined
            })
        }
        return this.loginReady
    }

    async loginSuccess() {
        this.qrDelivery?.cancel()
        loginEvent('login-succeeded', {source: 'bridge'})
        // Notifications and binding maintenance are not prerequisites for receiving messages.
        const config = await this.configurationService.getConfig()
        const botSpy = WeChatClient.getSpyClient('botClient') as any
        const tgBotClient: Telegraf = botSpy.client
        const i18n = I18n.getInstance()
        const interactive = Boolean(this.scanMsgId)
        if (typeof botSpy?.notifyWechatLoginSuccess === 'function') {
            void botSpy.notifyWechatLoginSuccess(config.chatId, {interactive}).catch(() => loginEvent('login-notification-failed', {source: 'bridge'}))
        } else {
            void tgBotClient.telegram.sendMessage(config.chatId, i18n.t('wechat.login_success')).catch(() => loginEvent('login-notification-failed', {source: 'bridge'}))
        }
        if (this.scanMsgId) {
            void tgBotClient.telegram.deleteMessage(config.chatId, this.scanMsgId).catch(() => loginEvent('qr-delete-failed', {source: 'bridge'}))
            this.scanMsgId = undefined
        }

        // 登录后更新群组绑定信息
        // 修复错误绑定的群聊信息
        await this.bindGroupService.fixGroup()
        if (config.syncWechat) {
            setTimeout(async () => {
                try {
                    const allBind = await this.bindGroupService.getAllBindings()
                    for (const bindGroup of allBind) {
                        // Space completed updates apart; equal-delay timers otherwise launch one burst.
                        await new Promise(resolve => setTimeout(resolve, 500))
                        try {
                            await this.updateBindingMetadata(bindGroup)
                        } catch (error) {
                            this.logger.warn('Startup group metadata update failed:', error?.message)
                        }
                    }
                } catch (error) {
                    this.logger.warn('Startup group metadata synchronization unavailable:', error?.message)
                }
            }, 10000)
        }
    }

    async logout(): Promise<boolean> {
        this.hasLogin = false
        this.loginReady = undefined
        return true
    }

    /** Probe wx2tg-server with HeartBeat to verify whether a locally "logged-in"
     * session is actually still alive or was silently kicked offline. */
    async isSessionAlive(): Promise<boolean> {
        if (!this.hasLogin || !this._wxInfo?.wxid) return false
        try {
            const heartbeat = (await loginApi.HeartBeat(this._wxInfo.wxid))?.data as {
                Success?: boolean; Code?: number; Message?: string;
                Data?: {BaseResponse?: {ret?: number}; baseResponse?: {ret?: number}};
            } | undefined
            const native = heartbeat?.Data?.BaseResponse ?? heartbeat?.Data?.baseResponse
            if (heartbeat?.Success === true && heartbeat.Code === 0 && native?.ret === 0) {
                return true
            }
            // Explicit non-active response from wx2tg-server proves the session is gone.
            if (heartbeat && typeof heartbeat === 'object') {
                this.hasLogin = false
                this.loginReady = undefined
                loginEvent('session-probe-expired', {source: 'bridge', code: heartbeat.Code})
                return false
            }
        } catch {
            // Transient network error does not prove logout; let /login force override.
        }
        return true
    }

    async resetForRelogin(clearCache = false): Promise<void> {
        this.qrDelivery?.cancel()
        this.scanMsgId = undefined
        this.hasLogin = false
        this.loginReady = undefined
        if (clearCache && typeof this.client?.clearCache === 'function') {
            await this.client.clearCache().catch(() => undefined)
        }
    }

    private mediaSendChains?:Map<string,Promise<unknown>>

    /** Serialize media sends per conversation: concurrent videos multiply peak memory on small hosts. */
    private serializeMediaSend<T>(key:string,task:()=>Promise<T>):Promise<T> {
        const chains = this.mediaSendChains || (this.mediaSendChains = new Map())
        const previous = chains.get(key) || Promise.resolve()
        const run = previous.then(task, task)
        const tail = run.then(()=>undefined,()=>undefined)
        chains.set(key, tail)
        void tail.then(()=>{if(chains.get(key) === tail)chains.delete(key)})
        return run
    }

    async sendMessage(message: BaseMessage): Promise<boolean> {
        if(message.type === 1 && message.file){
            const key = String(message.conversationWxId || message.wxId || message.chatId || '')
            return this.serializeMediaSend(key, () => this.deliverMessage(message))
        }
        return this.deliverMessage(message)
    }

    private async deliverMessage(message: BaseMessage): Promise<boolean> {
        let context:{entry:TelegramOutboxEntry|null;journal?:TelegramOutbox;binding:BindGroup;legacy?:Message},attempted = false,release = ()=>undefined
        try {
            const binding = await this.bindGroupService.resolveTelegram(message.chatId, message.threadId)
            if(!binding)return false
            message.threadId = binding.threadId ?? message.threadId
            message.conversationWxId = binding.wxId
            message.wxId = binding.wxId
            const journal = this.outboundJournal(),entry = journal ? await this.recordTelegramJournal(()=>journal.begin(message,{wxId:binding.wxId,selfId:this._wxInfo?.wxid || '',selfName:this._wxInfo?.nickName}),null) : null
            if(entry?.duplicate)return true
            context = {entry,journal,binding}
            const contexts = this.telegramSendContexts || (this.telegramSendContexts = new WeakMap())
            contexts.set(message,context)
            if(!this.hasReady || !this.hasLogin){
                const error = new Error('wechatOffline')
                if(journal)await this.recordTelegramJournal(()=>journal.fail(entry,error,{attempted:false}),undefined)
                if(message.type === 5)this.reportWechatSendFailure(message,error,'微信未登录，位置未发送。')
                return false
            }
            try{
                const entity = Object.assign(new Message(),{chatId:message.chatId,threadId:message.threadId,conversationWxId:binding.wxId,tgBotMsgId:parseInt(message.id),wxSenderId:this._wxInfo?.wxid || '',type:message.type,content:message.content,createTime:Math.floor(Date.now() / 1000)})
                context.legacy = await this.messageService.createOrUpdate(entity) || entity
            }catch{this.logger.warn('Telegram send legacy record could not be saved')}
            if(message.type === 0){
                this.sendQueueHelper.addMessageWithMsgId(parseInt(message.id),message)
                return true
            }
            if(message.type === 5){
                const source = message.source_text, selfId = this._wxInfo?.wxid
                if(!message.location || !source || !selfId)throw new Error('wechatLocationMissing')
                if(journal)release = await this.recordTelegramJournal(()=>journal.attempt(entry,{wireType:48,source}),()=>undefined)
                attempted = true
                const result = await sendWechatLocation(binding.wxId,selfId,source,config.SEND_TO_WX_TIMEOUT)
                if(journal)await this.recordTelegramJournal(()=>journal.complete(entry,result,{wireType:48,source}),undefined)
                await this.saveTelegramWechatReceipt(context,message,result,'location',source)
                return true
            }
            if(!message.file)throw new Error('attachmentMissing')
            let file
            let videoFileFallback: FileBox | undefined
            let videoTransportRetry = false
            let videoUploadBytes = 0
            let videoProgressStage = '正在发送视频到微信'
            const name = message.file.fileName
            const videoMessage = name.endsWith('.mp4')
            let wireType = videoMessage ? 43 : name.startsWith('语音') && name.endsWith('mp3') ? 34 : name.endsWith('.gif') ? 47 : /\.(jpg|jpeg|png|bmp|webp)$/i.test(name) ? 3 : 49
            let appType = wireType === 49 ? 6 : undefined
            const mediaSenderPrefix = config.TELEGRAM_SENDER_NAME_PREFIX && message.sender && message.sender !== '{me}'
                ? message.sender.replace(/[/\\:*?"<>|\r\n]+/g, ' ').trim()
                : ''
            let pendingSenderLabel = ''
            if(mediaSenderPrefix){
                if(wireType === 49){
                    const filePrefix = `${mediaSenderPrefix} - `
                    if(!message.file.fileName.startsWith(filePrefix)){
                        message.file.fileName = `${filePrefix}${message.file.fileName}`
                    }
                }else if(!(context as any).senderLabelSent){
                    const captionText = String(message.content ?? '').trim()
                    // Send the label only after the media succeeds; otherwise a
                    // failed video leaves a bare "Name:" bubble in WeChat.
                    if(!captionText || captionText === message.file.fileName) pendingSenderLabel = mediaSenderPrefix
                }
            }
            const declaredBytes = message.file.fileSize ?? message.file.file?.length ?? 0
            if (shouldUseWechatLargeFileUpload(wireType, declaredBytes)) {
                const selfId = this._wxInfo?.wxid
                if (!selfId) throw new Error('wechatOffline')
                const largeSource = message.file.filePath
                    ? {filePath: message.file.filePath, size: declaredBytes}
                    : message.file.file
                this.logger.info(`通过微信大文件 CDN 通道流式发送: tgMsgId=${message.id}, toWxid=${binding.wxId}, fileName=${message.file.fileName}, size=${this.formatBytes(declaredBytes)}, streaming=${Boolean(message.file.filePath)}`)
                if (journal) release = await this.recordTelegramJournal(() => journal.attempt(entry, {wireType, appType}), () => undefined)
                attempted = true
                const result = await sendWechatLargeFile(binding.wxId, selfId, message.file.fileName, largeSource, config.SEND_TO_WX_TIMEOUT, undefined, message.file.onUploadProgress)
                if (journal) await this.recordTelegramJournal(() => journal.complete(entry, result, {wireType, appType}), undefined)
                await this.saveTelegramWechatReceipt(context, message, result, 'file')
                return true
            }
            const fileBuffer = message.file.file?.length
                ? message.file.file
                : message.file.filePath
                    ? await fs.promises.readFile(message.file.filePath)
                    : message.file.file
            if (videoMessage) {
                const reportProgress = message.file.onTransferProgress
                const compressionLabel = `正在压缩视频（${this.formatBytes(fileBuffer.length)}）…`
                reportProgress?.({phase: 'wx-compress-0', stageLabel: compressionLabel, percent: 0})
                const fitted = await fitWechatVideo(fileBuffer, WECHAT_VIDEO_SEND_LIMIT, line => this.logger.info(line), (percent, attempt) => {
                    reportProgress?.({
                        phase: `wx-compress-${attempt}`,
                        stageLabel: attempt === 0 ? compressionLabel : `正在压缩视频（${this.formatBytes(fileBuffer.length)}，第 ${attempt + 1} 次尝试）…`,
                        percent,
                    })
                })
                const videoBuffer = fitted.buffer
                videoUploadBytes = videoBuffer.length
                if (fitted.compressed) this.logger.info(`视频已压缩以适配微信: tgMsgId=${message.id}, ${this.formatBytes(fileBuffer.length)} -> ${this.formatBytes(videoBuffer.length)}`)
                message.file.fileName = new Date().getTime() + 'video.mp4'
                videoTransportRetry = true
                if (fitted.overLimit) {
                    // WeChat rejects video messages this large (ret=-104): deliver the bytes as a file instead.
                    this.logger.warn(`视频压缩后仍超过微信视频上限，改为文件发送: tgMsgId=${message.id}, size=${this.formatBytes(videoBuffer.length)}`)
                    file = FileBox.fromBuffer(videoBuffer, message.file.fileName)
                    wireType = 49
                    appType = 6
                    videoProgressStage = '正在发送文件到微信'
                } else {
                    videoProgressStage = '正在发送视频到微信'
                    FileUtils.saveFile(videoBuffer, message.file.fileName)
                    this.logger.info(`开始处理视频文件: tgMsgId=${message.id}, fileName=${message.file.fileName}, size=${this.formatBytes(videoBuffer.length)}`)
                    // 提取视频封面
                    const ffmpegUtil = new ConverterHelper()
                    const videoPath = `save-files/_temp/${message.file.fileName}`
                    const thumbPath = `save-files/_temp/${message.file.fileName}.jpg`
                    try {
                        await ffmpegUtil.extractThumbnail(videoPath, thumbPath)
                        const fbt = FileBox.fromFile(thumbPath, message.file.fileName + '.jpg')
                        file = new WeVideo({
                            thumbBase64: await fbt.toBase64(), // 视频封面
                            videoBase64: videoBuffer.toString('base64'), // 视频文件url
                            videoDuration: Math.max(1, Math.round(Number(message.file.duration) || 9)), // 视频时长单位秒 似乎随便传个值就行
                        })
                        videoFileFallback = FileBox.fromBuffer(videoBuffer, message.file.fileName)
                    } finally {
                        await fs.promises.unlink(thumbPath).catch(() => undefined)
                    }
                }
                reportProgress?.({
                    phase: 'wx-upload',
                    stageLabel: `${videoProgressStage}（${this.formatBytes(videoUploadBytes)}）…`,
                })
            } else if(message.file.fileName.startsWith('语音') && message.file.fileName.endsWith('mp3')){
                const fbv = FileBox.fromBuffer(fileBuffer, message.file.fileName)
                file = new Voice({
                    voiceBase64: await fbv.toBase64(),
                    voiceDuration: message.file.duration * 1000 || 9000,
                    type: 2
                })
            }else if(message.file.fileName.endsWith('.gif')) {
                const fbe = FileBox.fromBuffer(fileBuffer, message.file.fileName)
                file = new Emoji({
                    emojiBase64: await fbe.toBase64()
                })
            } else {
                file = FileBox.fromBuffer(fileBuffer, message.file.fileName)
            }
            const destination = binding.type === 0 ? await this.client.Contact.find({id:binding.wxId}) : await this.client.Room.find({id:binding.wxId})
            if(!destination)throw new Error('recipientMissing')
            if(journal)release = await this.recordTelegramJournal(()=>journal.attempt(entry,{wireType,appType}),()=>undefined)
            attempted = true
            const sendWithTransportRetry = async (payload: any, retryable: boolean, label: string): Promise<any> => {
                for (let attempt = 0; ; attempt++) {
                    try {
                        const deliver = () => wireType === 49 ? withNativeWechatReceipt(() => destination.say(payload)) : destination.say(payload)
                        return await deliver()
                    } catch (error: any) {
                        if (!retryable || attempt >= WECHAT_TRANSPORT_RETRY_DELAYS_MS.length || !isWechatNetworkError(error)) throw error
                        const delay = WECHAT_TRANSPORT_RETRY_DELAYS_MS[attempt]
                        videoProgressStage = `${label}重试中`
                        message.file?.onTransferProgress?.({phase: 'wx-upload', stageLabel: `${label}网络中断，${delay / 1000} 秒后重试 (${attempt + 1}/${WECHAT_TRANSPORT_RETRY_DELAYS_MS.length})…`})
                        this.logger.warn(`${label}遇到网络中断，${delay / 1000} 秒后重试 (${attempt + 1}/${WECHAT_TRANSPORT_RETRY_DELAYS_MS.length}): tgMsgId=${message.id}, fileName=${message.file.fileName}, error=${error?.message || error}`)
                        await new Promise(resolve => setTimeout(resolve, delay))
                    }
                }
            }
            let videoProgressTimer: NodeJS.Timeout | undefined
            if (videoTransportRetry && message.file.onTransferProgress) {
                const startedAt = Date.now()
                videoProgressTimer = setInterval(() => {
                    message.file?.onTransferProgress?.({
                        phase: 'wx-upload',
                        stageLabel: `${videoProgressStage}（${this.formatBytes(videoUploadBytes)}，已用时 ${Math.floor((Date.now() - startedAt) / 1000)} 秒）…`,
                    })
                }, 6500)
                videoProgressTimer.unref?.()
            }
            let result: any
            try {
                try{
                    result = await sendWithTransportRetry(file, videoTransportRetry, '视频发送')
                }catch(error:any){
                    // WeChat rejects oversized video messages with ret=-104; deliver the same bytes as a file.
                    if(!videoFileFallback || !isWechatOversizedVideoError(error))throw error
                    this.logger.warn(`微信拒绝视频消息 (ret=-104)，改用文件发送: tgMsgId=${message.id}, fileName=${message.file.fileName}`)
                    wireType = 49
                    appType = 6
                    videoProgressStage = '正在改为文件发送到微信'
                    message.file?.onTransferProgress?.({phase: 'wx-upload', stageLabel: `${videoProgressStage}（${this.formatBytes(videoUploadBytes)}）…`})
                    result = await sendWithTransportRetry(videoFileFallback, true, '视频文件回退发送')
                    videoFileFallback = undefined
                }
            } finally {
                if (videoProgressTimer) clearInterval(videoProgressTimer)
            }
            if(journal)await this.recordTelegramJournal(()=>journal.complete(entry,result,{wireType,appType}),undefined)
            await this.saveTelegramWechatReceipt(context,message,result,({3:'image',34:'voice',43:'video',47:'emoji',49:'file'})[wireType])
            if(pendingSenderLabel){
                (context as any).senderLabelSent = true
                try{await destination.say(`${pendingSenderLabel}:`)}catch{ /* labeling must not fail the delivered media */ }
            }
            return true
        }catch(error){
            const rejection = this.markWechatRejection(error)
            if(context?.journal)await this.recordTelegramJournal(()=>context.journal.fail(context.entry,rejection,{attempted}),undefined)
            if(message.type === 5){
                const uncertain = attempted && !rejection?.deliveryRejected
                // Axios errors can contain the recipient and exact coordinates in the request config.
                this.reportWechatSendFailure(message,new Error(uncertain ? 'wechatLocationUnconfirmed' : 'wechatLocationSendFailed'),
                    uncertain ? '位置发送结果未确认，请先在微信中核对，避免重复发送。' : '位置发送失败。')
            }else this.reportWechatSendFailure(message,error)
            return false
        }finally{try{release()}catch{this.logger.warn('Telegram send echo tracking could not be released')}}
    }

    private formatBytes(bytes: number): string {
        if (!bytes) {
            return '0B'
        }

        const units = ['B', 'KB', 'MB', 'GB']
        const index = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1)
        return `${(bytes / Math.pow(1024, index)).toFixed(2)}${units[index]}`
    }

    // eslint-disable-next-line @typescript-eslint/no-unused-vars
    handlerMessage(_event: Event, _message: BaseMessage): Promise<unknown> {
        throw new Error('Method not implemented.')
    }

    private init() {
        const i18n = I18n.getInstance()

        this.client.on('login-state', detail => loginEvent(detail?.event, {...detail, source: 'sdk'}))
        this.client.on('scan', qr => { // 需要用户扫码时返回对象qrcode.content为二维码内容 qrcode.url为转化好的图片地址
            this.hasLogin = false
            this.qrDelivery ||= new LoginQrDelivery({
                context: async () => ({chatId: (await this.configurationService.getConfig()).chatId,
                    telegram: WeChatClient.getSpyClient('botClient').client.telegram}),
                render: content => QRCode.toBuffer(content, {width: 300}),
                getMessageId: () => this.scanMsgId,
                setMessageId: id => {this.scanMsgId = id},
                caption: () => i18n.t('wechat.scan_qr_code'),
                event: (event, detail) => loginEvent(event, {...detail, source: 'bridge'})
            })
            this.qrDelivery.show(qr.content, qr.expiresAt)
        })

        this.client.on('loginFail', content => {
            this.configurationService.getConfig().then(config => {
                const tgBotClient: Telegraf = WeChatClient.getSpyClient('botClient').client
                const i18n = I18n.getInstance()
                if (content.msg.includes('请提交验证码后登录')) {
                    tgBotClient.telegram.sendMessage(config.chatId, i18n.t('wechat.login_fail'))
                }
            })
        })

        this.client.on('all', () => { // 如需额外的处理逻辑可以监听 all 事件 该事件将返回回调地址接收到的所有原始数据
        })

        this.client.on('friendship', (friendship) => {
            this.friendshipList.push(friendship)
            if (this.friendshipList.length > 500) this.friendshipList.splice(0, this.friendshipList.length - 500)
            const tgBotClient: Telegraf = WeChatClient.getSpyClient('botClient')?.client
            if (!tgBotClient?.telegram) return
            void this.configurationService.getConfig().then(config => {
                const name = `<b>${FormatUtils.escapeHtml(String(friendship.fromName || ''))}</b>`
                const hello = FormatUtils.escapeHtml(String(friendship.hello?.() || '').trim())
                const body = i18n.t('wechat.friend_request', {name, hello: hello || '—'})
                return tgBotClient.telegram.sendMessage(config.chatId, body, {
                    parse_mode: 'HTML',
                    reply_markup: {
                        inline_keyboard: [[{text: i18n.t('wechat.accept'), callback_data: `fr:${friendship.formId}`, style: 'success'}]]
                    } as any
                })
            }).catch(err => this.logger.error('发送好友申请通知失败:', err))
        })

        this.client.on('message', (msg) => {
            void(async()=>{
                if(process.env.WEBUI_ENABLED !== 'false')await WebMessageStore.getInstance().observe(msg).catch(()=>this.logger.warn('WebUI message capture failed'))
                await this.onMessage(msg)
            })().catch(()=>this.logger.error('Wechat message handling failed'))
        })

        this.client.on('logout', () => {
            this.qrDelivery?.cancel()
            this.hasLogin = false
            this.loginReady = undefined
            loginEvent('client-logged-out', {source: 'bridge'})
        })

        this.client.on('contacts-updated', () => {
            // Directory sync finishes after login in newer SDKs; refresh the list
            // without resetting account readiness or repeating login maintenance.
            messageEvents?.publish({type: 'contacts'})
        })

        this.client.on('login', () => {
            this.qrDelivery?.cancel()
            messageEvents?.publish({type: 'contacts'})
            this.loginReady = undefined
            void this.waitForLogin().then(() => this.loginSuccess())
                .catch(error => this.logger.error('初始化微信登录状态失败:', error))
        })
    }

    async onMessage(msg: WxMessage) {
        // The puppet emits login before dispatch, but async listeners are not awaited by EventEmitter.
        await this.waitForLogin()
        if(isControlMessage(String(msg.type()),String(msg._xml || msg.text() || '')))return
        if(process.env.WEBUI_ENABLED !== 'false' && await WebMessageStore.getInstance().isManagedEcho(msg))return
        const payRedPacket = (!msg.type() || msg.type() === WxMessage.Type.Unknown)
            ? readPayMsgRedPacket(String(msg._xml || msg.text() || ''))
            : undefined
        const effectiveMsgId = payRedPacket?.msgSvrId || msg.newMsgId
        if(msg.type() === WxMessage.Type.File)this.logger.debug('收到微信文件消息（隐藏附件凭据）')
        else if(msg.type() === WxMessage.Type.RedPacket || payRedPacket || /<wcpayinfo\b/i.test(String(msg._xml || '')))this.logger.debug('收到微信支付消息（隐藏支付载荷）')
        else this.logger.debug(`收到微信消息: type=${msg.type()}, msgId=${msg.newMsgId}, toId=${msg.toId}, text=${msg.text()?.substring(0, 100)}, xml=${msg._xml}`)

        // TODO: 只处理新消息，丢弃历史消息（未来可以增加选项更好的保存聊天记录）
        if (msg.date() < this.startTime) {
            if(process.env.WEBUI_ENABLED !== 'false')await WebMessageStore.getInstance().setTelegramStatus(String(effectiveMsgId),'excluded')
            return
        }
        // A native outgoing receipt can confirm an earlier claim even when
        // normal forwarding of our own messages is disabled.
        if(msg.type() === WxMessage.Type.Transfer && msg.self() && this._wxInfo?.wxid && msg.fromId === this._wxInfo.wxid)
            await observeTransferReceipt(String(msg._xml || ''),this._wxInfo.wxid,msg.toId)
        // 过滤重复消息
        const oldMsg = await this.messageService.getByWxMsgId(effectiveMsgId)
        if (oldMsg) {
            return
        }
        await emitWechatAutomation?.(msg,this._wxInfo?.wxid)
        // 查找 group
        let wxId
        let room = await msg.room()
        const fromContact = await msg.from()
        let contact = fromContact
        const configuration = await this.configurationService.getConfig()
        const isSelf = msg.self() || Boolean(payRedPacket && this._wxInfo?.wxid && payRedPacket.fromUserName === this._wxInfo.wxid)
        if (payRedPacket) {
            wxId = payRedPacket.toUserName
            if (!room && (wxId.endsWith('@chatroom') || wxId.endsWith('@im.chatroom'))) {
                const found = await this.client?.Room?.find?.({id: wxId}).catch(() => undefined)
                room = found || ({chatroomId: wxId, name: wxId, remark: '', avatar: async () => ({url: ''})} as any)
            } else if (!room && wxId) {
                const targetContact = await this.client?.Contact?.find?.({id: wxId}).catch(() => undefined)
                if (targetContact) contact = targetContact
            }
        }
        if (isSelf) {
            // A solitaire changed by our own account is state, not chatter: without it
            // the forwarded list never updates and joining cannot continue.
            const isOwnSolitaire = msg.type() === WxMessage.Type.Solitaire
            const isOwnNewFriendNotice = !room && isNewFriendAddedNotice(String(msg.text() || msg._text || ''))
            if (!configuration.selfMessage && !isOwnSolitaire && !isOwnNewFriendNotice) {
                if(process.env.WEBUI_ENABLED !== 'false')await WebMessageStore.getInstance().setTelegramStatus(String(effectiveMsgId),'excluded')
                return
            }
            if (!payRedPacket) contact = await msg.to()
        }
        const alias = contact ? await contact.alias() : ''
        let topic
        if (room) {
            //
            wxId = room.chatroomId
            topic = room.name
        } else if (!wxId) {
            wxId = contact?._wxid || (isSelf ? msg.toId : msg.fromId)
        }
        if (wxId === 'filehelper') {
            if(process.env.WEBUI_ENABLED !== 'false')await WebMessageStore.getInstance().setTelegramStatus(String(effectiveMsgId),'excluded')
            return
        }
        const official = room ? false : await WechatAccountClassificationService.getInstance().isOfficialAccount(wxId || msg.fromId, contact?.verifyFlag)
        if (official !== false && !configuration.receivePublicAccount) {
            if(process.env.WEBUI_ENABLED !== 'false')await WebMessageStore.getInstance().setTelegramStatus(String(effectiveMsgId),'excluded')
            return
        }
        // 公众号仅接收通知消息模式
        if (official === true && configuration.onlyReceiveOfficialNotify) {
            const sourceText = msg.text()
            if (sourceText && !sourceText.includes('<notify_msg')) {
                if(process.env.WEBUI_ENABLED !== 'false')await WebMessageStore.getInstance().setTelegramStatus(String(effectiveMsgId),'excluded')
                return
            }
        }
        // 企业微信 wxId
        if (!wxId) {
            wxId = msg.fromId
        }
        const fullForumEnabled = await ChatForumService.getInstance().isEnabled().catch(() => false)
        if (wxId.includes('@app') && !(fullForumEnabled && official !== false)) {
            // Preserve legacy service-notice aggregation only outside topic modes.
            wxId = 'app'
        }
        // 黑名单拦截：在自动建群/建话题前直接跳过，避免无用建群
        const blacklisted = await BlacklistService?.getInstance?.()?.isBlocked(wxId).catch(() => false)
        if (blacklisted) {
            if (process.env.WEBUI_ENABLED !== 'false') await WebMessageStore.getInstance().setTelegramStatus(String(effectiveMsgId), 'excluded')
            return
        }
        const preferredName = room
            ? (room.remark || room.name || wxId)
            : (alias || contact?.name() || wxId)
        let bindGroup = await this.bindGroupService.resolveWechat(wxId, preferredName, {
            type: room ? 1 : 0,
            official,
            alias: room ? (room.remark || undefined) : (alias !== contact?.name() ? alias || undefined : undefined),
        })
        if (!bindGroup && !config.AUTO_CREATE_GROUPS) {
            this.logger.debug(`跳过未绑定微信会话，自动建群已关闭: wxId=${wxId}`)
            return
        }
        // 如果找不到就创建一个新的群组
        if (!bindGroup && wxId !== this._wxInfo.wxid) {
            // 检查是否正在创建该群组
            if (this.creatingGroups.has(wxId)) {
                // 等待正在进行的创建操作完成
                bindGroup = await this.creatingGroups.get(wxId)
            } else {
                // 创建新的群组
                const createPromise = (async () => {
                    try {
                        // 再次检查数据库，防止在等待期间已经被创建
                        const existingGroup = await this.bindGroupService.getByWxId(wxId)
                        if (existingGroup) {
                            return existingGroup
                        }

                        const newBindGroup = new BindGroup()
                        newBindGroup.wxId = wxId
                        newBindGroup.isReceive = true
                        if (room) {
                            newBindGroup.type = 1
                            newBindGroup.name = room.name
                            newBindGroup.alias = room.remark
                            const avatar = await room.avatar()
                            newBindGroup.avatarLink = avatar.url
                            if (!newBindGroup.name) {
                                newBindGroup.name = '未命名群聊'
                            }
                        } else {
                            newBindGroup.type = 0
                            newBindGroup.name = contact?.name() || wxId
                            if (alias !== newBindGroup.name) {
                                newBindGroup.alias = contact?._alias || ''
                            }
                            newBindGroup.avatarLink = contact ? await contact.avatar() : ''
                            if (wxId.includes('@openim')) {
                                // 企业微信
                                if (!newBindGroup.name || newBindGroup.name === 'no name' || newBindGroup.name === wxId) {
                                    const push = typeof msg._pushContent === 'string' ? msg._pushContent : ''
                                    const colonIdx = push.indexOf(':')
                                    const pushName = colonIdx > 0 ? push.slice(0, colonIdx).trim() : ''
                                    if (pushName) newBindGroup.name = pushName
                                }
                                newBindGroup.avatarLink = 'https://raw.githubusercontent.com/finalpi/wechat2tg/wx2tg-pad/qywx.jpg'
                            }
                            if (wxId === 'app') {
                                // 服务通知
                                newBindGroup.name = I18n.getInstance().t('wechat.service_notification')
                                newBindGroup.avatarLink = 'https://raw.githubusercontent.com/finalpi/wechat2tg/wx2tg-pad/fwtz.png'
                            }
                        }
                        return await this.groupOperate.createGroup(newBindGroup)
                    } finally {
                        // 创建完成后从 Map 中移除
                        this.creatingGroups.delete(wxId)
                    }
                })()

                this.creatingGroups.set(wxId, createPromise)
                bindGroup = await createPromise
            }
        }
        if (!bindGroup) {
            return
        }
        // 屏蔽消息
        if (!bindGroup.isReceive) {
            if(process.env.WEBUI_ENABLED !== 'false')await WebMessageStore.getInstance().setTelegramStatus(String(effectiveMsgId),'excluded')
            return
        }
        // 身份
        const identityKind = messageIdentityKind(wxId, official, bindGroup.threadId, bindGroup.forumCategory)
        const identityType = messageIdentityTemplate(config, identityKind)
        const usable = (value: unknown) => typeof value === 'string' && value.trim() ? value : ''
        const rawSenderName = usable(fromContact?.name()) || (isSelf ? usable(this._wxInfo?.nickName) || '我' : '')
        const fallbackSenderId = fromContact?._wxid || msg.fromId
        let resolvedMemberName = rawSenderName
        if (room && (templateUsesMemberName(identityType) || templateUsesMemberName(config.MESSAGE_DISPLAY))) {
            this.groupMemberName ??= createGroupMemberNameResolver(() => this._wxInfo?.wxid || '')
            resolvedMemberName = await this.groupMemberName(room.chatroomId, fallbackSenderId, rawSenderName)
        }
        const senderAlias = wxId !== 'app' ? usable(fromContact?._alias) : ''
        const resolvedName = rawSenderName || resolvedMemberName || senderAlias || fallbackSenderId
        const memberName = resolvedMemberName || rawSenderName || senderAlias || fallbackSenderId
        const identityInput = {kind:identityKind,
            alias:senderAlias && senderAlias !== resolvedName ? senderAlias : '',
            name:wxId === 'app' ? '服务通知' : resolvedName, topic, memberName, self: isSelf}
        const identity = formatMessageIdentity(config, identityInput)
        const messageParam: BaseMessage = {
            id: effectiveMsgId,
            senderId: payRedPacket ? (payRedPacket.fromUserName || msg.fromId) : (contact?._wxid || msg.fromId),
            wxId: wxId,
            sender: identity,
            preserveSenderHeader: isFallbackSelfIdentity(config, identityInput),
            memberName,
            chatId: bindGroup.chatId,
            threadId: bindGroup.threadId,
            conversationWxId: wxId,
            type: 0,
            content: msg.text() + '',
            source_type: payRedPacket ? WxMessage.Type.RedPacket : msg.type(),
            source_text: payRedPacket ? payRedPacket.xml : msg.text(),
            toWxid: payRedPacket ? payRedPacket.toUserName : msg.toId,
            msgId: msg._msgId,
            createTime: msg._createTime
        }
        let referMsg
        let filebox
        let fileBuff: Buffer
        let msgJson
        const emojiConverter = new EmojiConverter()
        switch (payRedPacket ? WxMessage.Type.RedPacket : msg.type()) {
            case WxMessage.Type.Solitaire: {
                // The SDK exposes the complete visible title/list, keeping raw XML
                // separately. Never leak solitaire_info or silently discard subtype 53.
                messageParam.source_text = msg._xml || msg._text
                messageParam.content = emojiConverter.convert(String(msg.text() || '[接龙]')
                    .replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;'),
                configuration, config.WECHAT_CUSTOM_EMOJI_ENABLED)
                // Joining goes through the server-side API, which looks the message up
                // by ID; the token keeps the callback payload short.
                const solitaireWxId = room ? room.chatroomId : wxId
                if (solitaireWxId && this._wxInfo?.wxid && solitaireJoins) {
                    try {
                        const token = solitaireJoins.add({
                            ownerId: configuration.chatId,
                            toWxid: solitaireWxId,
                            selfId: this._wxInfo.wxid,
                            msgId: msg._msgId ? String(msg._msgId) : undefined,
                            newMsgId: msg.newMsgId ? String(msg.newMsgId) : undefined,
                        })
                        solitaireJoins.remember({
                            token, ownerId: configuration.chatId, toWxid: solitaireWxId, selfId: this._wxInfo.wxid,
                            msgId: msg._msgId ? String(msg._msgId) : undefined,
                            newMsgId: msg.newMsgId ? String(msg.newMsgId) : undefined,
                            expiresAt: Date.now() + 30 * 60 * 1000,
                        })
                        const i18n = I18n.getInstance()
                        messageParam.param = {
                            ...(messageParam.param || {}),
                            inline_keyboard: [
                                {text: i18n.t('solitaire.join_button'), callback_data: `sl:${token}`, style: 'primary'},
                                {text: i18n.t('solitaire.custom_button'), callback_data: `slc:${token}`},
                            ],
                        }
                    } catch (e) {
                        // A missing solitaire id only loses the button, never the message.
                        this.logger.warn('接龙按钮创建失败:', e?.message)
                    }
                }
                await WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                break
            }
            case WxMessage.Type.Text: {
                const rawText = String(messageParam.content ?? '')
                if (!room && official === false && isEditableFriendWxId(wxId) && isNewFriendAddedNotice(rawText)) {
                    await this.populateNewFriendCardMessage(messageParam, wxId, contact, rawText)
                    await WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                    break
                }
                // 因为是html模式 原始的文本中的&<>需要转义
                messageParam.content = FormatUtils.escapeHtml(rawText)
                // emoji 转换
                messageParam.content = emojiConverter.convert(messageParam.content, configuration, config.WECHAT_CUSTOM_EMOJI_ENABLED)
                messageParam.content = await this.linkSelfMentionsIfNeeded(messageParam.content, msg, room, configuration.chatId)
                WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                break
            }
            case WxMessage.Type.Link:
                messageParam.articles = linkArticles(readLinkDetails(msg._xml))
                messageParam.content = articleText(messageParam.articles) || '[链接]'
                WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                break
            case WxMessage.Type.Quote: {
                const rawQuoteBody = String(messageParam.content ?? '')
                try {
                    // 安全获取引用消息 svrid
                    const referSvrid = msg.refer?.svrid
                    if (referSvrid) {
                        referMsg = await this.messageService.getByWxMsgId(referSvrid)
                    }

                    // 因为是html模式 原始的文本中的&<>需要转义
                    messageParam.content = FormatUtils.escapeHtml(rawQuoteBody)
                    // emoji 转换
                    messageParam.content = emojiConverter.convert(messageParam.content, configuration, config.WECHAT_CUSTOM_EMOJI_ENABLED)
                    messageParam.content = await this.linkSelfMentionsIfNeeded(messageParam.content, msg, room, configuration.chatId)

                    if (referMsg?.tgBotMsgId > 0 && isSameTelegramDestination(referMsg, bindGroup.chatId, bindGroup.threadId)) {
                        messageParam.param = {
                            reply_id: referMsg.tgBotMsgId
                        }
                    } else {
                        // 找不到上下文，从 XML 解析引用信息
                        this.logger.info(`引用消息未在数据库找到，尝试从 XML 解析: msgId=${msg.newMsgId}, referSvrid=${referSvrid}`)
                        msgJson = WxMessage.getXmlToJson(msg._xml)
                        if (msgJson?.msg?.appmsg?.refermsg) {
                            const referType = Number(msgJson.msg.appmsg.refermsg.type)
                            let quoteContent = ''

                            // 根据引用消息类型进行不同处理
                            switch (referType) {
                                case 1: // 文本消息
                                    quoteContent = String(msgJson.msg.appmsg.refermsg.content || '')
                                    break
                                case 3: // 图片消息
                                    quoteContent = '[图片]'
                                    break
                                case 34: // 语音消息
                                    quoteContent = '[语音]'
                                    break
                                case 43: // 视频消息
                                    quoteContent = '[视频]'
                                    break
                                case 47: // 表情消息
                                    quoteContent = '[表情]'
                                    break
                                case 49: { // 应用消息（链接、嵌套引用等）- 保持原有处理方式
                                    const newJson = WxMessage.getXmlToJson(msgJson.msg.appmsg.refermsg.content)
                                    quoteContent = String(newJson.msg?.appmsg?.title || newJson.appmsg?.title || '[消息]')
                                    break
                                }
                                default:
                                    // 其他未知类型
                                    quoteContent = '[消息]'
                            }

                            if (quoteContent) {
                                const ref = msgJson.msg.appmsg.refermsg
                                const name = String(ref.displayname || ref.chatusr || '')
                                messageParam.content = `${formatMessageQuote(config, {kind:identityKind,name,memberName:name,topic}, FormatUtils.escapeHtml(quoteContent))}\n${messageParam.content}`
                            }
                        } else {
                            this.logger.warn(`引用消息 XML 解析失败，refermsg 不存在: msgId=${msg.newMsgId}`)
                        }
                    }
                    WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                } catch (e) {
                    this.logger.error(`引用消息处理失败: msgId=${msg.newMsgId}, error=${e.message}`, e)
                    // 降级处理：从原始文本重新转义发送，避免重复转义
                    messageParam.content = FormatUtils.escapeHtml(rawQuoteBody)
                    messageParam.content = emojiConverter.convert(messageParam.content, configuration, config.WECHAT_CUSTOM_EMOJI_ENABLED)
                    WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                }
                break
            }
            case WxMessage.Type.Contact:
                // 名片消息处理
                msgJson = WxMessage.getXmlToJson(msg._xml)
                this.friendshipList.push(msgJson.msg)
                if (this.friendshipList.length > 500) this.friendshipList.splice(0, this.friendshipList.length - 500)
                messageParam.type = 4
                if (msgJson.msg.bigheadimgurl) {
                    fileBuff = await FileUtils.getInstance().downloadUrl2Buffer(msgJson.msg.bigheadimgurl)
                } else {
                    fileBuff = await FileUtils.getInstance().downloadUrl2Buffer(msgJson.msg.smallheadimgurl)
                }
                messageParam.file = {
                    fileName: 'head.png',
                    file: fileBuff,
                    sendType: 'photo'
                }
                messageParam.content = `${identity} \n推荐给你一位联系人 <b>${FormatUtils.escapeHtml(String(msgJson.msg.nickname || ''))}</b>`
                messageParam.businessCardId = msgJson.msg.username
                WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                break
            case WxMessage.Type.File:
                setWechatFileNotice(messageParam,msg._xml || msg.text())
                await WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                break
            case WxMessage.Type.Image:
            case WxMessage.Type.Video:
            case WxMessage.Type.Emoji:
            case WxMessage.Type.Voice:
                try {
                    this.logger.debug(`开始下载微信媒体文件: type=${msg.type()}`)
                    const tpKind: TpMediaKind | undefined = msg.type() === WxMessage.Type.Image ? 'image'
                        : msg.type() === WxMessage.Type.Video ? 'video'
                        : msg.type() === WxMessage.Type.Emoji ? 'emoji'
                        : undefined
                    filebox = (tpKind ? await tryDownloadWechatTpMedia(msg._xml || msg.text() || '', tpKind) : undefined) || await msg.toFileBox()
                    if(!filebox)throw new Error('下载结果为空')
                    fileBuff = await filebox.toBuffer()
                    this.logger.debug(`微信媒体文件下载完成: type=${msg.type()}`)
                } catch (e) {
                    // Axios errors can carry the complete request, including CDN credentials.
                    this.logger.error(`微信媒体文件下载失败: wxMsgId=${msg.newMsgId}, msgId=${msg._msgId}, type=${msg.type()}`)
                    messageParam.type = 0
                    messageParam.content = FormatUtils.escapeHtml(`[${MessageTypeUtils.getTypeName(msg.type() + '')}]\n下载失败: ${e.message || e}`)
                    messageParam.param = {
                        ...messageParam.param,
                        inline_keyboard: [{
                            text: '🔄 重试下载',
                            callback_data: `wmr:${messageParam.id}`,
                            style: 'primary',
                        }]
                    }
                    WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                    return
                }
                messageParam.type = 1
                const sendType = this.wxFileType2TgFileType(msg.type().toString())
                let videoExtras: {width?: number; height?: number; duration?: number; thumbnail?: Buffer; cover?: Buffer; supportsStreaming?: boolean} = {}
                if (sendType === 'video') {
                    const meta = extractWechatVideoMeta(msg, msg._xml || msg.text())
                    const cover = meta.cover || await extractVideoFrameCover(fileBuff)
                    videoExtras = {
                        ...(meta.width ? {width: meta.width} : {}),
                        ...(meta.height ? {height: meta.height} : {}),
                        ...(meta.duration ? {duration: meta.duration} : {}),
                        ...(cover ? {thumbnail: cover, cover} : {}),
                        supportsStreaming: true,
                    }
                }
                messageParam.file = {
                    fileName: filebox.name,
                    file: fileBuff,
                    sendType,
                    ...videoExtras,
                }
                WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                break
            case WxMessage.Type.Location:
                messageParam.type = 5
                messageParam.source_text = msg._xml || messageParam.source_text
                WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                break
            case WxMessage.Type.RedPacket:
                await decorateRedPacketMessage(messageParam,payRedPacket ? payRedPacket.xml : String(msg._xml || ''),this._wxInfo?.wxid || '',isSelf)
                await WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                break
            case WxMessage.Type.Transfer:
                await decorateTransferMessage(messageParam,String(msg._xml || ''),this._wxInfo?.wxid || '',
                    msg.self(),msg.fromId,msg.toId,Boolean(room))
                await WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                break
            case WxMessage.Type.Revoke:
                msgJson = WxMessage.getXmlToJson(msg._xml)
                messageParam.content = msgJson.sysmsg.revokemsg.replacemsg
                messageParam.type = 6
                messageParam.revokeMsgId = msg._xml.match(/<newmsgid>\s*(?:<!\[CDATA\[)?(\d+)(?:\]\]>)?\s*<\/newmsgid>/)?.[1] || (typeof msgJson.sysmsg.revokemsg.newmsgid === 'string' || Number.isSafeInteger(msgJson.sysmsg.revokemsg.newmsgid) ? String(msgJson.sysmsg.revokemsg.newmsgid) : '')
                if(process.env.WEBUI_ENABLED !== 'false')await WebMessageStore.getInstance().observeRevoke(messageParam.wxId,String(messageParam.revokeMsgId),{timestamp:Number(msg._createTime ?? msg.date()) || Math.floor(Date.now() / 1000),senderId:msg.fromId,direction:msg.self() ? 'outgoing' : 'incoming'})
                WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                break
            case WxMessage.Type.ChatHistroy: {
                msgJson = WxMessage.getXmlToJson(msg._xml)
                const recordJson = WxMessage.getXmlToJson(msgJson.msg.appmsg.recorditem)
                const chatHistory = await getChatHistory(recordJson, msg, WxMessage.Type, WxMessage.getXmlToJson, '', {kind:identityKind,topic})
                messageParam.content = chatHistory.content
                if (chatHistory.layout || chatHistory.nestedRecords.length > 0 || chatHistory.attachments.length > 0) {
                    messageParam.param = {
                        ...messageParam.param,
                        recordLayout:chatHistory.layout,
                        nestedChatHistories: chatHistory.nestedRecords,
                        chatHistoryAttachments: chatHistory.attachments
                    }
                }
                WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                break
            }
            case WxMessage.Type.MiniApp: {
                msgJson = WxMessage.getXmlToJson(msg._xml)
                const miniProgram = await getMiniprogram(msgJson, msg)
                messageParam.content = miniProgram
                const miniUrl = extractMiniProgramWebUrl(msgJson?.msg?.appmsg)
                if (miniUrl) {
                    messageParam.param = {
                        ...messageParam.param,
                        inline_keyboard: [{
                            text: '🔗 打开页面',
                            url: miniUrl,
                            style: 'primary',
                        }],
                    }
                }
                WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                break
            }
            case WxMessage.Type.VideoAccount: {
                const preview = await buildWechatChannelsPreview(
                    String(msg._xml || msg.text() || ''),
                    identity,
                )
                if (preview?.kind === 'photo') {
                    messageParam.type = 1
                    messageParam.file = {
                        fileName: preview.fileName,
                        file: preview.file,
                        sendType: 'photo',
                        caption: preview.caption,
                    }
                } else if (preview?.kind === 'text') {
                    messageParam.type = 0
                    messageParam.content = preview.body
                } else {
                    messageParam.content = '[视频号]'
                }
                if (preview?.canResolveVideo) {
                    messageParam.param = {
                        ...messageParam.param,
                        inline_keyboard: [{
                            text: '▶️ 解析视频',
                            callback_data: `wch:${messageParam.id}`,
                            style: 'primary',
                        }],
                    }
                }
                await WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                break
            }
            default: {
                const channelsPreview = /<(?:finderFeed|finderLive)(?:\s|>)/i.test(String(msg._xml || msg.text() || ''))
                    ? await buildWechatChannelsPreview(String(msg._xml || msg.text() || ''), identity)
                    : undefined
                if (channelsPreview) {
                    messageParam.source_type = WxMessage.Type.VideoAccount
                    if (channelsPreview.kind === 'photo') {
                        messageParam.type = 1
                        messageParam.file = {
                            fileName: channelsPreview.fileName,
                            file: channelsPreview.file,
                            sendType: 'photo',
                            caption: channelsPreview.caption,
                        }
                    } else {
                        messageParam.type = 0
                        messageParam.content = channelsPreview.body
                    }
                    if (channelsPreview.canResolveVideo) {
                        messageParam.param = {
                            ...messageParam.param,
                            inline_keyboard: [{
                                text: '▶️ 解析视频',
                                callback_data: `wch:${messageParam.id}`,
                                style: 'primary',
                            }],
                        }
                    }
                    await WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                    break
                }
                const rawNotice = String(msg.text() || msg._text || '')
                if (!room && official === false && isEditableFriendWxId(wxId) && isNewFriendAddedNotice(rawNotice)) {
                    messageParam.source_type = WxMessage.Type.AddFriend
                    await this.populateNewFriendCardMessage(messageParam, wxId, contact, rawNotice)
                    await WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                    break
                }
                const redPacket = wechatRedPacketNotice(String(msg.type()),String(msg.text() || ''))
                if(redPacket){
                    messageParam.source_type = WxMessage.Type.RedPacket
                    messageParam.content = redPacket
                    await WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                    break
                }
                const callStatus = getWechatCallStatus(msg._xml || msg.text())
                if (callStatus) {
                    messageParam.source_type = WxMessage.Type.Voip
                    messageParam.content = formatWechatCallStatus(callStatus)
                    WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                    break
                }
                if (MessageTypeUtils.SKIP_TYPE_LIST.includes(msg.type() + '')) {
                    break
                }
                if (msg.type()) {
                    this.logger.warn(`未知消息类型: type=${msg.type()}, msgId=${msg.newMsgId}`)
                    messageParam.content = `[${MessageTypeUtils.getTypeName(msg.type() + '')}]`
                    WeChatClient.getSpyClient('botClient').sendMessage(messageParam)
                }
                break
            }
        }
    }

    private async linkSelfMentionsIfNeeded(
        html: string,
        msg: any,
        room: any,
        tgId?: number | string,
    ): Promise<string> {
        if (!room || !tgId || !html) return html
        const selfWxId = String(this._wxInfo?.wxid || '').trim()
        const msgSource = String(msg?.msg?.MsgSource || '')
        let puppetMentionSelf = false
        if (!msgSource && typeof msg?.mentionSelf === 'function') {
            puppetMentionSelf = Boolean(await msg.mentionSelf().catch(() => false))
        }
        const detection = detectWechatSelfMention({msgSource, selfWxId, puppetMentionSelf})
        if (!detection.mentionedSelf && !detection.mentionedAll) return html

        const selfNames: string[] = []
        const globalNick = String(this._wxInfo?.nickName || '').trim()
        if (detection.mentionedSelf && room.chatroomId && selfWxId) {
            try {
                this.groupMemberName ??= createGroupMemberNameResolver(() => this._wxInfo?.wxid || '')
                const groupNick = await this.groupMemberName(room.chatroomId, selfWxId, globalNick)
                if (groupNick) selfNames.push(groupNick)
            } catch {
                // Fall back to global nickName / positional atuserlist resolution.
            }
        }
        if (globalNick) selfNames.push(globalNick)

        return linkWechatSelfMentionsHtml(html, {
            tgUserId: tgId,
            selfNames,
            mentionedSelf: detection.mentionedSelf,
            mentionedAll: detection.mentionedAll,
            selfIndex: detection.selfIndex,
        })
    }

    private async populateNewFriendCardMessage(messageParam: BaseMessage, wxId: string, contact: any, rawNotice: string) {
        const avatarUrl = contact ? await contact.avatar().catch(() => '') : ''
        const profile = await fetchFriendCardProfile(wxId, {
            nickName: String(contact?.name?.() || ''),
            remark: String(contact?._alias || ''),
            avatarUrl: typeof avatarUrl === 'string' ? avatarUrl : '',
        })
        const cardHtml = formatNewFriendCardHtml(profile, rawNotice)
        const remarkCb = buildRemarkCallbackData(wxId)
        if (remarkCb) {
            messageParam.param = {
                ...(messageParam.param || {}),
                inline_keyboard: [{
                    text: '✏️ 修改备注',
                    callback_data: remarkCb,
                    style: 'primary',
                }],
            }
        }
        if (profile.avatarBuffer) {
            messageParam.type = 1
            messageParam.file = {
                fileName: 'friend-card.jpg',
                file: profile.avatarBuffer,
                sendType: 'photo',
                caption: cardHtml,
            }
        } else {
            messageParam.type = 0
            messageParam.sender = ''
            messageParam.content = cardHtml
        }
        if (contact?.sync) {
            void contact.sync().catch(() => undefined)
        }
    }

    private async updateBindingMetadata(bindItem: BindGroup) {
        if (!bindItem) return
        const telegramGroupOperateService = new TelegramGroupOperateService(this.bindGroupService, WeChatClient.getSpyClient('userMTPClient').client)
        if (bindItem.type === 0) {
            const wxContact = await WeChatClient.getSpyClient('wxClient').client.Contact.find({id: bindItem.wxId})
            if (wxContact) {
                await wxContact.sync()
                bindItem.name = wxContact.name()
                bindItem.avatarLink = await wxContact.avatar()
                const alias = await wxContact.alias()
                if (alias !== bindItem.name) {
                    bindItem.alias = alias
                }
                await telegramGroupOperateService.updateGroup(bindItem)
            }
        } else {
            const wxRoom = await WeChatClient.getSpyClient('wxClient').client.Room.find({id: bindItem.wxId})
            if (wxRoom) {
                await wxRoom.sync()
                bindItem.name = wxRoom.name
                bindItem.alias = wxRoom.remark
                const avatar = await wxRoom.avatar()
                bindItem.avatarLink = avatar.url
                await telegramGroupOperateService.updateGroup(bindItem)
            }
        }
    }

    private async updateGroupByChatId(chatId: number) {
        const bindItem = await this.bindGroupService.getByChatId(chatId)
        if (bindItem) {
            await this.updateBindingMetadata(bindItem)
        }
    }

    // 微信文件类型转为tg类型
    wxFileType2TgFileType(messageType: string): 'animation' | 'document' | 'audio' | 'photo' | 'video' | 'voice' {
        switch (messageType) {
            case WxMessage.Type.Emoji:
                return 'animation'
            case WxMessage.Type.Image:
                return 'photo'
            case WxMessage.Type.Voice:
                return 'voice'
            case WxMessage.Type.Video:
                return 'video'
            default:
                return 'document'
        }
    }

    // 撤回消息（保留 64 位 NewMsgId 精度）
    async revokeMessage(message: Message) {
        const selfId = this._wxInfo?.wxid
        const newId = String(message.wxMsgId ?? '').trim()
        const msgId = String(message.msgId ?? '').trim()
        const createTime = Math.floor(Number(message.createTime))
        const validUint = (value: string) => /^\d{1,20}$/.test(value) && BigInt(value) >= 1n && BigInt(value) <= 18446744073709551615n
        if (selfId && message.toWxid && validUint(msgId) && validUint(newId) && Number.isSafeInteger(createTime) && createTime > 0) {
            const payload = `{"Wxid":${JSON.stringify(selfId)},"ToUserName":${JSON.stringify(message.toWxid)},"ClientMsgId":${msgId},"NewMsgId":${newId},"CreateTime":${createTime}}`
            return await revokeWechat(payload)
        }
        return await WxMessage.revoke({
            toWxid: message.toWxid,
            msgId: parseInt(message.msgId),
            newMsgId: parseInt(message.wxMsgId),
            createTime: message.createTime
        })
    }
}