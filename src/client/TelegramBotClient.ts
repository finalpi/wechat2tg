import {annotateTelegramRecall} from '../webui/telegram-recall'
import {emitTelegramAutomation} from '../automation/events'
import {installMiniAppMenu} from '../webui/mini-app-menu'
import {messageEvents} from '../webui/message-events'
import {installTelegramPollingHealth} from '../util/TelegramPollingHealth'
import {safeErrorDetails} from '../util/SafeError'
import {prepareTelegramArticles,articleMessageRejected,ArticlePayload} from '../util/TelegramArticleMessage'
import {decodeHTML} from 'entities'
import {Context, Markup, session, Telegraf} from 'telegraf'
import {config} from '../config'
import {SocksProxyAgent} from 'socks-proxy-agent'
import {HttpsProxyAgent} from 'https-proxy-agent'
import * as fs from 'node:fs'
import {AsyncLocalStorage} from 'node:async_hooks'
import {ConfigurationService} from '../service/ConfigurationService'
import {TelegramMessageMapService} from '../service/TelegramMessageMapService'
import {UserAuthParams} from 'telegram/client/auth'
import {message} from 'telegraf/filters'
import {BindGroupService} from '../service/BindGroupService'
import {AbstractClient} from '../base/BaseClient'
import BaseMessage from '../base/BaseMessage'
import {ClientFactory} from './factory/ClientFactory'
import {Configuration} from '../entity/Configuration'
import {MessageSender, Option} from '../message/MessageSender'
import {SenderFactory} from '../message/SenderFactory'
import {FormatUtils} from '../util/FormatUtils'
import {messageIdentityKind, resolveSenderLinkPreview} from '../util/MessageTemplates'
import {splitTelegramHtml} from '../util/WechatCustomEmoji'
import {renderTelegramHtml as renderWechatCustomEmojiHtml,sendTelegramHtml,telegramDisplay,replyDirectoryText,replyDirectoryDetail} from '../util/TelegramPresentation'
import {
    type CardMessageRef,
    deleteCardByRef,
    deliverRichCard,
    dismissRichCard,
    editCardByRef,
    extractCardMessageRef,
} from '../util/TelegramRichCard'
import {buildRichStatusCardHtml, buildRichTableCardHtml, type RichTableRow} from '../util/TelegramRichBlocks'
import {installBotUiEmojiOnTelegraf, runWithRawWechatContent, setBotUiEmojiEnabled} from '../util/BotUiEmoji'
import {setCollapseConsecutiveSenderEnabled, TelegramSenderStreak} from '../util/TelegramSenderStreak'
import {TelegramEmojiProbe} from '../util/TelegramEmojiProbe'
import {handleTelegramDisplayCommand} from '../util/TelegramDisplayCommand'
import {Message} from '../entity/Message'
import {MessageService} from '../service/MessageService'
import {FileUtils} from '../util/FileUtils'
import {WECHAT_LARGE_FILE_MAX_BYTES} from '../util/WechatLargeFile'
import sharp from 'sharp'
import {ConverterHelper} from '../util/FfmpegUtils'
import {sanitizeStickerUniqueId, StickerConverterQueue} from '../util/StickerConverterQueue'
import * as path from 'node:path'
import TgCommandHelper from '../service/TelegramCommandHelper'
import {TelegramGroupOperateService} from '../service/TelegramGroupOperateService'
import {TelegramAutoArchiveService} from '../service/TelegramAutoArchiveService'
import {TelegramOrphanGroupService} from '../service/TelegramOrphanGroupService'
import {TelegramOrphanCommandHandler} from '../service/TelegramOrphanCommandHandler'
import {BlacklistService, inferBlacklistType} from '../service/BlacklistService'
import {TelegramBlacklistCommandHandler, type BlacklistCandidate} from '../service/TelegramBlacklistCommandHandler'
import {TelegramOnboardingHandler} from '../service/TelegramOnboardingHandler'
import {ChatForumService, isDeletedForumError, isForumTopicsMode, type ForumTopicsMode} from '../service/ChatForumService'
import {ForumMigrationService, type MigrationProgress} from '../service/ForumMigrationService'
import {WxContactRepository} from '../repository/WxContactRepository'
import {DirectoryKind, DirectoryPager, DirectoryScope, DirectoryState} from '../util/DirectoryPager'
import {createGroupMentionService, type GroupMember} from '../webui/mentions'
import {createDirectoryAvatar, createDirectoryAvatars} from '../util/DirectoryAvatar'
import {allowedAvatarURL} from '../util/AvatarURL'
import {answerDirectoryCallback, deleteDirectoryMessage, deliverDirectoryPage, isRichDirectoryMessage} from '../util/DirectoryPageDelivery'
import {BindGroup} from '../entity/BindGroup'
import {WxRoomRepository} from '../repository/WxRoomRepository'
import {WeChatClient} from './WechatClient'
import {SpeechService} from '../service/SpeechService'
import {voiceClickHandler,wechatVoiceButton} from '../service/WechatVoiceButton'
import {WxBot} from 'wx2tg-puppet'
import {Message as WxMessage} from 'wx2tg-puppet'
import {toolsApi} from 'wx2tg-puppet/dist/api/ToolsApi'
import {configService as wxConfigService} from 'wx2tg-puppet/dist/services/config.service'
import {FileChunkHelper} from 'wx2tg-puppet/dist/utils/FileChunkHelper'
import {MessageBufferService, MessageRetryResult} from '../util/MessageBufferService'
import {FileBox} from 'file-box'
import I18n from '../i18n'
import http from 'http'
import {LogUtils} from '../util/LogUtil'
import {ChatHistoryAttachment, getChatHistory, NestedChatHistory, RecordLayout} from '../util/handleMsg'
import {prepareRecordMessage,loadRecordPreview} from '../util/TelegramRecordMessage'
import {downloadRecordEmojiBuffer,sniffRecordEmojiImage} from '../util/RecordEmoji'
import {MessageTypeUtils} from '../util/MessageTypeUtils'
import {downloadWechatMedia,storedFileTalker,streamCdnRecordItem,type WechatMediaDownloadOptions} from '../util/WechatFileDownload'
import {buildTransferProgressText, TransferProgressTracker} from '../util/TransferProgress'
import {formatChannelsCaption, formatChannelsProgressCaption, parseFinderFeedXml, resolveWechatChannelsMessage} from '../util/WechatChannels'
import {parseWechatFileMeta} from '../util/WechatFileNotice'
import {hasWechatPackFallback,inspectTelegramTextForWechat,TelegramTextEntity} from '../util/TelegramTextUtils'
import {TelegramIngressEmojiHistory} from '../util/TelegramIngressEmojiHistory'
import {AiReplyService} from '../service/AiReplyService'
import {CustomFile} from 'telegram/client/uploads'
import {WebMessageStore} from '../webui/message-store'
import {telegramDeliveryUncertain, telegramPermanentFailure, telegramRetryable} from '../webui/delivery'
import {Api, errors as TelegramErrors} from 'telegram'
import {generateRandomBytes, readBigIntFromBuffer, sleep as telegramSleep} from 'telegram/Helpers'
import {buildTelegramChatLink, getRealReplyToMessage, getTelegramThreadId, isSameTelegramDestination} from '../util/TelegramTopicUtils'
import {WechatAccountClassificationService} from '../service/WechatAccountClassificationService'
import {createGroupMemberNameResolver} from '../service/GroupMemberNameService'
import {sendSolitaireCreate, sendSolitaireJoin, solitaireCreateBody, solitaireJoinBody, solitaireJoins} from '../service/SolitaireService'
import {handleRedPacketCallback} from '../service/RedPacketTelegram'
import {loadRedPacketCover} from '../util/RedPacketCover'
import {prepareTelegramMedia} from '../util/TelegramMedia'
import {prepareVideoCoverAssets} from '../util/TelegramVideoCover'
import {getWechatQrCode} from '../service/WechatQrCodeService'
import {
    followOfficialAccount,
    OfficialFollowError,
    ResolvedOfficialAccount,
    resolveOfficialAccountFromQr,
} from '../service/WechatOfficialFollowService'
import {
    buildRemarkCallbackData,
    fetchFriendCardProfile,
    formatNewFriendCardHtml,
    FriendRemarkError,
    isEditableFriendWxId,
    setWechatFriendRemark,
} from '../service/WechatFriendRemarkService'
import {
    GroupNicknameError,
    isEditableGroupChatId,
    setWechatGroupNickname,
} from '../service/WechatGroupNicknameService'
import {
    buildWechatMentionPayload,
    extractReplyMentionBody,
    filterGroupMembers,
    type ForcedMentionMatch,
    isMentionableWechatGroup,
    matchMemberQuery,
    memberSelectableList,
    resolveDirectGroupMentions,
} from '../service/TelegramGroupMentionService'
import {
    assertWechatRoomAdmin,
    getWechatRoomManagementInfo,
    GroupManageError,
    isEditableRoomWxId,
    isInvitableMemberWxId,
    quitWechatGroup,
    setWechatGroupAnnouncement,
    setWechatGroupName,
    setWechatGroupRemark,
    setWechatGroupSelfNickname,
} from '../service/WechatGroupManageService'
import {TelegramGroupActionHandler} from '../service/TelegramGroupActionHandler'
import {
    syncAllWechatDirectory,
    syncSingleWechatRoom,
    syncWechatContacts,
    WechatSyncError,
} from '../service/WechatSyncService'
import {ensureDefaultBotAvatar} from '../service/TelegramBotAvatar'
import {handleTransferCallback} from '../service/TransferTelegram'
import {installStickerCollection,STICKER_COLLECTION_UPDATES} from '../service/StickerCollectionTelegram'
import {findHistoricalSticker} from '../service/StickerCollectionHistory'
import {installMomentsTelegram} from '../service/MomentsTelegram'
import {buildLocationCopyKeyboard,readWechatLocation,telegramLocationFields,type WechatLocation} from '../util/WechatLocation'

interface LargeFileProgressEditor {
    update(text: string, force?: boolean, inlineKeyboard?: Array<{ text: string, callback_data: string }>): Promise<void>
}

const TELEGRAM_BOT_API_UPLOAD_LIMIT = 50 * 1024 * 1024
const TELEGRAM_BOT_API_DOWNLOAD_LIMIT = 20 * 1024 * 1024
const TELEGRAM_MT_UPLOAD_NO_PROGRESS_TIMEOUT_MS = 120_000
const TELEGRAM_MT_UPLOAD_MAX_TIMEOUT_MS = 30 * 60_000
const TELEGRAM_MT_UPLOAD_WORKERS = (() => {
    const parsed = Number.parseInt(String(process.env.TG_LARGE_FILE_UPLOAD_WORKERS || ''), 10)
    if (!Number.isFinite(parsed) || parsed < 1) return 8
    return Math.min(12, parsed)
})()
const TELEGRAM_MT_UPLOAD_PART_SIZE = 512 * 1024
const TELEGRAM_MT_UPLOAD_FOREGROUND_YIELD_MAX_MS = 10_000
const TELEGRAM_GLOBAL_SEND_INTERVAL_MS = 100
const TELEGRAM_PRIVATE_CHAT_BURST_INTERVAL_MS = 200
const TELEGRAM_PRIVATE_CHAT_WINDOW_MS = 3000
const TELEGRAM_PRIVATE_CHAT_WINDOW_LIMIT = 3
const TELEGRAM_GROUP_CHAT_BURST_INTERVAL_MS = 250
const TELEGRAM_GROUP_CHAT_WINDOW_MS = 60_500
const TELEGRAM_GROUP_CHAT_WINDOW_LIMIT = 18
const TELEGRAM_RETRY_AFTER_MARGIN_MS = 1000

type FileSendResult = {
    success: boolean
    skipRetry?: boolean
}

type TelegramSendResult = MessageRetryResult & {
    deliveryUncertain?:boolean
    skipRetry?: boolean
}

interface TelegramSendAttempt {
    retryAfterMs?: number
    deliveryUncertain: boolean
    retryable?: boolean
    permanentFailure?: boolean
    deferred?: boolean
    outboxId?: string
    accepted?: boolean
    checkpointed?: boolean
}

interface QueuedTelegramMessage {
    webui?: boolean
    account?: string
    message: BaseMessage
    messageId: string
    isRetry: boolean
    resolve?: (result: TelegramSendResult) => void
}

class TelegramUploadResultUnknownError extends Error {
    readonly skipRetry = true

    constructor(message: string) {
        super(message)
        this.name = 'TelegramUploadResultUnknownError'
    }
}

export class TelegramBotClient extends AbstractClient {
    async login(): Promise<boolean> {
        if (!TelegramBotClient.getSpyClient('botClient')) {
            const clientFactory = new ClientFactory()
            TelegramBotClient.addSpyClient({
                interfaceId: 'botClient',
                client: clientFactory.create('botClient')
            })
        }
        this.startTime = new Date()
        const configuration = await this.configurationService.getConfig()
        this.chatId = configuration.chatId
        setBotUiEmojiEnabled(configuration.botUiEmoji !== false)
        setCollapseConsecutiveSenderEnabled(configuration.collapseConsecutiveSender !== false)
        const bot: Telegraf = this.client
        installBotUiEmojiOnTelegraf(bot)
        bot.use((ctx, next) => {
            if (ctx.chat?.id && ctx.message) {
                this.resetSenderStreak(ctx.chat.id, getTelegramThreadId(ctx.message))
                const message = ctx.message as any
                if (message.message_id && ctx.from?.id && message.date) {
                    const text = typeof message.caption === 'string' ? message.caption
                        : typeof message.text === 'string' ? message.text : ''
                    TelegramMessageMapService.getInstance().recordBotMessage({
                        chatId: Number(ctx.chat.id),
                        fromId: String(ctx.from.id),
                        date: Number(message.date),
                        text,
                        botMsgId: Number(message.message_id),
                    })
                }
            }
            return next()
        })
        bot.catch((err, ctx) => {
            this.logger.error('Telegram Bot 处理更新时发生错误:', safeErrorDetails(err), {
                updateType: ctx?.updateType,
                chatId: ctx?.chat?.id,
            })
        })
        telegramDisplay.configure(configuration.botId,configuration.chatId)
        bot.use(session())
        installStickerCollection(bot,{
            owner:async()=>Number((await this.configurationService.getConfig())?.chatId || 0),
            allowed:async(chatId,threadId)=>chatId === Number((await this.configurationService.getConfig())?.chatId)
                || Boolean(await this.bindGroupService.resolveTelegram(chatId,threadId)),
            findHistory:async(chatId,messageId,botId,owner)=>{
                const mt = TelegramBotClient.getSpyClient('botMTPClient')
                if(!mt?.hasLogin || owner !== Number((await this.configurationService.getConfig())?.chatId))return
                if(chatId !== owner && !await this.bindGroupService.isManagedForum(chatId)
                    && !await this.bindGroupService.resolveTelegram(chatId))return
                return findHistoricalSticker(mt.client,chatId,messageId,botId,owner)
            },
            warn:()=>this.logger.warn('Telegram 表情收藏索引保存失败；不影响原消息发送'),
        })
        // Automation reads only owner-configured group scopes. This observer does
        // not bypass the existing command/forwarding authorization middleware.
        bot.use((ctx,next) => {emitTelegramAutomation?.(ctx);return next()})
        // 此方法需要放在所有监听方法之前,先拦截命令做处理鉴权
        bot.use(async (ctx, next) => {
            const currentConfig = await this.configurationService.getConfig()
            const chatId = currentConfig.chatId
            this.chatId = chatId
            if (ctx.message) {
                const messageDate = new Date(ctx.message?.date * 1000)
                if (messageDate.getTime() < this.startTime.getTime()) {
                    return
                }
            }
            if (!chatId) {
                return next()
            }
            telegramDisplay.configure(ctx.botInfo.id,chatId)
            telegramDisplay.observeOwner(ctx.from)

            if (ctx.chat && ctx.chat.type.includes('group') && ctx.message && ctx.message.from.id === chatId) {
                return next()
            }

            if (ctx.chat && ctx.chat.type.includes('group') && ctx.callbackQuery && ctx.callbackQuery.from.id === chatId) {
                return next()
            }

            if (ctx.chat && ctx.chat.type.includes('group') && !ctx.callbackQuery && !ctx.message) {
                return
            }

            // const bind = await this.bindItemService.getBindItemByChatId(ctx.chat.id)
            if (ctx.chat && (chatId === ctx.chat.id)) {
                return next() // 如果用户授权，则继续处理下一个中间件或命令
            }

            if (!ctx.chat?.type.includes('group') && ctx.message && !ctx.message.from.is_bot) {
                return ctx.reply(this.i18n.t('auth.not_authorized')) // 如果用户未授权，发送提示消息
            }
        })
        installMomentsTelegram(bot,{
            session:async()=>{
                const owner = (await this.configurationService.getConfig())?.chatId
                const wx = TelegramBotClient.getSpyClient('wxClient') as WeChatClient|undefined
                if(!Number.isSafeInteger(owner) || owner <= 0 || !wx?.hasLogin || !wx.wxInfo?.wxid)return
                return {owner,account:wx.wxInfo.wxid,baseURL:wx.client?.baseUrl || config.BASE_API}
            },
            boundContact:async(ctx)=>{
                const binding = await this.bindGroupService.resolveTelegram(ctx.chat.id,this.currentThread(ctx))
                if(binding?.type !== 0 || binding.wxId.startsWith('gh_') || ['filehelper','weixin','fmessage'].includes(binding.wxId))return
                return {id:binding.wxId,name:binding.alias || binding.name || binding.wxId}
            },
            rich:{allowed:chatId=>telegramDisplay.canAttempt('richMessage',chatId),rejected:chatId=>telegramDisplay.reject('richMessage',chatId)},
        })
        this.onBotCommand(bot)
        this.onMessage(bot)
        this.onBotAction(bot)
        await this.botLaunch(bot)
        return true
    }

    logout(): Promise<boolean> {
        throw new Error('Method not implemented.')
    }

    async sendMessage(message: BaseMessage): Promise<boolean> {
        try {
            // Acknowledgement means accepted into the durable outbox, not sent.
            // Its bounded worker restores queued deliveries after network/process recovery.
            await this.messageBufferService.addMessage(message)
            return true
        } catch (error) {
            this.logger.error('转发消息未能持久入队:', safeErrorDetails(error))
            if(process.env.WEBUI_ENABLED !== 'false')await WebMessageStore.getInstance().setTelegramStatus(message.id,'failed').catch(()=>undefined)
            return false
        }
    }

    private enqueueTelegramMessage(item: QueuedTelegramMessage): void {
        this.telegramMessageQueue.push(item)
        // Media stays ordered without holding up later text in the same chat.
        const chat = item.message.chatId ?? 0
        const kind = item.message.type === 1 || item.message.redPacket?.coverUrl || item.message.articles?.some(article=>article.coverUrl) ? 'media' : item.message.type === 6 ? 'recall' : 'message'
        const chatKey = `${chat}:${kind}`
        // A recall must follow earlier deliveries, but must not hold later text.
        const previous = kind === 'recall'
            ? Promise.all(['media', 'message', 'recall'].map(lane => this.chatLanes.get(`${chat}:${lane}`))).then(() => undefined)
            : this.chatLanes.get(chatKey) ?? Promise.resolve()
        const lane = previous.then(() => this.runQueuedTelegramItem(item)).catch(() => undefined)
        this.chatLanes.set(chatKey, lane)
        void lane.finally(() => {
            const index = this.telegramMessageQueue.indexOf(item)
            if (index >= 0) this.telegramMessageQueue.splice(index, 1)
            if (this.chatLanes.get(chatKey) === lane) this.chatLanes.delete(chatKey)
        })
    }
    public mirrorWebUI(message:BaseMessage):Promise<TelegramSendResult> {
        return new Promise(resolve=>this.enqueueTelegramMessage({message,messageId:`webui:${message.id}`,isRetry:true,webui:true,account:this.messageBufferService.accountIdentity?.(),resolve}))
    }
    public async isWebUISyncActive(wxMsgId:string) {
        return this.activeWebUISync.has(wxMsgId) || this.telegramMessageQueue.some(item=>item.message.id === wxMsgId) || await this.messageBufferService.hasScheduledMessage(wxMsgId)
    }

    private enqueueTelegramRetry(message: BaseMessage, messageId: string): Promise<TelegramSendResult> {
        // A manual sync may have started just before this outbox row was added.
        // Wait for its outcome instead of queueing a second Telegram write.
        if(this.telegramMessageQueue.some(item=>item.webui && item.message.id === message.id))return Promise.resolve({success:false,deferred:true})
        return new Promise(resolve => {
            this.enqueueTelegramMessage({message, messageId, isRetry: true, resolve})
        })
    }

    /** Sends one queued item with state isolated from all other active lanes. */
    private async runQueuedTelegramItem(item: QueuedTelegramMessage): Promise<void> {
        // Lazy initialization also supports clients created from the prototype in tests.
        this.telegramSendAttempt ??= new AsyncLocalStorage<TelegramSendAttempt>()
        const attempt: TelegramSendAttempt = {deliveryUncertain: false, ...(!item.webui && item.isRetry ? {outboxId:item.messageId} : {})}
        await this.telegramSendAttempt.run(attempt, async () => {
            this.activeWebUISync.add(item.message.id)
            if(process.env.WEBUI_ENABLED !== 'false')await WebMessageStore.getInstance().setTelegramStatus(item.message.id,'syncing').catch(() => undefined)
            let result: TelegramSendResult
            try {
                result = await this.sendBufferedMessage(item.message)
            } catch (error) {
                this.logger.error(`Telegram 队列发送失败: ${item.message.id}`, safeErrorDetails(error))
                result = {success: false}
            }

            const retryAfterMs = Math.max(result.retryAfterMs || 0, attempt.retryAfterMs || 0) || undefined
            const deliveryUncertain = Boolean(attempt.deliveryUncertain || result.skipRetry || result.deliveryUncertain
                || !result.success && attempt.accepted && !attempt.checkpointed)
            this.activeWebUISync.delete(item.message.id)
            if(process.env.WEBUI_ENABLED !== 'false')await WebMessageStore.getInstance().setTelegramStatus(item.message.id,deliveryUncertain ? 'unknown' : result.success ? 'synced' : 'failed').catch(() => undefined)
            result = {...result, retryAfterMs, deliveryUncertain, retryable:attempt.retryable || result.retryable, permanentFailure:attempt.permanentFailure || result.permanentFailure, deferred:attempt.deferred || result.deferred}
            // Unknown is not success. The durable worker retains it for review,
            // while confirmed pre-connect failures remain eligible for recovery.
            if(item.webui && result.success && !deliveryUncertain)await this.messageBufferService.externallySent?.(item.message,item.account).catch(()=>undefined)
            else if(item.webui && deliveryUncertain)await this.messageBufferService.externallyUnknown?.(item.message,item.account).catch(()=>undefined)
            if (result.success && !deliveryUncertain && item.message.chatId && !item.message.threadId && item.message.type !== 6) {
                TelegramAutoArchiveService.notifyChatActivity?.(item.message.chatId)
            }
            item.resolve?.(result)
        })
    }

    private async sendBufferedMessage(message: BaseMessage): Promise<TelegramSendResult> {
        if (message.type !== 6 && message.chatId && (!message.threadId || message.threadId === 1)
            && await this.bindGroupService.isManagedForum(message.chatId)) return {success: false}
        if (message.type === 0) {
            if(message.param?.recordLayout && message.chatId){
                const outboxId = this.telegramSendAttempt?.getStore()?.outboxId
                if(!outboxId || !await this.messageBufferService.hasTextCheckpoint(outboxId)){
                    const stored = this.createMessageEntity(message)
                    const sent = await this.sendRichRecord(stored,'root',message.param.recordLayout,message.param.chatHistoryAttachments || [],message.param.nestedChatHistories || [],message.param.reply_id,
                        html=>FormatUtils.transformIdentityBodyStr(config.MESSAGE_DISPLAY,message.sender,html,message.memberName))
                    if(sent){
                        stored.tgBotMsgId = sent.message_id
                        await this.messageService.createOrUpdate(stored)
                        this.recordDeliveredSender(message)
                        return {success:true}
                    }
                }
            }
            if(message.redPacket?.coverUrl){
                const result = await this.sendRedPacketMessage(message)
                if(result !== undefined)return {success:result}
            }
            if(message.articles?.length){
                const result = await this.sendArticleMessage(message)
                if(result !== undefined)return {success:result}
            }
            return {success: await this.sendTextMsgSynchronously(message)}
        }

        const messageEntity = this.createMessageEntity(message)
        await this.messageService.createOrUpdate(messageEntity)

        if (message.type === 1) {
            return this.sendFileMessage(message, messageEntity)
        }
        if (message.type === 4) {
            return {success: await this.sendBusinessCardMessage(message, messageEntity)}
        }
        if (message.type === 5) {
            return {success: await this.sendLocationMessage(message, messageEntity)}
        }
        if (message.type === 6) {
            return {success: await this.sendRevokeMessage(message)}
        }

        return {success: true}
    }

    private async sendRedPacketMessage(message:BaseMessage):Promise<boolean|undefined> {
        const outboxId = this.telegramSendAttempt?.getStore()?.outboxId
        if(outboxId && await this.messageBufferService.hasTextCheckpoint(outboxId))return undefined
        if(!message.chatId)return undefined
        let image:Buffer
        try {image = await loadRedPacketCover(message.redPacket.coverUrl)} catch {return undefined}
        const html = renderWechatCustomEmojiHtml(FormatUtils.transformIdentityBodyStr(config.MESSAGE_DISPLAY,message.sender,message.content,message.memberName),config.WECHAT_CUSTOM_EMOJI_ENABLED,undefined,message.chatId)
        if(splitTelegramHtml(html,1024).length !== 1)return undefined
        const stored = this.createMessageEntity(message)
        await this.messageService.createOrUpdate(stored)
        let sent
        try {
            sent = await this.sendTelegramRequest(message.chatId,()=>this.messageSender.sendFile(message.chatId,{buff:image,filename:'red-packet-cover.jpg',fileType:'photo',caption:html},
                {parse_mode:'HTML',message_thread_id:message.threadId,reply_id:message.param?.reply_id,inline_keyboard:message.param?.inline_keyboard}))
        } catch(error) {
            if(!this.currentDeliveryUncertain && !this.telegramSendAttempt?.getStore()?.accepted && articleMessageRejected(error))return undefined
            throw error
        }
        const id = Number(sent?.message_id)
        if(!Number.isSafeInteger(id) || id <= 0){this.currentDeliveryUncertain = true;return false}
        stored.tgBotMsgId = id
        await this.messageService.createOrUpdate(stored)
        this.recordDeliveredSender(message)
        return true
    }

    private async sendArticleMessage(message:BaseMessage):Promise<boolean|undefined> {
        // Never replace a partially delivered, checkpointed text fallback with a
        // fresh rich message on the next retry.
        const outboxId = this.telegramSendAttempt?.getStore()?.outboxId
        if(outboxId && await this.messageBufferService.hasTextCheckpoint(outboxId))return undefined
        if(!message.chatId || !telegramDisplay.allows('richMessage',message.chatId))return undefined
        const payload = await prepareTelegramArticles(message.articles,decodeHTML(String(message.sender || '').replace(/<[^>]*>/g,'')))
        if(!payload)return undefined
        const stored = this.createMessageEntity(message)
        await this.messageService.createOrUpdate(stored)
        let sent:{message_id:number}
        try {
            // SAFETY: Telegraf 4 predates sendRichMessage. This typed boundary
            // uses the documented native rich blocks and multipart attachments.
            const callApi = this.client.telegram.callApi as unknown as (method:'sendRichMessage',payload:ArticlePayload)=>Promise<{message_id:number}>
            sent = await this.sendTelegramRequest(message.chatId,()=>callApi.call(this.client.telegram,'sendRichMessage',{
                ...payload,chat_id:message.chatId,...(message.threadId ? {message_thread_id:message.threadId} : {}),
                ...(message.param?.reply_id ? {reply_parameters:{message_id:message.param.reply_id}} : {}),
            }))
        } catch(error){
            if(articleMessageRejected(error)){telegramDisplay.reject('richMessage',message.chatId);return undefined}
            throw error // ambiguous failures must not trigger a second text send
        }
        if(!Number.isSafeInteger(sent?.message_id) || sent.message_id <= 0){this.currentDeliveryUncertain = true;return false}
        stored.tgBotMsgId = sent.message_id
        await this.messageService.createOrUpdate(stored)
        return true
    }

    private inFlightForegroundTelegramRequests = 0
    private foregroundRequestWaiters: Array<() => void> = []

    private async waitForForegroundTelegramIdle(maxWaitMs = TELEGRAM_MT_UPLOAD_FOREGROUND_YIELD_MAX_MS): Promise<void> {
        if ((this.inFlightForegroundTelegramRequests || 0) <= 0) {
            return
        }
        await new Promise<void>(resolve => {
            let done = false
            const finish = () => {
                if (done) return
                done = true
                clearTimeout(timer)
                resolve()
            }
            const timer = setTimeout(finish, maxWaitMs)
            timer.unref?.()
            this.foregroundRequestWaiters ??= []
            this.foregroundRequestWaiters.push(finish)
        })
    }

    private async sendTelegramRequest<T>(chatId: number, request: () => Promise<T>, options?: { background?: boolean }): Promise<T> {
        await this.waitForTelegramSendSlot(chatId)
        const attempt = this.telegramSendAttempt?.getStore()
        if(attempt?.outboxId && !await this.messageBufferService.beginAttempt(attempt.outboxId)){
            attempt.deferred = true
            throw new Error('Forwarding account changed; delivery deferred')
        }
        const trackForeground = !options?.background
        if (trackForeground) {
            this.inFlightForegroundTelegramRequests = (this.inFlightForegroundTelegramRequests || 0) + 1
        }
        try {
            const result = await request()
            if(attempt)attempt.accepted = true
            return result
        } catch (error) {
            if(attempt && telegramRetryable(error))attempt.retryable = true
            if(attempt && telegramPermanentFailure(error))attempt.permanentFailure = true
            this.recordTelegramRetryAfter(error)
            if(telegramDeliveryUncertain(error))this.currentDeliveryUncertain = true
            throw error
        } finally {
            if (trackForeground) {
                this.inFlightForegroundTelegramRequests = Math.max(0, (this.inFlightForegroundTelegramRequests || 1) - 1)
                if (this.inFlightForegroundTelegramRequests === 0 && this.foregroundRequestWaiters?.length) {
                    const waiters = this.foregroundRequestWaiters.splice(0)
                    for (const wake of waiters) wake()
                }
            }
        }
    }

    private recordTelegramRetryAfter(error: any): {seconds: number, waitMs: number} | undefined {
        const retryAfterMatch = String(error?.message || '').match(/retry after (\d+)/i)
        const errorCode = Number(error?.response?.error_code || error?.error_code || 0)
        const rawRetryAfter = error?.response?.parameters?.retry_after
            ?? error?.parameters?.retry_after
            ?? error?.seconds
            ?? retryAfterMatch?.[1]

        if (errorCode !== 429 && rawRetryAfter === undefined) {
            return undefined
        }

        const retryAfterValue = Number(rawRetryAfter || 20)
        const seconds = Number.isFinite(retryAfterValue) && retryAfterValue > 0
            ? Math.ceil(retryAfterValue)
            : 20
        const waitMs = seconds * 1000 + TELEGRAM_RETRY_AFTER_MARGIN_MS
        const attempt = this.telegramSendAttempt?.getStore()
        if (attempt) attempt.retryAfterMs = Math.max(attempt.retryAfterMs || 0, waitMs)
        this.telegramQueueBlockedUntil = Math.max(this.telegramQueueBlockedUntil, Date.now() + waitMs)
        return {seconds, waitMs}
    }

    private telegramChatSendHistory = new Map<string, number[]>()

    private async waitForTelegramSendSlot(chatId: number): Promise<void> {
        this.telegramNextSendAtByChat ??= new Map()
        this.telegramChatSendHistory ??= new Map()
        this.telegramQueueBlockedUntil ??= 0
        this.telegramNextGlobalSendAt ??= 0
        const chatKey = String(chatId)
        const isGroup = chatId < 0
        const burstInterval = isGroup
            ? TELEGRAM_GROUP_CHAT_BURST_INTERVAL_MS
            : TELEGRAM_PRIVATE_CHAT_BURST_INTERVAL_MS
        const windowMs = isGroup
            ? TELEGRAM_GROUP_CHAT_WINDOW_MS
            : TELEGRAM_PRIVATE_CHAT_WINDOW_MS
        const windowLimit = isGroup
            ? TELEGRAM_GROUP_CHAT_WINDOW_LIMIT
            : TELEGRAM_PRIVATE_CHAT_WINDOW_LIMIT

        // eslint-disable-next-line no-constant-condition
        while (true) {
            const now = Date.now()
            const history = this.telegramChatSendHistory.get(chatKey) || []
            const cutoff = now - windowMs
            while (history.length > 0 && history[0] <= cutoff) {
                history.shift()
            }
            const windowReadyAt = history.length >= windowLimit ? history[0] + windowMs : 0
            const nextAllowedAt = Math.max(
                this.telegramQueueBlockedUntil,
                this.telegramNextGlobalSendAt,
                this.telegramNextSendAtByChat.get(chatKey) || 0,
                windowReadyAt,
            )
            const waitMs = nextAllowedAt - now
            if (waitMs <= 0) {
                history.push(now)
                this.telegramChatSendHistory.set(chatKey, history)
                this.telegramNextGlobalSendAt = now + TELEGRAM_GLOBAL_SEND_INTERVAL_MS
                this.telegramNextSendAtByChat.set(chatKey, now + burstInterval)
                return
            }
            await new Promise(resolve => setTimeout(resolve, Math.min(waitMs, 60000)))
        }
    }

    private senderStreak?: TelegramSenderStreak

    private getSenderStreak(): TelegramSenderStreak | undefined {
        if (!this.senderStreak && typeof TelegramSenderStreak === 'function') {
            this.senderStreak = new TelegramSenderStreak()
        }
        return this.senderStreak
    }

    private shouldCollapseSender(message: BaseMessage): boolean {
        if (message.preserveSenderHeader) return false
        const streak = this.getSenderStreak()
        if (!streak || !message.chatId) return false
        return streak.shouldCollapse({
            chatId: message.chatId,
            threadId: message.threadId,
            senderId: message.senderId,
            senderHeader: message.sender,
            isReply: Boolean(message.param?.reply_id),
        })
    }

    private recordDeliveredSender(message: BaseMessage): void {
        const streak = this.getSenderStreak()
        if (!streak || !message.chatId) return
        if (message.preserveSenderHeader) {
            streak.reset(message.chatId, message.threadId)
            return
        }
        streak.record({
            chatId: message.chatId,
            threadId: message.threadId,
            senderId: message.senderId,
            senderHeader: message.sender,
        })
    }

    private resetSenderStreak(chatId: number | undefined, threadId?: number): void {
        if (chatId === undefined) return
        this.getSenderStreak()?.reset(chatId, threadId)
    }

    private createMessageEntity(message: BaseMessage): Message {
        const messageEntity = new Message()
        messageEntity.chatId = message.chatId
        messageEntity.threadId = message.threadId
        messageEntity.conversationWxId = message.conversationWxId
        messageEntity.wxMsgId = message.id
        messageEntity.type = message.type
        messageEntity.wxSenderId = message.senderId
        messageEntity.content = message.content
        messageEntity.fhMsgId = message.fhMsgId
        messageEntity.source_type = message.source_type
        messageEntity.source_text = message.source_text
        messageEntity.sender = message.sender
        messageEntity.toWxid = message.toWxid
        messageEntity.msgId = message.msgId
        // 如果没有 createTime，使用当前时间戳（秒级）作为默认值
        messageEntity.createTime = message.createTime || Math.floor(Date.now() / 1000)
        return messageEntity
    }

    private async sendFileMessage(message: BaseMessage, messageEntity: Message): Promise<FileSendResult> {
        try {
            const configuration = await this.configurationService.getConfig()
            // Transcription is network-bound: send the audio first and append the text
            // by editing the caption, so a slow ASR call cannot hold the chat lane.
            const isVoice = message.file.sendType === 'voice'
            const button = isVoice ? wechatVoiceButton(this.currentVoiceAccount(),message.conversationWxId || message.wxId,message.id) : undefined
            // A dev.29 deployment explicitly set to WeChat must not silently start uploading audio to Tencent.
            const autoTencent = isVoice && configuration.autoTranscript && ['auto','tencent'].includes(config.VOICE_TRANSCRIPT_PROVIDER)
                && config.TENCENT_SECRET_ID && config.TENCENT_SECRET_KEY

            const inlineKeyboard = button ? [button] : message.param?.inline_keyboard
            const fileSize = message.file.fileSize ?? message.file.file.length
            const isSticker = String(message.file.sendType) === 'sticker' || message.source_type === 'emoji'
            const isEditingExisting = Boolean(message.param?.telegramUploadNoticeMessageId || message.param?.editMessageId)
            let deliveredDisplaySender = message.sender
            const resolveFileCaption = () => {
                const suppressSender = !isSticker && !isEditingExisting && message.file.caption === undefined && this.shouldCollapseSender(message)
                deliveredDisplaySender = suppressSender ? '' : message.sender
                return message.file.caption ?? deliveredDisplaySender
            }
            const shouldUseTelegramApiForLargeFile = ['document', 'video', 'audio'].includes(message.file.sendType) && (Boolean(message.file.filePath) || fileSize > TELEGRAM_BOT_API_UPLOAD_LIMIT)
            const msgRes = await runWithRawWechatContent(() => shouldUseTelegramApiForLargeFile
                ? this.sendLargeDocumentViaTelegramApi(message, resolveFileCaption())
                : this.sendTelegramRequest(message.chatId, async () => {
                    const fileCaption = resolveFileCaption()
                    const sent = await this.messageSender.sendFile(message.chatId, {
                        buff: message.file.file,
                        filename: message.file.fileName,
                        fileType: message.file.sendType,
                        caption: fileCaption,
                        width: message.file.width,
                        height: message.file.height,
                        duration: message.file.duration,
                        thumbnail: message.file.thumbnail,
                        cover: message.file.cover,
                        supportsStreaming: message.file.supportsStreaming,
                    }, {
                        parse_mode: 'HTML',
                        message_thread_id: message.threadId,
                        reply_id: message.param?.reply_id,
                        ...(inlineKeyboard?.length ? {inline_keyboard: inlineKeyboard} : {})
                    })
                    if (isSticker) {
                        this.resetSenderStreak(message.chatId, message.threadId)
                    } else if (!isEditingExisting) {
                        this.recordDeliveredSender(message)
                    }
                    return sent
                }))

            if (message.file.cleanupAfterSend && message.file.filePath) {
                await fs.promises.unlink(message.file.filePath).catch(() => undefined)
            }

            messageEntity.tgBotMsgId = parseInt(msgRes.message_id + '')
            await this.messageService.createOrUpdate(messageEntity)
            if (shouldUseTelegramApiForLargeFile) {
                if (isSticker) {
                    this.resetSenderStreak(message.chatId, message.threadId)
                } else if (!isEditingExisting) {
                    this.recordDeliveredSender(message)
                }
            }
            if (autoTencent) {
                // Detached edits are not part of the delivered audio's retry attempt.
                const append = () => this.appendTranscript(message, messageEntity.tgBotMsgId, button, deliveredDisplaySender)
                void (this.telegramSendAttempt ? this.telegramSendAttempt.exit(append) : append())
            }
            return {success: true}
        } catch (e) {
            await this.dealException(e, message)
            if (e instanceof TelegramUploadResultUnknownError || e?.skipRetry) {
                return {success: false, skipRetry: true}
            }
            return {success: false}
        }
    }

    private currentVoiceAccount():string {
        const wx = TelegramBotClient.getSpyClient('wxClient') as WeChatClient
        return wx?.hasLogin ? wx.wxInfo?.wxid || '' : ''
    }

    /** Runs after the audio is delivered; failure only leaves the caption unchanged. */
    private async appendTranscript(message: BaseMessage, messageId: number, button?: ReturnType<typeof wechatVoiceButton>, displaySender?: string): Promise<void> {
        try {
            const text = await SpeechService.getInstance().getTranscript(message.file.file)
            if (!text) return
            const header = displaySender !== undefined ? displaySender : message.sender
            const body = header ? `${header}\n${FormatUtils.escapeHtml(text)}` : FormatUtils.escapeHtml(text)
            const caption = splitTelegramHtml(body, 1024)[0]
            await runWithRawWechatContent(() => this.sendTelegramRequest(message.chatId, () => this.messageSender.editAudio(message.chatId, messageId, caption,button ? {inline_keyboard:[button]} : undefined)))
        } catch {
            // Do not log audio, transcript text, or Axios errors containing private request bodies.
            this.logger.warn('腾讯云自动转写或字幕更新失败，保留原语音')
        }
    }

    private async sendLargeDocumentViaTelegramApi(message: BaseMessage, overrideCaption?: string): Promise<{ message_id: string | number, editedInPlace?: boolean }> {
        const botMTPClient = TelegramBotClient.getSpyClient('botMTPClient')
        if (!botMTPClient?.hasLogin || !botMTPClient?.client) {
            throw new Error('Telegram API client not logged in')
        }

        const fileName = message.file.fileName || 'wechat-large-file'
        const totalSize = message.file.fileSize ?? message.file.file.length
        const noticeId: number | undefined = message.param?.telegramUploadNoticeMessageId
        const editMessageId: number | undefined = message.param?.editMessageId
        const editTargetIsMedia = Boolean(message.param?.editTargetIsMedia)
        const beforeFinalCommit: (() => Promise<void>) | undefined = message.param?.beforeFinalCommit
        const uploadStartedAt = Date.now()
        let editedInPlace = false

        try {
            const inputPeer = await botMTPClient.client.getInputEntity(message.chatId)
            const largeCaption = overrideCaption ?? message.file.caption ?? message.sender
            const isStreamingVideo = message.file.sendType === 'video' && Boolean(message.file.supportsStreaming)
            const result = await this.sendTelegramRequest(message.chatId, () => sendTelegramHtml(message.chatId,largeCaption,config.WECHAT_CUSTOM_EMOJI_ENABLED,1024,caption=>this.runTelegramUploadWithTimeout(
                fileName,
                totalSize,
                async progressCallback => {
                    if (typeof botMTPClient.client.getSender === 'function' && botMTPClient.client.session?.dcId) {
                        const uploadSource = message.file.filePath
                            ? {filePath: message.file.filePath, size: totalSize}
                            : message.file.file
                        const uploadedFile = await this.uploadLargeFileWithPriority(
                            botMTPClient.client,
                            fileName,
                            uploadSource,
                            progressCallback
                        )
                        if (editMessageId && editTargetIsMedia) {
                            await beforeFinalCommit?.()
                            try {
                                const edited = await botMTPClient.client.editMessage(inputPeer, {
                                    message: editMessageId,
                                    file: uploadedFile,
                                    text: caption || '',
                                    parseMode: 'html',
                                    forceDocument: !isStreamingVideo,
                                })
                                if (edited?.media) {
                                    editedInPlace = true
                                    return edited?.id ? edited : {id: editMessageId}
                                }
                                this.logger.warn(`MTProto 原地替换未附带媒体，降级为发送新消息: fileName=${fileName}, messageId=${editMessageId}`)
                            } catch (editErr) {
                                this.logger.warn(`MTProto 原地替换大文件消息失败，降级为发送新消息: fileName=${fileName}, messageId=${editMessageId}, error=${(editErr as any)?.message || editErr}`)
                            }
                        }
                        return botMTPClient.client.sendFile(inputPeer, {
                            file: uploadedFile,
                            caption,
                            replyTo: message.param?.reply_id ?? message.threadId,
                            topMsgId: message.threadId,
                            parseMode: 'html',
                            forceDocument: !isStreamingVideo,
                            ...(isStreamingVideo ? {
                                supportsStreaming: true,
                                ...(message.file.thumbnail?.length ? {thumb: message.file.thumbnail} : {}),
                            } : {}),
                        })
                    }
                    const file = message.file.filePath
                        ? new CustomFile(fileName,totalSize,message.file.filePath)
                        : new CustomFile(fileName,totalSize,'',message.file.file)
                    return botMTPClient.client.sendFile(inputPeer,{
                        file,caption,replyTo:message.param?.reply_id ?? message.threadId,topMsgId:message.threadId,
                        parseMode:'html',forceDocument:!isStreamingVideo,workers:TELEGRAM_MT_UPLOAD_WORKERS,progressCallback,
                        ...(isStreamingVideo ? {
                            supportsStreaming: true,
                            ...(message.file.thumbnail?.length ? {thumb: message.file.thumbnail} : {}),
                        } : {}),
                    })
                },
                message.file?.onUploadProgress
            ),()=>true,'mtproto',(message,caption)=>botMTPClient.client.editMessage(inputPeer,{message:message.id,text:caption,parseMode:'html'})), {background: true})
            if(!Number.isSafeInteger(result?.id) || result.id <= 0)throw new Error('Missing Telegram document receipt')
            return {message_id: result.id, editedInPlace}
        } catch (e) {
            await this.resetBotMTPClientConnection(botMTPClient).catch(resetError => {
                this.logger.warn(`重置 Telegram MTProto 连接失败: fileName=${fileName}, error=${resetError?.message || resetError}`)
            })

            const uploadedMessageId = await this.findRecentUploadedTelegramDocumentMessageId(
                botMTPClient,
                message.chatId,
                fileName,
                totalSize,
                uploadStartedAt,
                message.threadId
            )
            if (uploadedMessageId) {
                this.logger.info(`Telegram 大文件上传超时后确认已成功: fileName=${fileName}, tgMsgId=${uploadedMessageId}`)
                return {message_id: uploadedMessageId}
            }

            const resultUnknownError = new TelegramUploadResultUnknownError(
                `网络中断或上传超时，结果未知。请先检查 Telegram 是否已收到该文件；如果未收到，再手动重试。原始错误: ${e?.message || e}`
            )
            const bot = TelegramBotClient.getSpyClient('botClient').client as Telegraf
            const text = `上传状态未知\n${fileName}\n请先检查 Telegram 是否已收到；如果未收到，再手动重试`
            const markup = {inline_keyboard:[[{text:'🔄 重试下载',callback_data:`wmr:${message.id}`,style:'primary'}]]} as any
            await this.sendTelegramRequest<unknown>(message.chatId,()=>noticeId
                ? bot.telegram.editMessageText(message.chatId,noticeId,undefined,text,{reply_markup:markup})
                : bot.telegram.sendMessage(message.chatId,text,{message_thread_id:message.threadId,reply_markup:markup})
            ).catch(()=>undefined)
            throw resultUnknownError
        }
    }

    private async uploadLargeFileWithPriority(
        client: any,
        fileName: string,
        source: Buffer | { filePath: string; size: number },
        progressCallback: ((progress: number) => void) & { isCanceled?: boolean }
    ) {
        const isBuffer = Buffer.isBuffer(source)
        const size = isBuffer ? source.length : source.size
        const partSize = TELEGRAM_MT_UPLOAD_PART_SIZE
        const partCount = Math.max(1, Math.ceil(size / partSize))
        const fileId = readBigIntFromBuffer(generateRandomBytes(8), true, true)
        const isLarge = size > 10 * 1024 * 1024

        await client.getSender(client.session.dcId)
        progressCallback(0)

        const fh = isBuffer ? undefined : await fs.promises.open(source.filePath, 'r')
        const readPart = async (part: number): Promise<Buffer> => {
            const offset = part * partSize
            const len = Math.min(partSize, size - offset)
            if (isBuffer) return source.subarray(offset, offset + len)
            const buf = Buffer.allocUnsafe(len)
            let totalRead = 0
            while (totalRead < len) {
                const res = await fh!.read(buf, totalRead, len - totalRead, offset + totalRead)
                if (!res.bytesRead) throw new Error(`Unexpected EOF reading Telegram upload part ${part}`)
                totalRead += res.bytesRead
            }
            return buf
        }

        const concurrency = Math.max(1, Math.min(TELEGRAM_MT_UPLOAD_WORKERS, partCount))
        let nextPart = 0
        let completedParts = 0
        let fatalError: unknown

        const worker = async () => {
            // eslint-disable-next-line no-constant-condition
            while (true) {
                if (fatalError) return
                if (progressCallback.isCanceled) {
                    fatalError = new Error('USER_CANCELED')
                    return
                }
                // Yield before claiming the next chunk whenever ordinary Telegram
                // messages are sending so background uploads do not starve chat traffic.
                await this.waitForForegroundTelegramIdle()
                if (fatalError) return
                if (progressCallback.isCanceled) {
                    fatalError = new Error('USER_CANCELED')
                    return
                }
                const part = nextPart++
                if (part >= partCount) return

                let bytes: Buffer
                try {
                    bytes = await readPart(part)
                } catch (err) {
                    fatalError = err
                    return
                }
                // eslint-disable-next-line no-constant-condition
                while (true) {
                    if (fatalError) return
                    let sender: any
                    try {
                        sender = await client.getSender(client.session.dcId)
                        await sender.send(isLarge
                            ? new Api.upload.SaveBigFilePart({
                                fileId,
                                filePart: part,
                                fileTotalParts: partCount,
                                bytes,
                            })
                            : new Api.upload.SaveFilePart({
                                fileId,
                                filePart: part,
                                bytes,
                            }))
                        break
                    } catch (err: any) {
                        if (fatalError) return
                        if (progressCallback.isCanceled) {
                            fatalError = new Error('USER_CANCELED')
                            return
                        }
                        if (sender && typeof sender.isConnected === 'function' && !sender.isConnected()) {
                            await telegramSleep(1000)
                            continue
                        }
                        if (TelegramErrors?.FloodWaitError && err instanceof TelegramErrors.FloodWaitError) {
                            await telegramSleep(err.seconds * 1000)
                            continue
                        }
                        fatalError = err
                        return
                    }
                }
                completedParts++
                progressCallback(completedParts / partCount)
            }
        }

        try {
            await Promise.all(Array.from({length: concurrency}, () => worker()))
        } finally {
            if (fh) await fh.close().catch(() => undefined)
        }
        if (fatalError) {
            throw fatalError
        }

        return isLarge
            ? new Api.InputFileBig({ id: fileId, parts: partCount, name: fileName })
            : new Api.InputFile({ id: fileId, parts: partCount, name: fileName, md5Checksum: '' })
    }

    private async runTelegramUploadWithTimeout<T>(
        fileName: string,
        totalSize: number,
        uploadFn: (progressCallback: ((progress: number) => void) & { isCanceled?: boolean }) => Promise<T>,
        onUploadProgress?: (uploaded: number, total: number) => void
    ): Promise<T> {
        let timeoutId: NodeJS.Timeout | undefined
        const startedAt = Date.now()
        let lastProgressAt = startedAt
        let lastPercent = -1
        let lastLogAt = 0
        const progressCallback: ((progress: number) => void) & { isCanceled?: boolean } = (progress: number) => {
            const now = Date.now()
            lastProgressAt = now
            const ratio = Math.max(0, Math.min(1, Number(progress || 0)))
            const percent = Math.round(ratio * 100)
            onUploadProgress?.(Math.round(ratio * totalSize), totalSize)
            if (percent >= lastPercent + 25 || (percent > lastPercent && now - lastLogAt >= 30_000)) {
                lastPercent = percent
                lastLogAt = now
                this.logger.info(`Telegram 大文件上传中: fileName=${fileName}, totalSize=${this.formatBytes(totalSize)}, percent=${percent}%`)
            }
        }
        try {
            const uploadPromise = uploadFn(progressCallback)
            const timeoutPromise = new Promise<never>((_, reject) => {
                const check = () => {
                    const now = Date.now()
                    if (now - lastProgressAt >= TELEGRAM_MT_UPLOAD_NO_PROGRESS_TIMEOUT_MS) {
                        progressCallback.isCanceled = true
                        reject(new Error(`Telegram upload stalled with no progress for ${Math.round(TELEGRAM_MT_UPLOAD_NO_PROGRESS_TIMEOUT_MS / 1000)}s`))
                        return
                    }
                    if (now - startedAt >= TELEGRAM_MT_UPLOAD_MAX_TIMEOUT_MS) {
                        progressCallback.isCanceled = true
                        reject(new Error(`Telegram upload timeout after ${Math.round(TELEGRAM_MT_UPLOAD_MAX_TIMEOUT_MS / 1000)}s`))
                        return
                    }
                    timeoutId = setTimeout(check, 5000)
                    timeoutId.unref?.()
                }
                timeoutId = setTimeout(check, 5000)
                timeoutId.unref?.()
            })
            uploadPromise.catch(() => undefined)
            return await Promise.race([uploadPromise, timeoutPromise])
        } catch (e) {
            this.logger.warn(`Telegram 大文件上传超时/失败: fileName=${fileName}, totalSize=${this.formatBytes(totalSize)}, error=${e?.message || e}`)
            throw e
        } finally {
            if (timeoutId) {
                clearTimeout(timeoutId)
            }
        }
    }

    private stripTelegramHtml(html: string): string {
        return String(html || '')
            .replace(/<[^>]+>/g, '')
            .replace(/&lt;/g, '<')
            .replace(/&gt;/g, '>')
            .replace(/&quot;/g, '"')
            .replace(/&#39;/g, '\'')
            .replace(/&amp;/g, '&')
            .trim()
    }

    private async withDeadline<T>(promise: Promise<T>, timeoutMs: number, label: string): Promise<T> {
        let timer: NodeJS.Timeout | undefined
        try {
            const timeout = new Promise<never>((_, reject) => {
                timer = setTimeout(() => reject(new Error(`${label} timeout after ${Math.round(timeoutMs / 1000)}s`)), timeoutMs)
                timer.unref?.()
            })
            promise.catch(() => undefined)
            return await Promise.race([promise, timeout])
        } finally {
            if (timer) clearTimeout(timer)
        }
    }

    private async verifyRecentTelegramTextDelivery(
        chatId: number,
        htmlChunk: string,
        startedAt: number,
        threadId?: number
    ): Promise<{ status: 'delivered', messageId: number } | { status: 'missing' } | { status: 'unknown' }> {
        // Telegram forbids bots from calling messages.getHistory ({limit: 10} -> BOT_METHOD_INVALID).
        // Prefer the logged-in user MTProto client; only fall back to botMTPClient if unavailable.
        const userMTPClient = TelegramBotClient.getSpyClient('userMTPClient')
        const botMTPClient = TelegramBotClient.getSpyClient('botMTPClient')
        const reader = (userMTPClient?.hasLogin && userMTPClient?.client?.connected && typeof userMTPClient.client.getMessages === 'function')
            ? userMTPClient
            : (botMTPClient?.hasLogin && botMTPClient?.client?.connected && typeof botMTPClient.client.getMessages === 'function')
                ? botMTPClient
                : undefined
        if (!reader) {
            return { status: 'unknown' }
        }
        const expected = this.stripTelegramHtml(htmlChunk)
        if (!expected) {
            return { status: 'unknown' }
        }
        try {
            const messages = await this.withDeadline((async () => {
                const inputPeer = await reader.client.getInputEntity(chatId)
                return reader.client.getMessages(inputPeer, { limit: 10 })
            })(), 10_000, 'MTProto text delivery check')
            const minDateSec = Math.floor((startedAt - 15_000) / 1000)
            for (const msg of messages || []) {
                if (getTelegramThreadId(msg) !== threadId) continue
                const msgDate = Number(msg?.date || 0)
                if (msgDate && msgDate < minDateSec) continue
                if (String(msg?.message || '').trim() === expected) {
                    const id = Number(msg?.id || 0)
                    if (Number.isSafeInteger(id) && id > 0) {
                        return { status: 'delivered', messageId: id }
                    }
                }
            }
            return { status: 'missing' }
        } catch (e) {
            this.logger.warn(`回查 Telegram 文本送达状态失败: chatId=${chatId}, error=${e?.message || e}`)
            return { status: 'unknown' }
        }
    }

    private async findRecentUploadedTelegramDocumentMessageId(
        botMTPClient: any,
        chatId: number,
        fileName: string,
        totalSize: number,
        uploadStartedAt: number,
        threadId?: number,
        noticeId?: number
    ): Promise<number | undefined> {
        try {
            const userMTPClient = !noticeId ? TelegramBotClient.getSpyClient('userMTPClient') : undefined
            const reader = (!noticeId && userMTPClient?.hasLogin && userMTPClient?.client?.connected && typeof userMTPClient.client.getMessages === 'function')
                ? userMTPClient
                : botMTPClient
            const messages = await this.withDeadline((async () => {
                const inputPeer = await reader.client.getInputEntity(chatId)
                return reader.client.getMessages(inputPeer, noticeId ? {ids:[noticeId]} : {limit:10})
            })(), 15_000, 'MTProto document delivery check')
            for (const msg of messages || []) {
                if(noticeId && msg?.id !== noticeId)continue
                if (getTelegramThreadId(msg) !== threadId) continue
                const document = msg?.document
                if (!document) {
                    continue
                }

                const uploadedAt = Number(msg?.date ? new Date(msg.date * 1000).getTime() : 0)
                if (!noticeId && uploadedAt && uploadedAt + 10_000 < uploadStartedAt) {
                    continue
                }

                const uploadedFileName = document.attributes?.find((attr: any) => attr instanceof Api.DocumentAttributeFilename)?.fileName
                const uploadedSize = Number(document.size || 0)
                if (uploadedFileName === fileName && uploadedSize === totalSize) {
                    return Number(msg.id)
                }
            }
        } catch (e) {
            this.logger.warn(`回查 Telegram 最近上传文件失败: chatId=${chatId}, fileName=${fileName}, error=${e?.message || e}`)
        }
        return undefined
    }

    private async resetBotMTPClientConnection(botMTPClient: any): Promise<void> {
        if (!botMTPClient?.client) {
            return
        }
        try {
            await botMTPClient.client.disconnect()
        } catch {
            // ignore disconnect errors during forced reset
        }
        await botMTPClient.client.connect()
    }

    async sendTelegramFileNotice(chatId: number, html: string, threadId?: number): Promise<number> {
        const bot = TelegramBotClient.getSpyClient('botClient').client as Telegraf
        const sent = await this.sendTelegramRequest(chatId, () => bot.telegram.sendMessage(chatId, html, {message_thread_id: threadId,parse_mode:'HTML'}))
        return sent.message_id
    }

    private async sendBusinessCardMessage(message: BaseMessage, messageEntity: Message): Promise<boolean> {
        try {
            const client = TelegramBotClient.getSpyClient('botClient').client as Telegraf
            const msgRes = await this.sendTelegramRequest(message.chatId, () => sendTelegramHtml(message.chatId,message.content,config.WECHAT_CUSTOM_EMOJI_ENABLED,1024,caption=>client.telegram.sendPhoto(message.chatId, {source: message.file.file, filename: message.file.fileName}, {
                message_thread_id: message.threadId,
                caption,
                parse_mode: 'HTML',
                show_caption_above_media: true,
                reply_markup: {
                    inline_keyboard: [[{text: '➕ 添加为好友', callback_data: `af:${message.businessCardId}`, style: 'success'}]]
                },
            } as any),()=>true,'botApi',(sent,caption)=>client.telegram.editMessageCaption(message.chatId,sent.message_id,undefined,caption,{parse_mode:'HTML',show_caption_above_media:true} as any)))

            messageEntity.tgBotMsgId = parseInt(msgRes.message_id + '')
            await this.messageService.createOrUpdate(messageEntity)
            this.resetSenderStreak(message.chatId, message.threadId)
            return true
        } catch (e) {
            await this.dealException(e, message)
            return false
        }
    }

    private sendTelegramLocationCard(
        telegram: Telegraf['telegram'],
        chatId: number,
        threadId: number | undefined,
        location: WechatLocation,
        extra?: {senderName?: string; replyId?: number},
    ) {
        const {latitude, longitude, address} = location
        const baseTitle = location.title || address
        const senderPrefix = (extra?.senderName || '').trim()
        const displayTitle = baseTitle ? (senderPrefix ? `${senderPrefix} · ${baseTitle}` : baseTitle) : ''
        const reply_markup = buildLocationCopyKeyboard(location)
        const options = {
            message_thread_id: threadId,
            ...(extra?.replyId ? {reply_parameters: {message_id: extra.replyId}} : {}),
            ...(reply_markup ? {reply_markup} : {}),
        }
        // Native sendVenue keeps Telegram Desktop's compact map card width while
        // preserving venue metadata on forward; copy_text buttons enable 1-tap copy.
        return this.sendTelegramRequest(chatId, () => displayTitle
            ? telegram.sendVenue(chatId, latitude, longitude, displayTitle, address || baseTitle, options as any)
            : telegram.sendLocation(chatId, latitude, longitude, options as any))
    }

    private async sendLocationMessage(message: BaseMessage, messageEntity: Message): Promise<boolean> {
        try {
            const telegram = (TelegramBotClient.getSpyClient('botClient').client as Telegraf).telegram
            const location = readWechatLocation(message.source_text)
            if(!location)throw new Error('wechatLocationInvalid')
            const isGroup = Boolean(message.wxId && (message.wxId.endsWith('@chatroom') || message.wxId.endsWith('@im.chatroom')))
            const senderName = isGroup ? decodeHTML(String(message.sender || '').replace(/<[^>]*>/g, '')).trim() : ''
            const msgRes = await this.sendTelegramLocationCard(telegram, message.chatId, message.threadId, location, {
                senderName,
                replyId: message.param?.reply_id,
            })

            messageEntity.tgBotMsgId = parseInt(msgRes.message_id + '')
            await this.messageService.createOrUpdate(messageEntity)
            this.resetSenderStreak(message.chatId, message.threadId)
            return true
        } catch (e) {
            await this.dealException(e, message)
            return false
        }
    }

    private async sendRevokeMessage(message: BaseMessage): Promise<boolean> {
        try {
            const revokeMsg = await this.messageService.getByWxMsgId(message.revokeMsgId)
            // Recall follows the original delivery, not today's routing or feature flag.
            const chatId = revokeMsg?.chatId || message.chatId
            const original = revokeMsg || {threadId: message.threadId}
            const client = TelegramBotClient.getSpyClient('botClient').client as Telegraf
            if (config.TELEGRAM_RECALL_ACTION === 'delete') {
                // Clean-remove on recall: delete the Telegram copy instead of posting a recall notice.
                const tgBotMsgId = Number((original as any)?.tgBotMsgId)
                if (Number.isSafeInteger(tgBotMsgId) && tgBotMsgId > 0) {
                    try {
                        await this.sendTelegramRequest(chatId, () => client.telegram.deleteMessage(chatId, tgBotMsgId))
                    } catch (err: any) {
                        const desc = String(err?.response?.description || err?.message || '').toLowerCase()
                        if (!desc.includes('message to delete not found') && !desc.includes('message_id_invalid')) {
                            this.logger.warn(`撤回删除 Telegram 消息失败 (chatId=${chatId}, msgId=${tgBotMsgId}):`, safeErrorDetails(err))
                        }
                    }
                }
                this.resetSenderStreak(chatId, (original as any)?.threadId)
                return true
            }
            await annotateTelegramRecall(WebMessageStore.getInstance(),client.telegram,message.wxId,String(message.revokeMsgId),chatId,original,'',message.content || '消息已撤回',action=>this.sendTelegramRequest(chatId,action))
            return true
        } catch (e) {
            await this.dealException(e, message)
            return false
        }
    }

    handlerMessage(): Promise<unknown> {
        throw new Error('Method not implemented.')
    }

    private orphanCommandHandler?: TelegramOrphanCommandHandler
    private getOrphanCommandHandler(): TelegramOrphanCommandHandler {
        return this.orphanCommandHandler ??= new TelegramOrphanCommandHandler({
            getOwnerId: async () => {
                const cfg = await this.configurationService.getConfig()
                const id = Number(cfg?.chatId)
                return Number.isSafeInteger(id) && id > 0 ? id : undefined
            },
            getService: () => {
                const userClient = TelegramBotClient.getSpyClient('userMTPClient')
                if (!userClient?.hasLogin || !userClient?.client) return undefined
                return TelegramOrphanGroupService.forClient(userClient.client)
            },
            pleaseLoginUserBotText: () => this.i18n.t('login.please_login_user_bot'),
        })
    }

    private blacklistCommandHandler?: TelegramBlacklistCommandHandler
    private onboardingHandler?: TelegramOnboardingHandler
    private getOnboardingHandler(): TelegramOnboardingHandler {
        return this.onboardingHandler ??= new TelegramOnboardingHandler({
            getConfig: () => this.configurationService.getConfig(),
            saveConfig: async cfg => {
                await this.configurationService.saveConfig(cfg)
                if (cfg.autoArchive) TelegramAutoArchiveService.triggerActiveSweep()
                return cfg
            },
            isEnvModeLocked: () => Boolean(config.FORUM_TOPICS_MODE),
            getEffectiveForumMode: () => ChatForumService.getInstance().getMode().catch(() => 'off' as const),
            getLoginStatus: () => ({
                tgUserLoggedIn: Boolean(TelegramBotClient.getSpyClient('userMTPClient')?.hasLogin),
                wxLoggedIn: Boolean(TelegramBotClient.getSpyClient('wxClient')?.hasLogin),
            }),
            getStats: async () => {
                const [bindings, topics, bl] = await Promise.all([
                    typeof this.bindGroupService.getAllBindings === 'function'
                        ? this.bindGroupService.getAllBindings().catch(() => [])
                        : this.bindGroupService.getAll().catch(() => []),
                    ChatForumService.getInstance().listTopics().catch(() => []),
                    BlacklistService?.getInstance?.()?.list({syncMuted: false, pageSize: 1}).catch(() => ({counts: {total: 0}})) ?? Promise.resolve({counts: {total: 0}}),
                ])
                return {
                    bindingsCount: bindings.length,
                    topicsCount: topics.filter(t => t.status === 'ready' && t.threadId).length,
                    blacklistCount: bl?.counts?.total || 0,
                }
            },
            configureMiniAppMenu: chatId => this.configureMiniAppMenu(chatId),
            setLanguage: lang => {
                this.i18n.setLanguage(lang)
                if (this.client) TgCommandHelper.setCommand(this.client)
            },
            onOwnerBound: chatId => {
                this.chatId = chatId
            },
            startTgUserLogin: () => {
                this.loginUserClient()
            },
            startWechatLogin: () => {
                this.loginWechatClient()
            },
            openSubPanel: async (ctx, panel) => {
                if (panel === 'forum') {
                    const card = await this.renderForumModeCard()
                    await deliverRichCard(ctx, card, {edit: true})
                } else if (panel === 'settings') {
                    const card = await this.renderSettingsCard()
                    await deliverRichCard(ctx, card, {edit: true})
                } else if (panel === 'blacklist') {
                    await this.getBlacklistCommandHandler().handleCommand(ctx, '')
                } else if (panel === 'help') {
                    try {
                        await ctx.reply(TgCommandHelper.helpHtml(), {parse_mode: 'HTML'})
                    } catch {
                        await ctx.reply(TgCommandHelper.helpText())
                    }
                }
            },
        })
    }

    public async notifyWechatLoginSuccess(chatId: number, options?: {interactive?: boolean}): Promise<void> {
        if (!chatId || !this.client?.telegram) return
        if (typeof TelegramOnboardingHandler === 'function') {
            try {
                const card = await this.getOnboardingHandler().renderWechatLoginReadyCard(options)
                const delivered = await deliverRichCard({
                    chat: {id: chatId, type: 'private'},
                    telegram: this.client.telegram,
                } as unknown as Context, card, {chatId})
                if (delivered.ok) return
            } catch { /* fall back to plain notice */ }
        }
        await this.client.telegram.sendMessage(chatId, this.i18n.t('wechat.login_success'))
    }
    private getBlacklistCommandHandler(): TelegramBlacklistCommandHandler {
        return this.blacklistCommandHandler ??= new TelegramBlacklistCommandHandler({
            getOwnerId: async () => {
                const cfg = await this.configurationService.getConfig()
                const id = Number(cfg?.chatId)
                return Number.isSafeInteger(id) && id > 0 ? id : undefined
            },
            getService: () => BlacklistService.getInstance(),
            resolveCurrentBinding: async (chatId, threadId) => {
                const b = await this.bindGroupService.resolveTelegram(chatId, threadId)
                if (!b) return undefined
                return {
                    wxId: b.wxId,
                    name: b.name,
                    alias: b.alias,
                    type: b.type,
                    isReceive: b.isReceive,
                    threadId: b.threadId,
                    forumCategory: b.forumCategory,
                }
            },
            getBindingStatus: async wxId => {
                const b = typeof this.bindGroupService.getBindingByWxId === 'function'
                    ? await this.bindGroupService.getBindingByWxId(wxId)
                    : await this.bindGroupService.getByWxId(wxId)
                if (!b) return 'none'
                return b.threadId ? 'topic' : 'group'
            },
            searchDirectoryCandidates: async (query, category = 'all') => {
                const q = String(query || '').trim().toLowerCase()
                const byWxId = new Map<string, BlacklistCandidate & {searchText: string; rank: number}>()
                const put = (wxId: string, name: string, type: number, searchExtra: string, boundRank: number) => {
                    const id = String(wxId || '').trim()
                    if (!id) return
                    if (category === 'room' && type !== 1) return
                    if (category === 'contact' && type !== 0) return
                    if (category === 'official' && type !== 2) return
                    const display = String(name || id).trim()
                    const hay = `${display} ${searchExtra} ${id}`.toLowerCase()
                    if (q && !hay.includes(q)) return
                    let rank = boundRank
                    if (q) {
                        if (id.toLowerCase() === q || display.toLowerCase() === q) rank += 100
                        else if (display.toLowerCase().startsWith(q)) rank += 50
                    }
                    const prev = byWxId.get(id)
                    if (!prev || rank > prev.rank || (prev.name === id && display !== id)) {
                        byWxId.set(id, {wxId: id, name: display, type, searchText: hay, rank})
                    }
                }
                const allBindings = typeof this.bindGroupService.getAllBindings === 'function'
                    ? await this.bindGroupService.getAllBindings().catch(() => [])
                    : await this.bindGroupService.getAll().catch(() => [])
                for (const b of allBindings || []) {
                    if (!b?.wxId) continue
                    const t = inferBlacklistType(b.wxId, b.type, {forumCategory: b.forumCategory})
                    put(b.wxId, b.alias || b.name || b.wxId, t, `${b.name || ''} ${b.alias || ''}`, 20)
                }
                try {
                    const rooms = await WxRoomRepository.getInstance().getAll()
                    for (const r of rooms || []) {
                        const id = String((r as any)?.chatroomId || '').trim()
                        if (!id) continue
                        const display = String((r as any)?.remark || (r as any)?.nickName || id).trim()
                        put(id, display, 1, `${(r as any)?.nickName || ''} ${(r as any)?.remark || ''}`, 10)
                    }
                } catch { /* ignore */ }
                try {
                    const contacts = await WxContactRepository.getInstance().getAll()
                    for (const c of contacts || []) {
                        const id = String((c as any)?.userName || '').trim()
                        if (!id || id.endsWith('@chatroom')) continue
                        const vf = Number((c as any)?.verifyFlag || 0)
                        const isOfficial = id.startsWith('gh_') || ((vf & 8) !== 0 && !id.endsWith('@openim'))
                        const t = inferBlacklistType(id, isOfficial ? 2 : 0, {official: isOfficial})
                        const display = String((c as any)?.remark || (c as any)?.nickName || (c as any)?.alias || id).trim()
                        put(id, display, t, `${(c as any)?.nickName || ''} ${(c as any)?.remark || ''} ${(c as any)?.alias || ''}`, 5)
                    }
                } catch { /* ignore */ }
                return [...byWxId.values()]
                    .sort((a, b) => (b.rank - a.rank) || a.name.localeCompare(b.name, 'zh-CN'))
                    .slice(0, 60)
                    .map(({wxId, name, type}) => ({wxId, name, type}))
            },
        })
    }

    private static instance = undefined
    private configurationService = ConfigurationService.getInstance()
    private bindGroupService: BindGroupService
    private messageService: MessageService
    private chatId: number
    // 等待命令输入
    private waitInputCommand: string | undefined = undefined
    private phoneNumber: string | undefined = undefined
    private password: string | undefined = undefined
    private phoneCode = ''
    private userLoginTask?: Promise<void>
    private messageSender: MessageSender
    // bot 启动时间
    private startTime: Date
    config: Configuration | undefined
    // 添加消息缓冲服务
    private messageBufferService = MessageBufferService.getInstance()
    // 所有转发消息和重试共用同一发送队列
    private telegramMessageQueue: QueuedTelegramMessage[] = []
    /** Per-chat media/non-media serial lanes, sharing the same rate limiter. */
    private chatLanes = new Map<string, Promise<void>>()
    private activeWebUISync = new Set<string>()
    private telegramQueueBlockedUntil = 0
    private telegramNextGlobalSendAt = 0
    private telegramNextSendAtByChat = new Map<string, number>()
    private telegramSendAttempt?: AsyncLocalStorage<TelegramSendAttempt>
    // Standalone callers/tests can send without a queued attempt. Queued sends
    // always read/write their async-local state, never this compatibility fallback.
    private standaloneDeliveryUncertain = false
    private get currentDeliveryUncertain(): boolean {
        return this.telegramSendAttempt?.getStore()?.deliveryUncertain ?? this.standaloneDeliveryUncertain ?? false
    }
    private set currentDeliveryUncertain(value: boolean) {
        const attempt = this.telegramSendAttempt?.getStore()
        if (attempt) attempt.deliveryUncertain = value
        else this.standaloneDeliveryUncertain = value
    }
    // i18n实例
    private i18n = I18n.getInstance()
    // Telegram Bot 连接状态管理
    private isConnected = false
    private readonly RECONNECT_BASE_DELAY = 5000 // 5秒基础延迟

    static getInstance(): TelegramBotClient {
        if (!TelegramBotClient.instance) {
            TelegramBotClient.instance = new TelegramBotClient()
        }
        return TelegramBotClient.instance
    }

    private constructor() {
        super()
        // 重新初始化 logger，使用更具体的类别名
        this.logger = LogUtils.config().getLogger('TelegramBot')

        if (config.PROTOCOL === 'socks5' && config.HOST !== '' && config.PORT !== '') {
            const info = {
                hostname: config.HOST,
                port: config.PORT,
                username: config.USERNAME,
                password: config.PASSWORD
            }

            // SAFETY: Proxy agents implement Node's Agent contract; this bridges differing dependency type versions.
            const socksAgent = new SocksProxyAgent(info) as unknown as http.Agent
            this.client = new Telegraf(config.BOT_TOKEN, {
                telegram: {
                    agent: socksAgent
                }
            })
        } else if ((config.PROTOCOL === 'http' || config.PROTOCOL === 'https') && config.HOST !== '' && config.PORT !== '') {
            const proxyUrl = `${config.PROTOCOL}://${config.USERNAME}:${config.PASSWORD}@${config.HOST}:${config.PORT}`
            // SAFETY: Proxy agents implement Node's Agent contract; this bridges differing dependency type versions.
            const httpAgent = new HttpsProxyAgent(proxyUrl) as unknown as http.Agent
            this.client = new Telegraf(config.BOT_TOKEN, {
                telegram: {
                    agent: httpAgent
                }
            })
        } else {
            this.client = new Telegraf(config.BOT_TOKEN)
        }
        installBotUiEmojiOnTelegraf(this.client)
        this.hasReady = true
        telegramDisplay.prepareEmoji = chatId=>this.prepareTelegramEmoji(chatId)
        // 加载配置
        this.configurationService.getConfig().then(config => {
            this.chatId = config.chatId
            this.config = config
            setBotUiEmojiEnabled(config.botUiEmoji !== false)
            setCollapseConsecutiveSenderEnabled(config.collapseConsecutiveSender !== false)
            // 设置语言
            if (config.language) {
                this.i18n.setLanguage(config.language)
            }
        })
        this.bindGroupService = BindGroupService.getInstance()
        this.messageService = MessageService.getInstance()
        // 判断文件夹是否存在
        if (!fs.existsSync('save-files')) {
            fs.mkdirSync('save-files')
        }
        this.messageSender = SenderFactory.createSender(this.client)
        this.messageBufferService.configure(()=>{
            const wechat = TelegramBotClient.getSpyClient('wxClient')
            if(!(wechat instanceof WeChatClient))return undefined
            const botId = this.client.botInfo?.id
            return wechat?.hasLogin && wechat.wxInfo?.wxid && botId ? `${botId}:${wechat.wxInfo.wxid}` : undefined
        },(message,key)=>this.enqueueTelegramRetry(message,key),async(id,status)=>{
            if(process.env.WEBUI_ENABLED !== 'false')await WebMessageStore.getInstance().setTelegramStatus(id,status)
        })
    }

    private async sendTextMsg(message: BaseMessage): Promise<boolean> {
        // 为了保持向后兼容性，保留此方法，但建议使用 sendTextMsgSynchronously
        this.logger.debug(`使用legacy sendTextMsg方法: ${message.id}`)
        return await this.sendTextMsgSynchronously(message)
    }

    private async dealException(e, message: BaseMessage) {
        this.logger.error('消息发送异常:', safeErrorDetails(e))

        // 检查是否是Telegram API响应错误
        if (e.response && e.response.error_code) {
            const desc = String(e.response.description || '')
            if (isDeletedForumError(e) && await ChatForumService.getInstance().isManagedForum(message.chatId).catch(() => false)) {
                const recovered = await ChatForumService.getInstance().recoverDeletedForum(message.chatId).catch(err => {
                    this.logger.warn('自动重建失效话题群失败:', safeErrorDetails(err))
                    return undefined
                })
                if (recovered) {
                    this.logger.warn(`检测到托管话题群 (${message.chatId}, category=${recovered.category}) 已在 Telegram 删除或失效，已自动重建为 ${recovered.newChatId}`)
                    try {
                        const cfg = await this.configurationService.getConfig()
                        if (cfg?.chatId > 0) {
                            const categoryLabel = {contact: '联系人话题群', room: '群聊话题群', official: '公众号话题群', unified: '微信总话题群'}[recovered.category] || '话题群'
                            void this.client?.telegram?.sendMessage(
                                cfg.chatId,
                                `♻️ 检测到原有${categoryLabel}在 Telegram 中已不存在，已自动为你重新创建新的话题群。`,
                            ).catch(() => undefined)
                        }
                    } catch { /* best-effort admin notice */ }
                }
            }
            else if (e.response.error_code === 403 && !message.threadId && !await this.bindGroupService.isManagedForum(message.chatId)) {
                await this.bindGroupService.removeByChatIdOrWxId(message.chatId, message.conversationWxId || message.wxId || undefined)
                const config = await this.configurationService.getConfig()
                if (config.chatId > 0) message.chatId = config.chatId
            }
            else if (e.response.error_code === 400 && message.threadId && message.threadId > 1) {
                if (/message thread not found|TOPIC_DELETED/i.test(desc)) {
                    const recovered = await ChatForumService.getInstance().recoverMissingThread(message.chatId, message.threadId).catch(() => false)
                    if (recovered) {
                        this.logger.warn(`检测到已删除的话题 (${message.chatId}/${message.threadId})，已解绑并在下次消息自动重建`)
                    }
                } else if (/TOPIC_CLOSED/i.test(desc)) {
                    await ChatForumService.getInstance().reopenClosedTopic(message.chatId, message.threadId).catch(() => false)
                }
            }
            // Telegram Too Many Requests
            else if (e.response.error_code === 429) {
                const retryAfter = this.recordTelegramRetryAfter(e)
                this.logger.warn(`Telegram 429，暂停发送 ${retryAfter?.seconds || 20} 秒后从统一队列重试: ${message.id}`)
            }
        }
        // 处理网络错误 (如 FetchError, ECONNRESET 等)
        else if (e.code === 'ECONNRESET' || e.type === 'system' || e.name === 'FetchError') {
            this.logger.warn(`网络错误，保留消息并按送达状态处理: ${message.id}`)
            // 网络错误让缓冲区处理重试
        }
        // 其他未知错误
        else {
            this.logger.warn(`发送失败，保留消息并按送达状态处理: ${message.id}`)
        }
    }

    private currentThread(ctx: Context): number | undefined {
        return getTelegramThreadId(ctx.message ?? ctx.callbackQuery?.message)
    }

    private belongsToContext(stored: Message | undefined, ctx: Context): boolean {
        return isSameTelegramDestination(stored, ctx.chat?.id, this.currentThread(ctx))
    }

    private async blockForumMutation(ctx: Context, directoryMarkup?: Parameters<typeof replyDirectoryText>[2]): Promise<boolean> {
        const chatId = ctx.chat?.id
        if (!chatId || !await this.bindGroupService.isManagedForum(chatId)) return false
        const threadId = this.currentThread(ctx)
        const isChatForum = await ChatForumService.getInstance().isManagedForum(chatId).catch(() => false)
        if (isChatForum) {
            if (threadId && threadId > 1) return false
            const text = '请在具体话题内执行此命令，不要在 General 总话题操作。'
            if (directoryMarkup) await replyDirectoryText(ctx, text, directoryMarkup)
            else await ctx.reply(text, {message_thread_id: threadId})
            return true
        }
        const text = '公众号话题群不支持整群解绑、重绑、更新或退出。请在私聊中使用 /official。'
        if (directoryMarkup) await replyDirectoryText(ctx, text, directoryMarkup)
        else await ctx.reply(text, {message_thread_id: threadId})
        return true
    }

    private async restoreLocationCard(ctx: Context): Promise<void> {
        const {chatId: owner} = await this.configurationService.getConfig()
        if(!ctx.from?.id || ctx.from.id !== Number(owner))return
        const reply = getRealReplyToMessage(ctx.message)
        // In a non-forum supergroup a reply may have a message_thread_id even
        // though the original card (and its archived receipt) has no topic.
        const isForum = 'is_forum' in ctx.chat && ctx.chat.is_forum
        const chatId = ctx.chat.id, threadId = isForum ? this.currentThread(ctx) : undefined
        const answer = (key:string) => ctx.reply(this.i18n.t(key),{message_thread_id:threadId})
        if(!reply || reply.from?.id !== ctx.botInfo?.id || reply.chat?.id !== chatId || !('location' in reply || 'venue' in reply)){
            await answer('location.reply_required')
            return
        }
        if(('has_protected_content' in reply && reply.has_protected_content)
            || ('has_protected_content' in ctx.message && ctx.message.has_protected_content)
            || (isForum && getTelegramThreadId(reply) !== threadId)){
            await answer('location.unavailable')
            return
        }
        try{
            const visible = reply.venue
            let point: WechatLocation | undefined
            if(visible?.title || visible?.address){
                point = {...visible.location,title:visible.title,address:visible.address}
            }else{
                const stored = await this.messageService.getByBotMsgId(chatId,reply.message_id,threadId)
                const isLocation = stored?.type === 5 || stored?.source_type === 'location' || stored?.source_type === '48'
                if(isSameTelegramDestination(stored,chatId,threadId) && isLocation)point = readWechatLocation(stored.source_text)
                // Before dev.25 this bot rendered the place text in a single inert button.
                const rows = reply.reply_markup?.inline_keyboard
                const button = rows?.length === 1 && rows[0].length === 1 ? rows[0][0] : undefined
                if(!(point?.title || point?.address) && reply.location && button?.callback_data === 'null' && button.text?.trim()){
                    point = {...reply.location,title:button.text.trim(),address:''}
                }
            }
            if(!point || !(point.title || point.address)){
                await answer('location.unavailable')
                return
            }
            // Repost only here, without replacing the original Telegram receipt used for recall/quotes.
            await this.sendTelegramLocationCard(ctx.telegram,chatId,threadId,point)
        }catch(error){
            this.logger.warn('Telegram location card restore failed',safeErrorDetails(error))
            await answer('send.failed')
        }
    }

    private async ingressReply(ctx: Context): Promise<{replyMessageId: number} | undefined> {
        const replyId = getRealReplyToMessage(ctx.message)?.message_id
        if (!replyId) return undefined
        const stored = await this.messageService.getByBotMsgId(ctx.chat.id, replyId, this.currentThread(ctx))
        return this.belongsToContext(stored, ctx) ? {replyMessageId: replyId} : undefined
    }

    private async notifyCallbackError(ctx: Context, text: string): Promise<void> {
        if (typeof ctx.answerCbQuery === 'function') {
            try {
                await ctx.answerCbQuery(text, {show_alert: true})
                return
            } catch {
                // Fall back to chat reply if callback query already expired or was answered.
            }
        }
        await replyDirectoryText(ctx, text)
    }

    private formatSolitaireHtml(title: string): string {
        const lines = title.replace(/\r\n?/g, '\n').split('\n')
        const head = FormatUtils.escapeHtml(lines[0] || '')
        const body = lines.slice(1).join('\n').trim()
        if (!body) return `<b>${head}</b>`
        return `<b>${head}</b>\n\n<blockquote>${FormatUtils.escapeHtml(body)}</blockquote>`
    }

    /** Owner-only: the group nickname is what WeChat shows in the solitaire list. */
    private async handleSolitaireJoin(ctx: Context, callback: string): Promise<void> {
        const ownerId = ctx.from?.id
        const config = await this.configurationService.getConfig()
        if (!ownerId || ownerId !== config.chatId) {
            await this.notifyCallbackError(ctx, this.i18n.t('solitaire.owner_only'))
            return
        }
        const token = callback.slice(3)
        const target = solitaireJoins.resolve(token, ownerId)
        if (!target) {
            await this.notifyCallbackError(ctx, this.i18n.t('solitaire.expired'))
            return
        }
        const wxClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient
        if (!wxClient?.hasLogin) {
            await this.notifyCallbackError(ctx, this.i18n.t('login.please_login_wx'))
            return
        }
        try {
            await ctx.answerCbQuery()
        } catch (error) {
            this.logger?.debug?.('Solitaire callback acknowledge failed', error?.code || error?.name)
        }
        try {
            this.groupMemberNames ??= createGroupMemberNameResolver(() => wxClient.wxInfo?.wxid || '')
            const fallback = wxClient.wxInfo?.nickName || target.selfId
            const name = await this.groupMemberNames(target.toWxid, target.selfId, fallback)
            if (typeof name !== 'string' || !name.trim()) {
                // Only a genuinely missing name is refused; a nickname that reads
                // "undefined" is real data and must stay joinable.
                this.logger?.warn('Solitaire join skipped: no usable WeChat name')
                await replyDirectoryText(ctx, this.i18n.t('solitaire.no_name'))
                return
            }
            const body = solitaireJoinBody({
                wxid: target.selfId, toWxid: target.toWxid, content: name,
                msgId: target.msgId, newMsgId: target.newMsgId,
            })
            const outcome = await sendSolitaireJoin(body)
            if (outcome.status === 'joined') {
                await this.sendSolitaireUpdate(ctx, target, outcome.title, outcome.newMsgId)
            } else if (outcome.status === 'rejected') {
                await replyDirectoryText(ctx, this.i18n.t('solitaire.rejected', {reason: outcome.reason}))
            } else {
                await replyDirectoryText(ctx, this.i18n.t('solitaire.unknown'))
            }
        } catch (error) {
            this.logger?.warn('Solitaire join unavailable', error?.message || error?.name)
            await replyDirectoryText(ctx, this.i18n.t('solitaire.unknown'))
        }
    }

    /** Sends the updated list as a fresh message with both join buttons. */
    private async sendSolitaireUpdate(ctx: Context, target: {toWxid: string, selfId: string}, title?: string, newMsgId?: string): Promise<void> {
        if (!title) return
        const ownerId = ctx.from?.id
        if (!ownerId) return
        try {
            const {joinToken, customToken} = solitaireJoins.register(ownerId, target.toWxid, target.selfId, newMsgId)
            const html = this.formatSolitaireHtml(title)
            const threadId = this.currentThread(ctx)
            await deliverRichCard(ctx, {
                html,
                reply_markup: {inline_keyboard: [[
                    {text: this.i18n.t('solitaire.join_button'), callback_data: `sl:${joinToken}`, style: 'primary'},
                    {text: this.i18n.t('solitaire.custom_button'), callback_data: `slc:${customToken}`},
                ]]},
            }, {threadId})
        } catch (error) {
            this.logger?.warn('Solitaire update send failed', error?.code || error?.name)
        }
    }

    /** Resolves the newest solitaire for the bound WeChat conversation. */
    private async latestSolitaireTarget(ctx: Context, ownerId: number) {
        if (!ctx.chat?.type.includes('group')) return undefined
        const binding = await this.bindGroupService.resolveTelegram(ctx.chat.id, this.currentThread(ctx))
        if (!binding?.wxId) return undefined
        return solitaireJoins.latest(ownerId, binding.wxId) || solitaireJoins.latest(ownerId, binding.wxId)
    }

    /** Asks for the entry text; the reply is the plain-text fallback for rich input. */
    private async handleSolitaireCustom(ctx: Context, callback: string): Promise<void> {
        const ownerId = ctx.from?.id
        const config = await this.configurationService.getConfig()
        if (!ownerId || ownerId !== config.chatId) {
            await this.notifyCallbackError(ctx, this.i18n.t('solitaire.owner_only'))
            return
        }
        const target = solitaireJoins.resolve(callback.slice(4), ownerId)
        if (!target) {
            await this.notifyCallbackError(ctx, this.i18n.t('solitaire.expired'))
            return
        }
        try {
            await ctx.answerCbQuery()
        } catch (error) {
            this.logger?.debug?.('Solitaire custom acknowledge failed', error?.code || error?.name)
        }
        solitaireJoins.setPending(ownerId, ctx.chat?.id, this.currentThread(ctx), target)
        await ctx.reply(this.i18n.t('solitaire.custom_prompt'), {
            reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: 'pc:cancel', style: 'danger'} as any]]},
            reply_parameters: ctx.callbackQuery?.message ? {message_id: ctx.callbackQuery.message.message_id} : undefined,
        })
    }

    /** Shared by the custom prompt and /join; content replaces the nickname entirely. */
    private async submitSolitaireContent(ctx: Context, target: {toWxid: string, selfId: string, msgId?: string, newMsgId?: string}, content: string): Promise<void> {
        const text = String(content ?? '').replace(/\r\n?/g, '\n').trim()
        if (!text) {
            await replyDirectoryText(ctx, this.i18n.t('solitaire.custom_empty'))
            return
        }
        const ownerId = ctx.from?.id
        if (!ownerId) return
        const config = await this.configurationService.getConfig()
        if (ownerId !== config.chatId) {
            await replyDirectoryText(ctx, this.i18n.t('solitaire.owner_only'))
            return
        }
        try {
            const body = solitaireJoinBody({wxid: target.selfId, toWxid: target.toWxid, content: text,
                msgId: target.msgId, newMsgId: target.newMsgId})
            const outcome = await sendSolitaireJoin(body)
            if (outcome.status === 'rejected') {
                await replyDirectoryText(ctx, this.i18n.t('solitaire.rejected', {reason: outcome.reason}))
            } else if (outcome.status === 'unknown') {
                await replyDirectoryText(ctx, this.i18n.t('solitaire.unknown'))
            } else {
                await this.sendSolitaireUpdate(ctx, target, outcome.title, outcome.newMsgId)
            }
        } catch (error) {
            this.logger?.warn('Solitaire custom join unavailable', error?.message || error?.name)
            await replyDirectoryText(ctx, this.i18n.t('solitaire.unknown'))
        }
    }

    private onBotAction(bot: Telegraf) {
        bot.action(/^wvt:[a-f0-9]{32}$/,voiceClickHandler({
            owner:async()=>(await this.configurationService.getConfig()).chatId,
            account:()=>this.currentVoiceAccount(),
            stored:(chat,id,thread)=>this.messageService.getByBotMsgId(chat,id,thread),
            binding:(chat,thread)=>this.bindGroupService.resolveTelegram(chat,thread),
            warn:reason=>this.logger.warn(`微信语音转文字：${reason}`),
        }))
        bot.action(/^dl:/, ctx => this.handleDirectoryCallback(ctx, ctx.match.input))
        bot.action(/^(?:us|of|ro):/, ctx => this.handleDirectoryCallback(ctx, ctx.match.input))
        bot.action(/^rp(?:o|s|c|x)?:/, async ctx => handleRedPacketCallback(ctx,ctx.match.input,(await this.configurationService.getConfig()).chatId,
            (chatId,threadId)=>this.bindGroupService.resolveTelegram(chatId,threadId)))
        bot.action(/^tf[os]:/, async ctx => handleTransferCallback(ctx,ctx.match.input,(await this.configurationService.getConfig()).chatId,
            (chatId,threadId)=>this.bindGroupService.resolveTelegram(chatId,threadId)))
        bot.action(/^sl:/, ctx => this.handleSolitaireJoin(ctx, ctx.match.input))
        bot.action(/^slc:/, ctx => this.handleSolitaireCustom(ctx, ctx.match.input))

        // 数字键盘点击
        bot.action(/num-(.+)/, ctx => {
            const match = ctx.match[1]
            if (match === '100') {
                this.phoneCode = this.phoneCode.substring(0, this.phoneCode.length - 1)
            } else {
                this.phoneCode = this.phoneCode + match
            }
            let inputCode
            if (match === '#') {
                inputCode = this.phoneCode.substring(0, this.phoneCode.length - 1)
            }else {
                inputCode = this.phoneCode
            }
            void deliverRichCard(ctx, {
                html: `<b>${FormatUtils.escapeHtml(this.i18n.t('auth.verification_code_2'))}</b>\n\n<code>${FormatUtils.escapeHtml(inputCode || '______')}</code>`,
                reply_markup: {
                    inline_keyboard: [
                        [
                            {text: '1', callback_data: 'num-1'},
                            {text: '2', callback_data: 'num-2'},
                            {text: '3', callback_data: 'num-3'},
                        ],
                        [
                            {text: '4', callback_data: 'num-4'},
                            {text: '5', callback_data: 'num-5'},
                            {text: '6', callback_data: 'num-6'},
                        ],
                        [
                            {text: '7', callback_data: 'num-7'},
                            {text: '8', callback_data: 'num-8'},
                            {text: '9', callback_data: 'num-9'},
                        ],
                        [
                            {text: '⌫ 删除', callback_data: 'num-100', style: 'danger'},
                            {text: '0', callback_data: 'num-0'},
                            {text: '✅ 提交', callback_data: 'num-#', style: 'primary'},
                        ]
                    ]
                }
            }, {edit: true}).catch(() => undefined)
            ctx.answerCbQuery().catch(() => undefined)
        })

        bot.action(/^af:/, async ctx => {
            const wxId = ctx.match.input.split(':')[1]
            const wxClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient
            const friend = wxClient.getCardByWxId(wxId)
            if (friend) {
                friend.v3 = friend.username
                TelegramBotClient.getSpyClient('wxClient').client.Friendship.add(friend, this.i18n.t('add.greeting'))
                await ctx.editMessageReplyMarkup({inline_keyboard: []}).catch(() => undefined)
                await ctx.answerCbQuery(`✅ ${this.i18n.t('add.request_sent')}`, {show_alert: true}).catch(() => undefined)
            } else {
                await ctx.answerCbQuery(`❌ ${this.i18n.t('add.no_user')}`, {show_alert: true}).catch(() => undefined)
            }
        })

        bot.action(/^message/, async ctx => {
            const bindGroup = await this.bindGroupService.resolveTelegram(ctx.chat.id, this.currentThread(ctx))
            if (bindGroup) {
                bindGroup.isReceive = !bindGroup.isReceive
                await this.bindGroupService.createOrUpdate(bindGroup)
                await BlacklistService?.getInstance?.()?.syncReceiveState({
                    wxId: bindGroup.wxId,
                    name: bindGroup.name,
                    alias: bindGroup.alias,
                    type: bindGroup.type,
                    isReceive: bindGroup.isReceive,
                    forumCategory: bindGroup.forumCategory,
                }).catch(() => undefined)
                const card = this.renderReceiveStatusCard(bindGroup.isReceive)
                await deliverRichCard(ctx, card, {edit: true})
            }
            ctx.answerCbQuery().catch(() => undefined)
        })

        bot.action(/^forward/, async ctx => {
            const bindGroup = await this.bindGroupService.resolveTelegram(ctx.chat.id, this.currentThread(ctx))
            if (bindGroup) {
                bindGroup.isForwardOthers = !bindGroup.isForwardOthers
                await this.bindGroupService.createOrUpdate(bindGroup)
                const card = this.renderForwardStatusCard(bindGroup.isForwardOthers)
                await deliverRichCard(ctx, card, {edit: true})
            }
            ctx.answerCbQuery().catch(() => undefined)
        })

        bot.action(/^fm:/, async ctx => {
            await this.handleForumCallback(ctx, ctx.match.input)
        })

        bot.action(/^orp:/, async ctx => {
            await this.getOrphanCommandHandler().handleCallback(ctx, ctx.match.input)
        })

        bot.action(/^bl:/, async ctx => {
            await this.getBlacklistCommandHandler().handleCallback(ctx, ctx.match.input)
        })

        bot.action(/^ob:/, async ctx => {
            await this.getOnboardingHandler().handleCallback(ctx, ctx.match.input)
        })

        bot.action(/^st:/, async ctx => {
            const booleanKey = ctx.match.input.split(':')[1]
            if (booleanKey === 'close') {
                await dismissRichCard(ctx)
                await ctx.answerCbQuery().catch(() => undefined)
                return
            }
            const config = await this.configurationService.getConfig()
            config[booleanKey] = !config[booleanKey]
            await this.configurationService.saveConfig(config)
            if (booleanKey === 'collapseConsecutiveSender' && !config.collapseConsecutiveSender) {
                this.senderStreak?.clear()
            }
            if (booleanKey === 'autoArchive' && config.autoArchive) {
                TelegramAutoArchiveService.triggerActiveSweep()
            }
            const card = await this.renderSettingsCard()
            await deliverRichCard(ctx, card, {edit: true}).catch(() => undefined)
            ctx.answerCbQuery().catch(() => undefined)
        })

        // 处理语言切换
        bot.action(/^lang:switch/, async ctx => {
            const config = await this.configurationService.getConfig()
            // 切换语言
            config.language = config.language === 'zh-CN' ? 'en-US' : 'zh-CN'
            // 保存设置
            await this.configurationService.saveConfig(config)
            // 设置i18n当前语言
            this.i18n.setLanguage(config.language)
            // 同时更新标题与按钮
            const card = await this.renderSettingsCard()
            await deliverRichCard(ctx, card, {edit: true})
            // 更新设置
            TgCommandHelper.setCommand(bot)
            // 发送语言已切换的提示
            ctx.answerCbQuery(this.i18n.t('settings.language_changed'))
        })

        bot.action(/^fr:/, async ctx => {
            const wxId = ctx.match.input.slice(3).trim()
            const wxClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient
            const friend = wxClient?.getFriendShipByWxId(wxId)
            const threadId = this.currentThread(ctx)
            const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
            if (!friend) {
                await ctx.reply(this.i18n.t('add.no_user'), replyOpts)
                await ctx.deleteMessage().catch(() => undefined)
                await ctx.answerCbQuery().catch(() => undefined)
                return
            }
            try {
                await friend.accept()
                await ctx.answerCbQuery('已通过好友请求').catch(() => undefined)
                const profile = await fetchFriendCardProfile(wxId, {
                    nickName: String(friend.fromName || ''),
                    avatarUrl: String(friend.bigHeadImgUrl || friend.smallHeadImgUrl || ''),
                })
                const cardHtml = formatNewFriendCardHtml(profile, '已通过好友验证，现在可以开始聊天了')
                const remarkCb = buildRemarkCallbackData(wxId)
                const replyMarkup = remarkCb
                    ? {inline_keyboard: [[{text: '✏️ 修改备注', callback_data: remarkCb, style: 'primary'}]]} as any
                    : undefined
                if (profile.avatarBuffer) {
                    await ctx.replyWithPhoto(
                        {source: profile.avatarBuffer, filename: 'friend-card.jpg'},
                        {
                            ...replyOpts,
                            caption: cardHtml,
                            parse_mode: 'HTML',
                            ...(replyMarkup ? {reply_markup: replyMarkup} : {}),
                        },
                    )
                } else {
                    await ctx.reply(cardHtml, {
                        ...replyOpts,
                        parse_mode: 'HTML',
                        ...(replyMarkup ? {reply_markup: replyMarkup} : {}),
                    })
                }
                await ctx.deleteMessage().catch(() => undefined)
                if (wxClient?.client?.Contact?.find) {
                    void wxClient.client.Contact.find({id: wxId}).catch(() => undefined)
                }
            } catch (e: any) {
                this.logger.error('通过好友请求失败:', safeErrorDetails(e))
                await ctx.answerCbQuery('通过好友请求失败').catch(() => undefined)
                await ctx.reply(`通过好友请求失败：${FormatUtils.escapeHtml(String(e?.message || e))}`, {
                    ...replyOpts,
                    parse_mode: 'HTML',
                })
            }
        })

        bot.action('pc:cancel', async ctx => {
            const ownerId = ctx.from?.id
            const cfg = await this.configurationService.getConfig()
            if (!ownerId || ownerId !== cfg.chatId) {
                await ctx.answerCbQuery('无权限', {show_alert: true}).catch(() => undefined)
                return
            }
            const key = this.followPromptKey(ctx)
            const threadId = this.currentThread(ctx)
            const hadRemark = Boolean(this.pendingRemarkPrompts?.delete(key))
            const hadNick = Boolean(this.pendingGroupNickPrompts?.delete(key))
            const hadGroup = Boolean(this.pendingGroupManagePrompts?.delete(key))
            const hadFollow = Boolean(this.pendingFollowPrompts?.delete(key))
            const hadSolitaire = Boolean(solitaireJoins.takePending(ownerId, ctx.chat?.id, threadId))
            const toast = hadRemark
                ? '已取消修改备注。'
                : hadNick
                    ? '已取消修改群内昵称。'
                    : hadFollow
                        ? '已取消扫码关注。'
                        : hadSolitaire
                            ? '已取消接龙输入。'
                            : hadGroup
                                ? '已取消群管理操作。'
                                : '已取消当前操作。'
            await ctx.deleteMessage().catch(async () => {
                await ctx.editMessageText(`<i>${FormatUtils.escapeHtml(toast)}</i>`, {parse_mode: 'HTML'}).catch(() => undefined)
            })
            await ctx.answerCbQuery(toast).catch(() => undefined)
        })

        bot.action(/^gm:(at|remark|name|announce|nick|invite|quit|quit_confirm|refresh|cancel)$/, async ctx => {
            await this.handleGroupPanelCallback(
                ctx,
                ctx.match[1] as 'at' | 'remark' | 'name' | 'announce' | 'nick' | 'invite' | 'quit' | 'quit_confirm' | 'refresh' | 'cancel',
            )
        })

        bot.action(/^ga:(t|p|go|c|df|dfc|dfx):([a-z0-9]+)(?::(\d+))?$/, async ctx => {
            await this.getGroupActionHandler().handleCallback(
                ctx,
                ctx.match[1],
                ctx.match[2],
                ctx.match[3],
                this.currentThread(ctx),
            )
        })

        bot.action(/^rmk:/, async ctx => {
            const wxId = ctx.match.input.slice(4).trim()
            const threadId = this.currentThread(ctx)
            const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
            if (!TelegramBotClient.getSpyClient('wxClient')?.hasLogin) {
                await ctx.answerCbQuery(this.i18n.t('login.please_login_wx')).catch(() => undefined)
                return
            }
            if (!isEditableFriendWxId(wxId)) {
                await ctx.answerCbQuery('仅支持修改普通微信好友的备注').catch(() => undefined)
                return
            }
            await ctx.answerCbQuery('请输入新备注').catch(() => undefined)
            const displayName = await this.resolveFriendDisplayName(wxId)
            await this.startRemarkPrompt(ctx, wxId, displayName, replyOpts)
        })

        bot.action(/^chr:/, async ctx => {
            try {
                const [, tgBotMsgId, nestedId] = ctx.match.input.split(':')
                const storedMessage = await this.messageService.getByBotMsgId(ctx.chat.id, Number(tgBotMsgId), this.currentThread(ctx))
                await this.replyNestedChatHistory(ctx, storedMessage, Number(tgBotMsgId), nestedId)
            } catch (e) {
                this.logger.error('展开嵌套聊天记录失败:', e)
                await ctx.answerCbQuery('展开失败')
            }
        })

        bot.action(/^chrw:/, async ctx => {
            try {
                const [, wxMsgId, nestedId] = ctx.match.input.split(':')
                const storedMessage = await this.messageService.getByWxMsgId(wxMsgId)
                const replyToMessageId = ctx.callbackQuery?.message?.['message_id']
                await this.replyNestedChatHistory(ctx, storedMessage, Number(replyToMessageId || storedMessage?.tgBotMsgId || 0), nestedId)
            } catch (e) {
                this.logger.error('展开嵌套聊天记录失败:', e)
                await ctx.answerCbQuery('展开失败')
            }
        })

        const activeChatHistoryDownloads = new Set<string>()
        const dispatchChatHistoryAttachment = async (ctx: Context, mode: 'wx' | 'bot', id: string, nestedId: string, attachmentId: string) => {
            const key = `${ctx.chat.id}:${mode}:${id}:${nestedId}:${attachmentId}`
            if (activeChatHistoryDownloads.has(key)) {
                await ctx.answerCbQuery('附件正在下载中，请稍候').catch(() => undefined)
                return
            }
            activeChatHistoryDownloads.add(key)
            await ctx.answerCbQuery('开始下载').catch(() => undefined)
            const task = this.handleChatHistoryAttachmentAction(ctx, mode, id, nestedId, attachmentId)
                .catch(e => {
                    this.logger.error('下载聊天记录附件失败:', safeErrorDetails(e))
                })
                .finally(() => {
                    activeChatHistoryDownloads.delete(key)
                })
            this.pendingMediaDownloadTasks ??= new Set()
            this.pendingMediaDownloadTasks.add(task)
            void task.finally(() => this.pendingMediaDownloadTasks?.delete(task))
        }

        bot.action(/^chrfw:/, async ctx => {
            const [, wxMsgId, nestedId, attachmentId] = ctx.match.input.split(':')
            await dispatchChatHistoryAttachment(ctx, 'wx', wxMsgId, nestedId, attachmentId)
        })

        bot.action(/^chrf:/, async ctx => {
            const [, tgBotMsgId, nestedId, attachmentId] = ctx.match.input.split(':')
            await dispatchChatHistoryAttachment(ctx, 'bot', tgBotMsgId, nestedId, attachmentId)
        })

        const activeChannelsResolves = new Set<string>()
        bot.action(/^wch:/, async ctx => {
            const wxMsgId = ctx.match.input.split(':')[1]
            const key = `${ctx.chat.id}:${wxMsgId}`
            if (activeChannelsResolves.has(key)) {
                await ctx.answerCbQuery('视频号正在解析中，请稍候').catch(() => undefined)
                return
            }
            activeChannelsResolves.add(key)
            await ctx.answerCbQuery('开始解析视频号').catch(() => undefined)
            const task = this.handleWechatChannelsResolveAction(ctx, wxMsgId)
                .catch(e => {
                    this.logger.error(`解析视频号失败: wxMsgId=${wxMsgId}`, safeErrorDetails(e))
                })
                .finally(() => {
                    activeChannelsResolves.delete(key)
                })
            this.pendingMediaDownloadTasks ??= new Set()
            this.pendingMediaDownloadTasks.add(task)
            void task.finally(() => this.pendingMediaDownloadTasks?.delete(task))
        })

        const activeMediaRetries = new Set<string>()
        bot.action(/^(?:wfd|wmr):/, async ctx => {
            const fileCard = ctx.match.input.startsWith('wfd:')
            const wxMsgId = ctx.match.input.split(':')[1]
            const key = `${ctx.chat.id}:${wxMsgId}`
            if(activeMediaRetries.has(key)){await ctx.answerCbQuery('文件正在下载中，请稍候');return}
            activeMediaRetries.add(key)
            try {
                await ctx.answerCbQuery(fileCard ? '开始下载文件' : '开始重试下载')
            } catch { /* Ignore expired callback queries */ }
            // Detach long-running download/upload from Telegraf's 90s handler timeout
            // so getUpdates never stalls or restarts the bot during large file transfers.
            const task = this.retryWechatMediaDownload(ctx, wxMsgId, fileCard)
                .catch(e => {
                    this.logger.error(`重试微信媒体下载失败: wxMsgId=${wxMsgId}`, safeErrorDetails(e))
                })
                .finally(() => {
                    activeMediaRetries.delete(key)
                })
            this.pendingMediaDownloadTasks ??= new Set()
            this.pendingMediaDownloadTasks.add(task)
            void task.finally(() => this.pendingMediaDownloadTasks?.delete(task))
        })

        bot.action(/^wof:/, async ctx => {
            const ticketId = ctx.match.input.slice(4)
            await this.handleFollowOfficialConfirm(ctx, ticketId)
        })

        bot.action(/^wofc:/, async ctx => {
            const ticketId = ctx.match.input.slice(5)
            await this.handleFollowOfficialCancel(ctx, ticketId)
        })

        bot.action(/^atm:/, async ctx => {
            const [, ticketId, idxStr] = ctx.match.input.split(':')
            await this.handleAtPickerToggle(ctx, ticketId, Number(idxStr))
        })

        bot.action(/^atp:/, async ctx => {
            const [, ticketId, pageStr] = ctx.match.input.split(':')
            await this.handleAtPickerPage(ctx, ticketId, Number(pageStr))
        })

        bot.action(/^ata:/, async ctx => {
            await this.handleAtPickerSelectAll(ctx, ctx.match.input.slice(4))
        })

        bot.action(/^atg:/, async ctx => {
            await this.handleAtPickerConfirm(ctx, ctx.match.input.slice(4))
        })

        bot.action(/^atx:/, async ctx => {
            await this.handleAtCancel(ctx, ctx.match.input.slice(4))
        })

        bot.action(/^atd:/, async ctx => {
            const [, ticketId, idxStr] = ctx.match.input.split(':')
            await this.handleAtDisambiguatePick(ctx, ticketId, Number(idxStr))
        })

        bot.action(/^atr:/, async ctx => {
            await this.handleAtDisambiguateRaw(ctx, ctx.match.input.slice(4))
        })
    }

    private pendingOfficialFollows?: Map<string, {
        chatId: number
        threadId?: number
        resolved: ResolvedOfficialAccount
        expiresAt: number
    }>

    private pendingFollowPrompts?: Map<string, number>

    private pendingRemarkPrompts?: Map<string, {
        wxId: string
        displayName: string
        expiresAt: number
    }>

    private pendingGroupNickPrompts?: Map<string, {
        chatRoomId: string
        groupName: string
        expiresAt: number
    }>

    private groupActionHandler?: TelegramGroupActionHandler

    private getGroupActionHandler(): TelegramGroupActionHandler {
        return this.groupActionHandler ??= new TelegramGroupActionHandler({
            isWechatLoggedIn: () => Boolean(TelegramBotClient.getSpyClient('wxClient')?.hasLogin),
            getSelfWxId: () => String((TelegramBotClient.getSpyClient('wxClient') as WeChatClient | undefined)?.wxInfo?.wxid || '').trim(),
            listInvitableFriends: async (excludeWxIds = new Set<string>()) => {
                const contacts = await WxContactRepository.getInstance().getAll().catch(() => [])
                const seen = new Set<string>()
                const result: Array<{wxId: string; name: string; searchText: string}> = []
                for (const c of contacts) {
                    const wxId = String(c?.userName || '').trim()
                    if (!wxId || seen.has(wxId) || excludeWxIds.has(wxId)) continue
                    if (!isInvitableMemberWxId(wxId)) continue
                    const verifyFlag = Number((c as any)?.verifyFlag || 0)
                    if ((verifyFlag & 8) !== 0) continue
                    seen.add(wxId)
                    const name = String(c?.remark || c?.nickName || c?.alias || wxId).trim()
                    result.push({
                        wxId,
                        name,
                        searchText: `${name} ${c?.nickName || ''} ${c?.remark || ''} ${c?.alias || ''} ${wxId}`.toLowerCase(),
                    })
                }
                result.sort((a, b) => a.name.localeCompare(b.name, 'zh-Hans-CN'))
                return result
            },
            onGroupCreated: async (roomWxId: string) => {
                await syncSingleWechatRoom(roomWxId).catch(() => undefined)
                try {messageEvents.publish({type: 'contacts'})} catch { /* ignore */ }
            },
            onMembersInvited: async (roomWxId: string) => {
                await syncSingleWechatRoom(roomWxId).catch(() => undefined)
                await this.getDirectoryMembers().members(roomWxId, true).catch(() => undefined)
                try {messageEvents.publish({type: 'contacts'})} catch { /* ignore */ }
            },
            onFriendDeleted: async (wxId: string) => {
                await WxContactRepository.getInstance().deleteByUserName(wxId).catch(() => undefined)
                const binding = await this.bindGroupService.getBindingByWxId(wxId).catch(() => undefined)
                if (binding) {
                    await this.bindGroupService.removeByChatIdOrWxId(binding.chatId, wxId).catch(() => undefined)
                }
                try {messageEvents.publish({type: 'contacts'})} catch { /* ignore */ }
            },
        })
    }

    private pendingGroupManagePrompts?: Map<string, {
        kind: 'group_remark' | 'group_name' | 'group_announce' | 'group_nick'
        roomWxId: string
        panelMessageId?: number
        expiresAt: number
    }>

    private syncAllInProgress = false

    private pendingAtPickers?: Map<string, {
        chatId: number
        threadId?: number
        wxId: string
        bindGroupId?: number
        query: string
        members: GroupMember[]
        selected: Set<string>
        page: number
        expiresAt: number
    }>

    private pendingAtDisambiguations?: Map<string, {
        chatId: number
        threadId?: number
        wxId: string
        sourceMessageId: number
        token: string
        spanStart: number
        spanEnd: number
        candidates: GroupMember[]
        members: GroupMember[]
        originalText: string
        forced: ForcedMentionMatch[]
        expiresAt: number
    }>

    private pendingAtPrompts?: Map<string, {
        chatId: number
        threadId?: number
        wxId: string
        members: GroupMember[]
        selectedWxIds: string[]
        all: boolean
        displayLabels: string[]
        panelMessageId?: number
        panelRef?: CardMessageRef
        ticketId?: string
        expiresAt: number
    }>

    private pendingMediaDownloadTasks?: Set<Promise<void>>

    async waitForPendingMediaDownloads(): Promise<void> {
        while (this.pendingMediaDownloadTasks?.size) {
            await Promise.all([...this.pendingMediaDownloadTasks])
        }
    }

    private emojiHistory?:TelegramIngressEmojiHistory

    private async restoreIncomingEmoji(text:string,entities:TelegramTextEntity[]|undefined,ctx:{
        botInfo?:{id:number}; chat?:{id:number}; from?:{id:number}; message?:{message_id:number;has_protected_content?:boolean}
    }):Promise<string> {
        const incoming = inspectTelegramTextForWechat(text,entities)
        if(!incoming.custom && !hasWechatPackFallback(text))return incoming.text
        let restored = incoming,history = 'not-needed'
        // Do not manufacture entities from ordinary Unicode. Recover metadata
        // from only this already-authorized message if Bot API provided none.
        if(!incoming.custom && !ctx.message?.has_protected_content){
            history = 'unavailable'
            const mt = TelegramBotClient.getSpyClient('botMTPClient')
            if(mt?.hasLogin && mt.client?.connected && ctx.botInfo?.id && ctx.from?.id && ctx.chat?.id && ctx.message?.message_id){
                this.emojiHistory ||= new TelegramIngressEmojiHistory()
                const result = await this.emojiHistory.lookup(mt.client,{botId:ctx.botInfo.id,chatId:ctx.chat.id,senderId:ctx.from.id,messageId:ctx.message.message_id,text})
                history = result.status
                if('entities' in result && result.entities?.length)restored = inspectTelegramTextForWechat(text,result.entities)
            }
        }
        this.logger.debug(`Telegram → 微信表情: botApi=${incoming.custom}, custom=${restored.custom}, known=${restored.known}, restored=${restored.restored}, history=${history}`)
        return restored.text
    }

    private stickerConverterQueue?: StickerConverterQueue

    private getStickerConverterQueue(): StickerConverterQueue {
        return this.stickerConverterQueue ??= new StickerConverterQueue(2)
    }

    private resolveTelegramForwardSender(ctx: Context): string {
        const fromId = ctx.from?.id
        if (!fromId || (this.chatId && fromId === this.chatId)) {
            return '{me}'
        }
        return [ctx.from?.first_name, ctx.from?.last_name].filter(Boolean).join(' ').trim()
            || ctx.from?.username
            || '{me}'
    }

    onMessage(bot: Telegraf) {
        bot.on(message('text'), async ctx => {
            // 识别文本类型
            const rawText = ctx.message.text
            if (typeof TelegramBlacklistCommandHandler === 'function' && await this.getBlacklistCommandHandler().consumePendingText(ctx, rawText)) {
                return
            }
            if (await this.consumePendingGroupManagePrompt(ctx, rawText)) {
                return
            }
            if (await this.consumePendingAtPrompt(ctx, rawText)) {
                return
            }
            if (await this.consumePendingRemarkPrompt(ctx, rawText)) {
                return
            }
            if (await this.consumePendingGroupNickPrompt(ctx, rawText)) {
                return
            }
            if (await this.consumePendingFollowPrompt(ctx, {text: rawText})) {
                return
            }
            // 处理完毕
            const messageId = ctx.message.message_id
            const chatId = ctx.chat.id
            const exist = await this.bindGroupService.resolveTelegram(chatId, this.currentThread(ctx))
            // 处理等待用户输入的指令
            if (await this.dealWithCommand(ctx, rawText)) {
                return
            }
            if (!exist) {
                // 未绑定消息直接返回
                return
            }
            // 其他 bot 的命令会进来，不处理
            if (rawText.startsWith('/')) {
                return
            }
            const entities = 'entities' in ctx.message && Array.isArray(ctx.message.entities) ? ctx.message.entities : undefined
            const text = await this.restoreIncomingEmoji(rawText,entities,ctx)
            const threadId = this.currentThread(ctx)
            const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
            const telegramSenderName = this.resolveTelegramForwardSender(ctx)
            const message: BaseMessage = {
                id: messageId + '',
                senderId: '',
                wxId: '',
                sender: telegramSenderName,
                chatId: chatId,
                threadId,
                conversationWxId: exist.wxId,
                content: text,
                type: 0
            }
            message.param = await this.ingressReply(ctx)

            if (isMentionableWechatGroup(exist)) {
                const wxClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient
                const selfWxId = wxClient?.wxInfo?.wxid || ''
                const replyToId = Number(getRealReplyToMessage(ctx.message)?.message_id || 0)
                const replyMention = replyToId > 0 ? extractReplyMentionBody(text) : {isReplyMention: false, body: ''}
                if (replyMention.isReplyMention) {
                    const storedReply = await this.messageService.getByBotMsgId(chatId, replyToId, threadId)
                    const targetWxId = String(storedReply?.wxSenderId || '').trim()
                    if (!targetWxId || targetWxId.endsWith('@chatroom')) {
                        await ctx.reply('未找到被回复消息对应的微信群成员，请改用 @昵称 或 /at 选人。', replyOpts)
                        return
                    }
                    if (selfWxId && targetWxId === selfWxId) {
                        await ctx.reply('这条消息是你自己发的，无法 @ 自己。', replyOpts)
                        return
                    }
                    const members = await this.getDirectoryMembers().members(exist.wxId).catch(() => [] as GroupMember[])
                    const matched = members.find(m => m.wxId === targetWxId)
                    const fallbackName = String(storedReply?.sender || '').replace(/<[^>]*>/g, '').replace(/[：:]\s*$/, '').trim()
                    const displayName = matched?.name || fallbackName || targetWxId
                    message.content = replyMention.body ? `@${displayName}\u2005${replyMention.body}` : `@${displayName}\u2005`
                    message.param = {at: targetWxId, mentionReactionMessageId: messageId}
                    TelegramBotClient.getSpyClient('wxClient').sendMessage(message)
                    return
                }
                if (text.includes('@')) {
                    const members = await this.getDirectoryMembers().members(exist.wxId).catch(() => [] as GroupMember[])
                    const resolved = resolveDirectGroupMentions(text, members, selfWxId)
                    if (resolved.status === 'resolved') {
                        message.content = resolved.text
                        message.param = {
                            ...(message.param || {}),
                            at: resolved.at,
                            mentionReactionMessageId: messageId,
                        }
                    } else if (resolved.status === 'ambiguous') {
                        await this.openAtDisambiguation(ctx, exist.wxId, messageId, members, resolved)
                        return
                    }
                }
            }
            // 发送消息到微信
            if (!message.threadId) TelegramAutoArchiveService.notifyChatActivity?.(chatId)
            TelegramBotClient.getSpyClient('wxClient').sendMessage(message)
        })
        bot.on([message('venue'),message('location')], async ctx => {
            const chatId = ctx.chat.id, threadId = this.currentThread(ctx)
            const binding = await this.bindGroupService.resolveTelegram(chatId, threadId)
            if(!binding)return
            if (!threadId) TelegramAutoArchiveService.notifyChatActivity?.(chatId)
            const venue = 'venue' in ctx.message ? ctx.message.venue : undefined
            const point = venue?.location ?? ('location' in ctx.message ? ctx.message.location : undefined)
            if(!point)return
            const fields = telegramLocationFields(point.latitude, point.longitude, venue?.title, venue?.address)
            if(!fields)return
            await TelegramBotClient.getSpyClient('wxClient').sendMessage({
                id: String(ctx.message.message_id), chatId, threadId, conversationWxId: binding.wxId,
                senderId: '', wxId: '', sender: '{me}', ...fields,
            })
        })

        bot.on(message('voice'), ctx =>
            this.handleFileMessage.call(this, ctx, 'voice'))

        bot.on(message('audio'), ctx =>
            this.handleFileMessage.call(this, ctx, 'audio'))

        bot.on(message('video'), ctx =>
            this.handleFileMessage.call(this, ctx, 'video'))

        bot.on(message('document'), async ctx => {
            const doc = (ctx.message as any)?.document
            const caption = String((ctx.message as any)?.caption || '').trim()
            if (doc?.mime_type?.startsWith('image/')) {
                if (/^\/follow(?:@[a-zA-Z0-9_]+)?(?:\s+|$)/.test(caption)) {
                    await this.handleFollowOfficialCommand(ctx, caption.replace(/^\/follow(?:@[a-zA-Z0-9_]+)?\s*/, '').trim(), undefined, doc)
                    return
                }
                if (await this.consumePendingFollowPrompt(ctx, {document: doc})) {
                    return
                }
            }
            return this.handleFileMessage.call(this, ctx, 'document')
        })

        bot.on(message('photo'), async ctx => {
            const caption = String((ctx.message as any)?.caption || '').trim()
            if (/^\/follow(?:@[a-zA-Z0-9_]+)?(?:\s+|$)/.test(caption)) {
                const rest = caption.replace(/^\/follow(?:@[a-zA-Z0-9_]+)?\s*/, '').trim()
                await this.handleFollowOfficialCommand(ctx, rest, (ctx.message as any).photo)
                return
            }
            if (await this.consumePendingFollowPrompt(ctx, {photos: (ctx.message as any).photo})) {
                return
            }
            return this.handleFileMessage.call(this, ctx, 'photo')
        })

        bot.on(message('sticker'), async ctx => {
            if (!TelegramBotClient.getSpyClient('wxClient').hasReady || !TelegramBotClient.getSpyClient('wxClient').hasLogin) {
                ctx.reply(this.i18n.t('login.please_login_wx'))
                return
            }
            const chatId = ctx.chat.id
            const threadId = this.currentThread(ctx)
            const exist = await this.bindGroupService.resolveTelegram(chatId, threadId)
            if (!exist) {
                // 未绑定消息直接返回
                return
            }
            const sticker = ctx.message.sticker
            const fileId = sticker.file_id
            const uniqueId = sticker.file_unique_id || fileId
            const startedAt = Date.now()

            void (async () => {
                try {
                    const {gifPath, buffer, cached} = await this.getStickerConverterQueue().resolveGifBuffer({
                        uniqueId,
                        cacheDir: 'save-files',
                        downloadAndConvert: async targetGifPath => {
                            const fileLink = await ctx.telegram.getFileLink(fileId)
                            const href = fileLink.href || fileLink.toString()
                            const urlExt = path.extname(href.split('?')[0]).toLowerCase()
                            const ext = ['.tgs', '.webm', '.webp', '.gif'].includes(urlExt)
                                ? urlExt
                                : sticker.is_animated ? '.tgs' : sticker.is_video ? '.webm' : '.webp'
                            const tmpInput = path.join('save-files', `${sanitizeStickerUniqueId(uniqueId)}.${process.pid}.${Date.now()}${ext}`)
                            try {
                                await FileUtils.downloadWithProxy(fileLink.toString(), tmpInput)
                                const converter = new ConverterHelper()
                                if (ext === '.tgs') {
                                    await converter.tgsToGif(tmpInput, targetGifPath, {width: 240, height: 240})
                                } else if (ext === '.webm') {
                                    await converter.webmToGif(tmpInput, targetGifPath)
                                } else if (ext === '.webp') {
                                    await converter.webpToGif(tmpInput, targetGifPath)
                                } else {
                                    await fs.promises.rename(tmpInput, targetGifPath)
                                }
                            } finally {
                                await fs.promises.unlink(tmpInput).catch(() => undefined)
                            }
                        },
                    })

                    this.logger.debug(`贴纸就绪: uniqueId=${uniqueId}, cached=${cached}, bytes=${buffer.length}, ms=${Date.now() - startedAt}`)
                    const fileName = path.basename(gifPath)
                    const telegramSenderName = this.resolveTelegramForwardSender(ctx)
                    const baseMessage: BaseMessage = {
                        id: ctx.message.message_id + '',
                        senderId: '',
                        wxId: '',
                        sender: telegramSenderName,
                        chatId,
                        threadId,
                        conversationWxId: exist.wxId,
                        param: await this.ingressReply(ctx),
                        content: fileName,
                        type: 1,
                        file: {
                            fileName,
                            file: buffer,
                        },
                    }
                    TelegramBotClient.getSpyClient('wxClient').sendMessage(baseMessage)
                } catch (e) {
                    this.logger.error('贴纸转换或发送失败:', safeErrorDetails(e))
                    await ctx.reply(this.i18n.t('send.sticker_convert_failed'), {
                        ...(threadId ? {message_thread_id: threadId} : {}),
                        reply_parameters: {
                            message_id: ctx.message.message_id,
                        },
                    }).catch(() => undefined)
                }
            })()
        })
    }

    private async sendGif(saveFile: string, gifFile: string, ctx: any,
                          lottie_config?: {
                              width: number,
                              height: number
                          }) {
        try {
            if (!fs.existsSync(gifFile)) {
                if (saveFile.endsWith('.tgs')) {
                    await new ConverterHelper().tgsToGif(saveFile, gifFile, lottie_config)
                } else if (saveFile.endsWith('.webm')) {
                    await new ConverterHelper().webmToGif(saveFile, gifFile)
                } else if (saveFile.endsWith('.webp')) {
                    await new ConverterHelper().webpToGif(saveFile, gifFile)
                }
            }
            if (!fs.existsSync(gifFile)) {
                await ctx.reply(this.i18n.t('send.sticker_convert_failed'), {
                    reply_parameters: {
                        message_id: ctx.message.message_id
                    }
                })
                return
            }
            const messageId = ctx.message.message_id
            const chatId = ctx.chat.id
            const exist = await this.bindGroupService.resolveTelegram(chatId, this.currentThread(ctx))
            if (!exist) return
            const buffer = fs.promises?.readFile
                ? await fs.promises.readFile(gifFile)
                : fs.readFileSync(gifFile)
            const fileName = path.basename(gifFile)
            const telegramSenderName = this.resolveTelegramForwardSender(ctx)
            const baseMessage: BaseMessage = {
                id: messageId + '',
                senderId: '',
                wxId: '',
                sender: telegramSenderName,
                chatId,
                threadId: this.currentThread(ctx),
                conversationWxId: exist.wxId,
                param: await this.ingressReply(ctx),
                content: fileName,
                type: 1,
                file: {
                    fileName,
                    file: Buffer.from(buffer),
                },
            }
            TelegramBotClient.getSpyClient('wxClient').sendMessage(baseMessage)
        } catch (e) {
            this.logger.error('贴纸转换或发送失败:', safeErrorDetails(e))
            await ctx.reply(this.i18n.t('send.failed'), {
                reply_parameters: {
                    message_id: ctx.message.message_id
                }
            })
        }
    }

    private async handleFileMessage(ctx: any, fileType: string | 'audio' | 'video' | 'document' | 'photo' | 'voice') {
        if (!TelegramBotClient.getSpyClient('wxClient').hasReady || !TelegramBotClient.getSpyClient('wxClient').hasLogin) {
            ctx.reply(this.i18n.t('login.please_login_wx'))
            return
        }
        const messageId = ctx.message.message_id
        const chatId = ctx.chat.id
        const exist = await this.bindGroupService.resolveTelegram(chatId, this.currentThread(ctx))
        if (!exist) {
            // 未绑定消息直接返回
            return
        }
        if (!this.currentThread(ctx)) TelegramAutoArchiveService.notifyChatActivity?.(chatId)
        const telegramSenderName = this.resolveTelegramForwardSender(ctx)
        const baseMessage: BaseMessage = {
            id: messageId + '',
            senderId: '',
            wxId: '',
            sender: telegramSenderName,
            chatId: chatId,
            threadId: this.currentThread(ctx),
            conversationWxId: exist.wxId,
            param: await this.ingressReply(ctx),
            content: '',
            type: 1
        }
        if (ctx.message[fileType]) {
            let fileId = ctx.message[fileType].file_id
            let fileSize = ctx.message[fileType].file_size
            let fileName = ctx.message[fileType].file_name || ''
            const duration = ctx.message[fileType].duration
            if (!fileName && fileType === 'photo') {
                fileName = new Date().getTime() + '.png'
            }
            if (!fileName && fileType === 'video') {
                fileName = new Date().getTime() + '.mp4'
            }
            if (!fileId) {
                fileId = ctx.message[fileType][ctx.message[fileType].length - 1].file_id
                fileSize = ctx.message[fileType][ctx.message[fileType].length - 1].file_size
            }
            if (fileSize && fileSize > TELEGRAM_BOT_API_DOWNLOAD_LIMIT) {
                const bot = TelegramBotClient.getSpyClient('botClient').client as Telegraf
                const threadId = this.currentThread(ctx)
                if (fileSize > WECHAT_LARGE_FILE_MAX_BYTES) {
                    this.logger.warn(`Telegram 文件超过微信发送上限 (1GB)，跳过下载: messageId=${ctx.message.message_id}, fileName=${fileName}, fileSize=${this.formatBytes(fileSize)}`)
                    await this.sendTelegramRequest(ctx.chat.id, () => bot.telegram.sendMessage(
                        ctx.chat.id,
                        `文件超过微信 1GB 发送上限，无法发送到微信\n${fileName}`,
                        {
                            message_thread_id: threadId,
                            reply_parameters: {message_id: ctx.message.message_id}
                        }
                    )).catch(() => undefined)
                    return
                }
                // 配置了大文件发送则流式下载落盘并流式转发到微信
                const cachePath = this.getTelegramLargeFileCachePath(ctx.chat.id, ctx.message.message_id, fileName)
                this.logger.info(`收到 Telegram 大文件，开始流式下载: messageId=${ctx.message.message_id}, chatId=${ctx.chat.id}, fileName=${fileName}, fileSize=${this.formatBytes(fileSize)}, cachePath=${cachePath}`)
                const progress = new TransferProgressTracker({
                    chatId: ctx.chat.id,
                    sendMessage: async text => {
                        const sent = await this.sendTelegramRequest(ctx.chat.id, () => bot.telegram.sendMessage(ctx.chat.id, text, {
                            message_thread_id: threadId,
                            reply_parameters: {message_id: ctx.message.message_id}
                        }))
                        return sent?.message_id
                    },
                    editMessage: async (msgId, text) => {
                        await this.sendTelegramRequest(ctx.chat.id, () => bot.telegram.editMessageText(ctx.chat.id, msgId, undefined, text))
                    },
                    deleteMessage: async msgId => {
                        await this.sendTelegramRequest(ctx.chat.id, () => bot.telegram.deleteMessage(ctx.chat.id, msgId))
                    },
                    onError: (stage, error) => {
                        this.logger.warn(`大文件进度消息 ${stage} 失败: messageId=${ctx.message.message_id}, fileName=${fileName}, error=${(error as any)?.message || error}`)
                    }
                })
                const downloadPromise = this.statTelegramLargeFileCache(cachePath, fileSize).then(cachedSize => {
                    if (cachedSize) return {filePath: cachePath, size: cachedSize}
                    return FileUtils.getInstance().downloadLargeFileToPath(
                        ctx.message.message_id,
                        ctx.chat.id,
                        cachePath,
                        p => {
                            progress.update('tg-download', p.percent, buildTransferProgressText({
                                stageLabel: '正在从 Telegram 下载…',
                                percent: p.percent,
                                transferredBytes: p.downloaded,
                                totalBytes: p.total || fileSize,
                                fileName,
                            }))
                        },
                        {beforePart: () => this.waitForForegroundTelegramIdle()}
                    ).then(async downloaded => {
                        if (downloaded) {
                            await this.pruneTelegramLargeFileCache(path.dirname(cachePath), path.basename(cachePath))
                        }
                        return downloaded
                    })
                })
                downloadPromise.then(downloaded => {
                    if (downloaded && downloaded.size > 0) {
                        this.logger.info(`Telegram 大文件流式下载完成，准备发送到微信: messageId=${ctx.message.message_id}, fileName=${fileName}, size=${this.formatBytes(downloaded.size)}, path=${downloaded.filePath}`)
                        progress.update('wx-upload', 0, buildTransferProgressText({
                            stageLabel: '正在发送到微信…',
                            percent: 0,
                            transferredBytes: 0,
                            totalBytes: downloaded.size,
                            fileName,
                        }))
                        baseMessage.content = fileName
                        baseMessage.file = {
                            fileName: fileName,
                            file: Buffer.alloc(0),
                            filePath: downloaded.filePath,
                            fileSize: downloaded.size,
                            onUploadProgress: (uploaded, total) => {
                                const effectiveTotal = total || downloaded.size
                                const pct = effectiveTotal > 0 ? Math.min(95, Math.round((uploaded / effectiveTotal) * 85)) : 0
                                progress.update('wx-upload', pct, buildTransferProgressText({
                                    stageLabel: uploaded >= effectiveTotal ? '正在提交微信服务器…' : '正在发送到微信…',
                                    percent: pct,
                                    transferredBytes: uploaded,
                                    totalBytes: effectiveTotal,
                                    fileName,
                                }))
                            },
                        }
                        TelegramBotClient.getSpyClient('wxClient').sendMessage(baseMessage)
                            .then(async success => {
                                this.logger.info(`Telegram 大文件已提交微信发送: messageId=${ctx.message.message_id}, fileName=${fileName}`)
                                if (success === false) {
                                    await progress.finishFailure(`发送到微信失败，已保留缓存，可重新发送避免重复下载\n${fileName}`)
                                } else {
                                    void this.deleteTelegramLargeFileCache(cachePath)
                                    await progress.finishSuccess()
                                }
                            })
                            .catch(async err => {
                                this.logger.error(`Telegram 大文件提交微信发送失败: messageId=${ctx.message.message_id}, fileName=${fileName}`, err)
                                await progress.finishFailure(`发送到微信失败，已保留缓存，可重新发送避免重复下载\n${fileName}\n${err?.message || err}`)
                            })
                    } else {
                        this.logger.warn(`Telegram 大文件下载返回空内容: messageId=${ctx.message.message_id}, fileName=${fileName}`)
                        void progress.finishFailure(`下载失败\n${fileName}`)
                    }
                }).catch(err => {
                    this.logger.error(`Telegram 大文件下载失败: messageId=${ctx.message.message_id}, fileName=${fileName}`, err)
                    this.logError('use telegram api download file error: ' + err)
                    void progress.finishFailure(`下载失败\n${fileName}`)
                })
                return
            }
            // eslint-disable-next-line @typescript-eslint/ban-ts-comment
            // @ts-ignore
            ctx.telegram.getFileLink(fileId).then(async fileLink => {
                FileUtils.downloadBufferWithProxy(fileLink.toString()).then(async buffer => {
                    // 如果图片大小小于100k,则添加元数据使其大小达到100k,否则会被微信压缩质量
                    if (fileSize && fileSize < 100 * 1024 && (fileType === 'photo' || (fileName.endsWith('jpg') || fileName.endsWith('jpeg') || fileName.endsWith('png')))) {
                        baseMessage.content = fileName
                        // 构造包含无用信息的 EXIF 元数据
                        const exifData = {
                            IFD0: {
                                // 添加一个长字符串作为无用信息
                                ImageDescription: '0'.repeat(110_000 - Buffer.byteLength(buffer))
                            }
                        }

                        // 保存带有新元数据的图片
                        sharp(buffer)
                            .toFormat('png')
                            .withMetadata({exif: exifData})
                            .toBuffer()
                            .then(buff => {
                                baseMessage.file = {
                                    fileName: fileName,
                                    file: buff,
                                }
                                TelegramBotClient.getSpyClient('wxClient').sendMessage(baseMessage)
                            }).catch(() => {
                            ctx.reply(this.i18n.t('send.failed'), {
                                reply_parameters: {
                                    message_id: ctx.message.message_id
                                }
                            })
                        })
                        return
                    }
                    if (fileType === 'voice') {
                        const nameTemp = `语音-${new Date().getTime()}`
                        fileName = `${nameTemp}.mp3`
                        const fb = FileBox.fromBuffer(buffer)
                        await fb.toFile(`save-files/${nameTemp}.ogg`)
                        buffer = await new ConverterHelper().oggToMp3(`save-files/${nameTemp}.ogg`, `save-files/${nameTemp}.mp3`)
                    }
                    baseMessage.content = fileName
                    baseMessage.file = {
                        fileName: fileName,
                        file: buffer,
                        duration: duration
                    }
                    TelegramBotClient.getSpyClient('wxClient').sendMessage(baseMessage)
                }).catch(() => ctx.reply(this.i18n.t('send.failed'), {
                    reply_parameters: {
                        message_id: ctx.message.message_id
                    }
                }))
            }).catch(() => {
                ctx.reply(this.i18n.t('send.failed'), {
                    reply_parameters: {
                        message_id: ctx.message.message_id
                    }
                })
            })
        }
        // 带有文本的消息单独发送文本
        if (ctx.text || ctx.message.caption) {
            const caption = ctx.message.caption
            const text = await this.restoreIncomingEmoji(caption || ctx.text,caption ? ctx.message.caption_entities : ctx.message.entities,ctx)
            const textMessage: BaseMessage = {
                id: messageId + '',
                senderId: '',
                wxId: '',
                sender: telegramSenderName,
                chatId: chatId,
                threadId: this.currentThread(ctx),
                conversationWxId: exist.wxId,
                param: baseMessage.param,
                content: text,
                type: 0
            }
            TelegramBotClient.getSpyClient('wxClient').sendMessage(textMessage)
        }
    }

    private async getContactList(official: boolean, query = '') {
        const repository = WxContactRepository.getInstance()
        const contacts = query
            ? await repository.getByNickNameOrRemark(query)
            : await repository.getAll()
        const classified = await WechatAccountClassificationService.getInstance().classifyContacts(contacts || [])
        return {contacts: official ? classified.official : classified.contacts, unknown: classified.unknown.length}
    }

    private directoryPager?: DirectoryPager
    private directoryCallbacks?: Map<string, Promise<void>>
    private directoryDetailCompat?: Map<string, boolean>
    private directoryPendingCallbacks?: Map<string, Promise<void>>
    private directoryMembers?: ReturnType<typeof createGroupMentionService>
    private groupMemberNames?: ReturnType<typeof createGroupMemberNameResolver>

    private getDirectoryMembers() {
        return this.directoryMembers ??= createGroupMentionService(() => {
            const client = TelegramBotClient.getSpyClient('wxClient') as WeChatClient
            return client?.hasLogin ? client.wxInfo?.wxid || '' : ''
        })
    }

    private getDirectoryPager(): DirectoryPager {
        return this.directoryPager ??= new DirectoryPager()
    }

    private directoryScope(ctx: Context): DirectoryScope {
        const wxClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient
        const account = wxClient?.wxInfo
        const threadId = this.currentThread(ctx)
        return {
            chatId: ctx.chat?.id,
            userId: ctx.from?.id,
            threadId: threadId && threadId > 1 ? threadId : undefined,
            accountId: account?.wxid || account?.['id']
        }
    }

    private async handleDirectoryCallback(ctx: Context, callback: string): Promise<void> {
        // Acknowledge before repositories or the per-message queue can block.
        const acknowledgement = answerDirectoryCallback(ctx)
        const scope = this.directoryScope(ctx)
        if (!Number.isSafeInteger(scope.chatId) || !Number.isSafeInteger(scope.userId) || scope.userId <= 0) {
            await acknowledgement
            return
        }
        const key = String(ctx.chat?.id) + ':' + ctx.callbackQuery?.message?.message_id
        const pending = this.directoryPendingCallbacks ??= new Map()
        const callbackKey = JSON.stringify([key, scope, callback])
        const existing = pending.get(callbackKey)
        if (existing) {
            await acknowledgement
            await existing
            return
        }
        if (pending.size >= 1024) {
            await acknowledgement
            await replyDirectoryText(ctx, this.i18n.t('pagination.unavailable'))
            return
        }
        const queues = this.directoryCallbacks ??= new Map()
        const previous = queues.get(key) ?? Promise.resolve()
        const operation = previous.then(async () => {
            await acknowledgement
            if (JSON.stringify(scope) !== JSON.stringify(this.directoryScope(ctx))) {
                await replyDirectoryText(ctx, this.i18n.t('pagination.expired'))
                return
            }
            if (callback.startsWith('dl:')) {
                // Resolve inside the queue: ownership, account changes and expiry are checked at execution time.
                const resolved = this.getDirectoryPager().resolve(this.directoryScope(ctx), callback)
                if (!resolved) {
                    await replyDirectoryText(ctx, this.i18n.t('pagination.expired'))
                    return
                }
                const {state} = resolved
                if (resolved.type === 'select') {
                    if (state.kind === 'gr') {
                        await this.showDirectoryPage(ctx, 'gm', '', 1, true, !isRichDirectoryMessage(ctx), {
                            roomId: resolved.item.action, parentToken: state.token
                        })
                    } else if (state.kind === 'ct' || state.kind === 'gm') {
                        await this.showContactDetails(ctx, state, resolved.item.action, resolved.item.remark)
                    } else {
                        await this.selectDirectoryItem(ctx, state.kind, resolved.item.action, state.token)
                    }
                } else {
                    let page = state.page
                    if (resolved.type === 'page') page = resolved.page
                    else if (resolved.type !== 'back' && resolved.type !== 'compat') page = 1
                    const fromPhoto = Boolean((ctx.callbackQuery?.message as {photo?: unknown} | undefined)?.photo)
                    const chatId = ctx.callbackQuery?.message?.chat?.id ?? ctx.chat?.id
                    const detailCompat = resolved.type === 'back' ? this.directoryDetailCompat?.get(state.token) : undefined
                    const compatibility = resolved.type === 'compat'
                        || (resolved.type === 'back' && (state.kind === 'ct' || state.kind === 'gm')
                            ? (detailCompat ?? !telegramDisplay.allows('richMessage', chatId))
                            : !isRichDirectoryMessage(ctx))
                    const delivered = await this.showDirectoryPage(ctx, state.kind, resolved.type === 'all' ? '' : state.query, page, !fromPhoto, compatibility, state)
                    if (fromPhoto && delivered === 'sent') {
                        await deleteDirectoryMessage(ctx, chatId, ctx.callbackQuery?.message?.message_id)
                    }
                }
                return
            }
            const legacy = /^(us|of|ro):(.+)$/.exec(callback)
            if (!legacy) {
                await replyDirectoryText(ctx, this.i18n.t('pagination.expired'))
                return
            }
            const kind = legacy[1] as 'us' | 'of' | 'ro'
            if (legacy[2].startsWith('page-')) {
                const rawPage = legacy[2].slice(5)
                const page = /^-?\d+$/.test(rawPage) ? Number(rawPage) : NaN
                if (!Number.isSafeInteger(page)) {
                    await replyDirectoryText(ctx, this.i18n.t('pagination.expired'))
                    return
                }
                await this.showDirectoryPage(ctx, kind, '', Math.max(1, page), true, true)
            } else if (/^[^:\s]+$/.test(legacy[2])) {
                await this.selectDirectoryItem(ctx, kind, legacy[2])
            } else {
                await replyDirectoryText(ctx, this.i18n.t('pagination.expired'))
            }
        }).catch(async error => {
            this.logger?.warn('Directory callback unavailable', error?.code || error?.name)
            await replyDirectoryText(ctx, this.i18n.t('pagination.unavailable'))
        })
        queues.set(key, operation)
        // Coalesce only overlapping clicks; a completed transient failure must
        // not permanently disable its button. Retrying later remains explicit.
        pending.set(callbackKey, operation)
        try {
            await operation
        } finally {
            if (queues.get(key) === operation) queues.delete(key)
            if (pending.get(callbackKey) === operation) pending.delete(callbackKey)
        }
    }

    private translateDirectory(key: string, params: Record<string, string | number> = {}): string {
        return this.i18n.t(key, Object.fromEntries(Object.entries(params).map(([name, value]) => [name, String(value)])))
    }

    private async showContactList(ctx: Context, query: string, official: boolean) {
        await this.showDirectoryPage(ctx, official ? 'of' : 'us', query, 1, false)
    }

    private async showDirectoryPage(ctx: Context, kind: DirectoryKind, query: string, page: number, edit: boolean, compatibility = false,
        context: {roomId?: string; parentToken?: string; boundName?: string} = {}) {
        if (!TelegramBotClient.getSpyClient('wxClient')?.hasLogin) {
            await replyDirectoryText(ctx, this.i18n.t('login.please_login_wx'))
            return
        }
        try {
            const scope = this.directoryScope(ctx)
            let unknown = 0
            let notice: string | undefined
            let items: Array<{remark: string, action: string, avatarUrl?: string}>
            if (kind === 'gm') {
                if (!context.roomId) throw new Error('Missing member directory room')
                const members = await this.getDirectoryMembers().members(context.roomId)
                const contacts = await WxContactRepository.getInstance().getAll()
                const remarks = new Map(contacts.map(contact => [contact.userName, contact.remark]))
                const avatars = new Map(contacts.map(contact => [contact.userName, contact.bigHeadImgUrl || contact.smallHeadImgUrl]))
                const search = query.toLocaleLowerCase()
                items = members.filter(member => !query || [member.wxId, member.name, member.nickname, remarks.get(member.wxId)]
                    .some(value => value?.toLocaleLowerCase().includes(search)))
                    .map(member => ({remark: member.displayName || remarks.get(member.wxId) || member.name, action: member.wxId,
                        avatarUrl: member.avatarUrl || avatars.get(member.wxId)}))
                const rooms = await WxRoomRepository.getInstance().getAll()
                const room = rooms.find(row => row.chatroomId === context.roomId)
                notice = (room?.remark || room?.nickName || context.boundName || context.roomId) + '\n' + context.roomId
            } else if (kind === 'ro' || kind === 'gr') {
                const repository = WxRoomRepository.getInstance()
                const rooms = query ? await repository.getByNickNameOrRemark(query) : await repository.getAll()
                items = (rooms || []).map(room => ({remark: room.remark || room.nickName || room.chatroomId, action: room.chatroomId}))
            } else {
                const result = await this.getContactList(kind === 'of', query)
                unknown = result.unknown
                items = result.contacts.map(contact => ({remark: contact.remark || contact.nickName || contact.userName, action: contact.userName}))
            }
            if (JSON.stringify(scope) !== JSON.stringify(this.directoryScope(ctx))) {
                await replyDirectoryText(ctx, this.i18n.t('pagination.expired'))
                return
            }
            const inGroup = ctx.chat?.type.includes('group')
            const labels = {
                ro: {bind: 'room.bind_group', create: 'room.create_wx_group', empty: 'room.no_groups'},
                of: {bind: 'official.bind_account', create: 'official.create_account_group', empty: 'official.no_accounts'},
                us: {bind: 'user.bind_contact', create: 'user.create_contact_group', empty: 'user.no_contacts'},
                ct: {bind: 'directory.contacts_prompt', create: 'directory.contacts_prompt', empty: 'user.no_contacts'},
                gr: {bind: 'directory.groups_prompt', create: 'directory.groups_prompt', empty: 'room.no_groups'},
                gm: {bind: 'directory.members_prompt', create: 'directory.members_prompt', empty: 'directory.no_members'}
            }[kind]
            const view = this.getDirectoryPager().render({
                scope, kind, query, page, items,
                roomId: context.roomId, parentToken: context.parentToken,
                prompt: this.i18n.t(inGroup ? labels.bind : labels.create),
                notice: notice || (unknown ? this.i18n.t('contact.classification_pending', {count: String(unknown)}) : undefined),
                emptyText: unknown ? '' : this.i18n.t(labels.empty)
            }, (key, params) => this.translateDirectory(key, params))
            return await deliverDirectoryPage(ctx, view, edit, compatibility || !telegramDisplay.allows('richMessage',view.state.scope.chatId),
                ()=>telegramDisplay.reject('richMessage',view.state.scope.chatId))
        } catch (error) {
            this.logger?.warn('Directory unavailable', error?.code || error?.name)
            await replyDirectoryText(ctx, this.i18n.t('pagination.unavailable'))
            return 'failed' as const
        }
    }

    private async showContactDetails(ctx: Context, state: DirectoryState | null, wxId: string, selectedName: string) {
        if (state && ctx.callbackQuery) {
            const compatMap = this.directoryDetailCompat ??= new Map()
            if (compatMap.size >= 512) compatMap.delete(compatMap.keys().next().value)
            compatMap.set(state.token, !isRichDirectoryMessage(ctx))
        }
        const initialScope = JSON.stringify(this.directoryScope(ctx))
        const stillInScope = () => state ? this.getDirectoryPager().resolve(this.directoryScope(ctx), 'dl:' + state.token + ':b')
            : initialScope === JSON.stringify(this.directoryScope(ctx))
        const markup = state ? {inline_keyboard: [[this.getDirectoryPager().backButton(state.token,
            (key, params) => this.translateDirectory(key, params))]]} : undefined
        const reply = (text: string) => replyDirectoryText(ctx, text, markup)
        if (!TelegramBotClient.getSpyClient('wxClient')?.hasLogin) {
            await reply(this.i18n.t('login.please_login_wx'))
            return
        }
        const contact = await WxContactRepository.getInstance().getByUserName(wxId)
        if (!stillInScope()) {
            await reply(this.i18n.t('pagination.expired'))
            return
        }
        if (!contact && state && state.kind !== 'gm') {
            await reply(this.i18n.t('pagination.selection_unavailable'))
            return
        }
        const cleanField = (value: unknown, limit = 200): string => {
            if (typeof value !== 'string') return ''
            const clean = Array.from(value, char => char.charCodeAt(0) < 32 || char.charCodeAt(0) === 127 ? ' ' : char).join('').trim()
            const points = Array.from(clean)
            return points.length > limit ? points.slice(0, limit - 1).join('') + '…' : clean
        }
        const remark = cleanField(contact?.remark)
        const nickname = cleanField(contact?.nickName)
        const selected = cleanField(selectedName)
        const groupName = state?.kind === 'gm' ? selected : ''
        const title = remark || groupName || nickname || selected || cleanField(wxId)
        const isWecom = wxId.endsWith('@openim')
        const headerHtml = isWecom
            ? `<b>${FormatUtils.escapeHtml(title)}</b> · <i>${FormatUtils.escapeHtml(this.i18n.t('directory.wecom'))}</i>`
            : `<b>${FormatUtils.escapeHtml(title)}</b>`
        const headerPlain = isWecom ? `${title} · ${this.i18n.t('directory.wecom')}` : title
        const htmlFields: string[] = []
        const plainFields: string[] = []
        const tableRows: RichTableRow[] = []
        const addField = (key: string, raw: unknown, options: {code?: boolean; quote?: boolean} = {}) => {
            const value = cleanField(raw)
            if (!value) return
            const label = this.i18n.t('directory.' + key)
            plainFields.push(`${label}：${value}`)
            const escaped = FormatUtils.escapeHtml(value)
            if (options.code) {
                htmlFields.push(`${FormatUtils.escapeHtml(label)}：<code>${escaped}</code>`)
                tableRows.push({label, value: `<code>${escaped}</code>`, rawValueHtml: true})
            } else if (options.quote) {
                htmlFields.push(`${FormatUtils.escapeHtml(label)}：<i>${escaped}</i>`)
                tableRows.push({label, value})
            } else {
                htmlFields.push(`${FormatUtils.escapeHtml(label)}：${escaped}`)
                tableRows.push({label, value})
            }
        }
        if (groupName && groupName !== title) addField('group_nickname', groupName)
        if (!state && selected && selected !== title && selected !== wxId && selected !== nickname && selected !== remark) {
            addField('bound_name', selected)
        }
        if (nickname && nickname !== title && nickname !== groupName) addField('nickname', nickname)
        if (remark && remark !== title) addField('remark', remark)
        addField('alias', contact?.alias, {code: true})
        if (contact?.sex === 1 || contact?.sex === 2) {
            addField('sex', this.i18n.t(contact.sex === 1 ? 'directory.male' : 'directory.female'))
        }
        addField('region', [contact?.country, contact?.province, contact?.city].filter(Boolean).join(' / '))
        addField('signature', contact?.signature, {quote: true})
        addField('description', contact?.description, {quote: true})
        const wxidLabel = this.i18n.t('directory.wxid')
        const cleanWxId = cleanField(wxId)
        const wxidHtml = `${FormatUtils.escapeHtml(wxidLabel)}：<code>${FormatUtils.escapeHtml(cleanWxId)}</code>`
        const wxidPlain = `${wxidLabel}：${cleanWxId}`
        const htmlSections = [headerHtml, ...(htmlFields.length ? [htmlFields.join('\n')] : []), wxidHtml]
        const plainSections = [headerPlain, ...(plainFields.length ? [plainFields.join('\n')] : []), wxidPlain]
        const member = state?.kind === 'gm' ? state.items.find(item => item.action === wxId) : undefined
        const avatarUrl = [contact?.bigHeadImgUrl, member?.avatarUrl, contact?.smallHeadImgUrl]
            .find(url => typeof url === 'string' && allowedAvatarURL(url))
        let avatar: Buffer | undefined
        let richAvatar: Buffer | undefined
        if (avatarUrl) {
            try {
                const pair = typeof createDirectoryAvatars === 'function'
                    ? await createDirectoryAvatars(avatarUrl)
                    : {photo: await createDirectoryAvatar(avatarUrl), banner: undefined}
                avatar = pair.photo
                richAvatar = pair.banner
            } catch { /* Missing photos must not hide the person's name and profile. */ }
        }
        // Avatar generation may involve a network read. Recheck account/scope
        // before publishing any profile data after that asynchronous boundary.
        if (!TelegramBotClient.getSpyClient('wxClient')?.hasLogin
            || !stillInScope()) {
            await reply(this.i18n.t('pagination.expired'))
            return
        }
        tableRows.push({label: wxidLabel, value: `<code>${FormatUtils.escapeHtml(cleanWxId)}</code>`, rawValueHtml: true})
        const richHtml = buildRichTableCardHtml(tableRows, {
            title,
            subtitle: isWecom ? this.i18n.t('directory.wecom') : undefined,
            photoId: (richAvatar ?? avatar) ? 'profile_avatar' : undefined,
        })
        await replyDirectoryDetail(
            ctx,
            {html: htmlSections.join('\n\n'), plain: plainSections.join('\n\n'), richHtml, ...(richAvatar ? {richAvatar} : {})},
            markup,
            avatar,
        )
    }

    private async selectDirectoryItem(ctx: Context, kind: 'us' | 'of' | 'ro', wxId: string, returnToken?: string) {
        const back = returnToken
            ? this.getDirectoryPager().backButton(returnToken, (key, params) => this.translateDirectory(key, params))
            : {text: this.i18n.t('pagination.back'), callback_data: kind + ':page-1'}
        const markup = {inline_keyboard: [[back]]}
        const reply = (text: string) => replyDirectoryText(ctx, text, markup)
        const scope = this.directoryScope(ctx)
        const isCurrent = () => JSON.stringify(scope) === JSON.stringify(this.directoryScope(ctx))
            && (!returnToken || this.getDirectoryPager().resolve(scope, 'dl:' + returnToken + ':b'))
        try {
            if (await this.blockForumMutation(ctx, markup)) return
            const wxClient = TelegramBotClient.getSpyClient('wxClient')
            if (!wxClient?.hasLogin) {
                await reply(this.i18n.t('login.please_login_wx'))
                return
            }
            const isRoom = kind === 'ro'
            const item = isRoom ? await wxClient.client.Room.find({id: wxId}) : await wxClient.client.Contact.find({id: wxId})
            if (!isCurrent()) {
                await reply(this.i18n.t('pagination.expired'))
                return
            }
            if (!item) {
                await reply(this.i18n.t('pagination.selection_unavailable'))
                return
            }
            const name = isRoom ? item.name : item.name()
            if (ctx.chat?.type.includes('group')) {
                const threadId = this.currentThread(ctx)
                if (threadId && threadId > 1 && await ChatForumService.getInstance().isManagedForum(ctx.chat.id).catch(() => false)) {
                    const alias = isRoom ? (item.remark || undefined) : (await item.alias().catch(() => undefined))
                    const avatar = await item.avatar().catch(() => undefined)
                    const avatarLink = isRoom ? avatar?.url : (typeof avatar === 'string' ? avatar : undefined)
                    const rebound = await this.bindGroupService.rebindTopic(ctx.chat.id, threadId, {
                        wxId,
                        name,
                        alias: alias && alias !== name ? alias : undefined,
                        avatarLink,
                        type: isRoom ? 1 : 0,
                    })
                    await reply(rebound ? this.i18n.t('binding.success') : this.i18n.t('pagination.selection_unavailable'))
                    return
                }
                await this.bindGroupService.removeByChatIdOrWxId(ctx.chat.id, wxId)
                const group = new BindGroup()
                group.chatId = ctx.chat.id
                group.wxId = wxId
                group.type = isRoom ? 1 : 0
                group.name = name
                await this.bindGroupService.createOrUpdate(group)
                try {
                    await this.updateGroupByChatId(group.chatId)
                } catch (error) {
                    this.logger?.warn('Directory binding metadata update failed', error?.code || error?.name)
                }
                await reply(this.i18n.t('binding.success'))
                return
            }
            const fullForumEnabled = await ChatForumService.getInstance().isEnabled().catch(() => false)
            if (!isRoom || fullForumEnabled) {
                let topic: BindGroup | undefined
                try {
                    const alias = isRoom ? (item.remark || undefined) : (await item.alias().catch(() => undefined))
                    topic = await this.bindGroupService.resolveWechat(wxId, alias || name, {
                        type: isRoom ? 1 : 0,
                        alias: alias && alias !== name ? alias : undefined,
                        autoCreate: true,
                    })
                } catch (error) {
                    this.logger?.warn('Contact destination is not ready', error?.code || error?.name)
                    await reply(this.i18n.t('official.destination_unavailable'))
                    return
                }
                if (topic?.threadId) {
                    const topicUrl = 'https://t.me/c/' + String(topic.chatId).replace(/^-100/, '') + '/' + topic.threadId
                    if (fullForumEnabled) {
                        await replyDirectoryText(ctx, this.i18n.t('group.create_success'), {
                            inline_keyboard: [
                                [{text: this.i18n.t('group.open'), url: topicUrl, style: 'primary'}],
                                [back],
                            ],
                        } as any)
                    } else {
                        await reply(topicUrl)
                    }
                    return
                }
            }
            const service = new TelegramGroupOperateService(this.bindGroupService, TelegramBotClient.getSpyClient('userMTPClient').client)
            let group = new BindGroup()
            group.wxId = wxId
            group.name = name
            group.type = isRoom ? 1 : 0
            const avatar = await item.avatar()
            group.avatarLink = isRoom ? avatar?.url : avatar
            if (!isRoom) {
                const alias = await item.alias()
                if (alias !== name) group.alias = alias
            }
            if (!isCurrent()) {
                await reply(this.i18n.t('pagination.expired'))
                return
            }
            // External creation is intentionally attempted once, even if its result is uncertain.
            group = await service.createGroup(group)
            if (!group?.chatId) {
                await reply(this.i18n.t('pagination.selection_unavailable'))
                return
            }
            const inviteLink = await ctx.telegram.exportChatInviteLink(group.chatId)
            await replyDirectoryText(ctx, this.i18n.t('group.create_success'), {
                inline_keyboard: [
                    ...(inviteLink ? [[{text: this.i18n.t('group.open'), url: inviteLink, style: 'primary'}]] : []),
                    [back]
                ]
            } as any)
        } catch (error) {
            this.logger?.warn('Directory selection unavailable', error?.code || error?.name)
            await reply(this.i18n.t('pagination.selection_unavailable'))
        }
    }

    private async configureMiniAppMenu(ownerId: number) {
        if (!config.WEBUI_MINI_APP_URL || process.env.WEBUI_ENABLED === 'false') return
        try {await installMiniAppMenu(this.client.telegram, ownerId, config.WEBUI_MINI_APP_URL)}
        catch {this.logger.warn('Mini App 菜单设置失败，请检查 HTTPS 地址和 Telegram 连接')}
    }

    private onBotCommand(bot: Telegraf) {
        TgCommandHelper.setCommand(bot)
        TgCommandHelper.setSimpleCommandHandler(bot)

        bot.start(async ctx => {
            if (typeof TelegramOnboardingHandler === 'function') {
                await this.getOnboardingHandler().handleStart(ctx)
                return
            }
            await ctx.reply(this.i18n.t('login.welcome'), Markup.removeKeyboard())
            const settings = await this.configurationService.getConfig()
            if (ctx.chat?.type === 'private' && ctx.from?.id === settings.chatId) await this.configureMiniAppMenu(settings.chatId)
        })

        bot.help(async ctx => {
            const rawThread = (ctx.message as {message_thread_id?: unknown} | undefined)?.message_thread_id
            const threadOpts = typeof rawThread === 'number' && Number.isSafeInteger(rawThread) && rawThread > 1
                ? {message_thread_id: rawThread}
                : {}
            try {
                await ctx.reply(TgCommandHelper.helpHtml(), {parse_mode: 'HTML', ...threadOpts})
            } catch {
                await ctx.reply(TgCommandHelper.helpText(), threadOpts)
            }
        })

        bot.command('login', async ctx => {
            if (ctx.chat && ctx.chat.type.includes('group')) {
                return ctx.reply(this.i18n.t('login.group_not_allowed'))
            }
            const wxClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient | undefined
            const force = /^(?:force|-f|--force)$/i.test((ctx.payload || '').trim())
            if (wxClient && wxClient.hasLogin) {
                const alive = force ? false : (typeof wxClient.isSessionAlive === 'function' ? await wxClient.isSessionAlive() : true)
                if (alive) {
                    return ctx.reply(this.i18n.t('login.already_logged_in'))
                }
                if (typeof wxClient.resetForRelogin === 'function') {
                    await wxClient.resetForRelogin(force)
                } else {
                    wxClient.hasLogin = false
                }
            }
            // 首次登录设置主人 chatId
            const config = await this.configurationService.getConfig()
            if (!config.chatId || config.chatId === 0) {
                config.chatId = ctx.chat.id
                this.chatId = ctx.chat.id
                await this.configurationService.saveConfig(config)
            }
            await this.configureMiniAppMenu(config.chatId)
            // todo 先判断是否登录 TG user client
            const userClient = TelegramBotClient.getSpyClient('userMTPClient')

            if (userClient && userClient.hasLogin){
                this.loginWechatClient()
            }else {
                this.loginUserClient()
            }
        })

        bot.command('relogin', async ctx => {
            if (ctx.chat && ctx.chat.type.includes('group')) {
                return ctx.reply(this.i18n.t('login.group_not_allowed'))
            }
            const wxClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient | undefined
            if (!wxClient?.client) {
                const userClient = TelegramBotClient.getSpyClient('userMTPClient')
                if (userClient && userClient.hasLogin) {
                    this.loginWechatClient()
                    return
                }
                return ctx.reply(this.i18n.t('login.failed'))
            }
            let status = false
            try {
                status = Boolean(await wxClient.client.loginTwice())
            } catch {
                status = false
            }
            if (status) {
                wxClient.hasLogin = true
                await wxClient.loginSuccess()
            } else {
                if (typeof wxClient.resetForRelogin === 'function') {
                    await wxClient.resetForRelogin(true)
                } else {
                    wxClient.hasLogin = false
                }
                await ctx.reply(this.i18n.t('login.relogin_fallback_qr'))
                this.loginWechatClient()
            }
        })

        bot.command('logout', async ctx => {
            if (ctx.chat && ctx.chat.type.includes('group')) {
                return ctx.reply(this.i18n.t('login.group_not_allowed'))
            }
            const wxClient = TelegramBotClient.getSpyClient('wxClient')
            if (!wxClient?.client) {
                return ctx.reply(this.i18n.t('login.please_login_wx'))
            }
            const wxBot = wxClient.client as WxBot
            await wxBot.clearCache()
            wxClient.hasLogin = false
            return ctx.reply(this.i18n.t('logout.success'))
        })

        bot.command('flogin', async ctx => {
            if (ctx.chat && ctx.chat.type.includes('group')) {
                return ctx.reply(this.i18n.t('login.group_not_allowed'))
            }
            const fhClient = TelegramBotClient.getSpyClient('fhClient')
            if (fhClient && fhClient.hasLogin) {
                return ctx.reply(this.i18n.t('login.already_logged_in'))
            }
            // 首次登录设置主人 chatId
            const config = await this.configurationService.getConfig()
            if (!config.chatId || config.chatId === 0) {
                config.chatId = ctx.chat.id
                this.chatId = ctx.chat.id
                await this.configurationService.saveConfig(config)
            }
        })

        bot.command('quit', async ctx => {
            if (await this.blockForumMutation(ctx)) return
            const threadId = this.currentThread(ctx)
            if (threadId && threadId > 1 && await ChatForumService.getInstance().isManagedForum(ctx.chat.id).catch(() => false)) {
                await this.bindGroupService.deleteAndUnbindTopic(ctx.chat.id, threadId)
                return
            }
            if (!TelegramBotClient.getSpyClient('userMTPClient').hasLogin) {
                return ctx.reply(this.i18n.t('login.please_login_user_bot'))
            }
            const telegramGroupOperateService = new TelegramGroupOperateService(this.bindGroupService, TelegramBotClient.getSpyClient('userMTPClient').client)
            telegramGroupOperateService.quitChat(ctx.chat.id, threadId)
        })

        bot.command('orphans', async ctx => {
            await this.getOrphanCommandHandler().handleCommand(ctx)
        })

        bot.command('forum', async ctx => {
            await this.handleForumCommand(ctx)
        })

        bot.command('popout', async ctx => {
            await this.handlePopOutCommand(ctx)
        })

        bot.command('fold', async ctx => {
            await this.handleFoldCommand(ctx)
        })

        bot.command('display', async ctx => {
            const settings = await this.configurationService.getConfig()
            await handleTelegramDisplayCommand(ctx,settings.chatId,ctx.botInfo.id,telegramDisplay,this.i18n.getLanguage() === 'en-US')
        })

        bot.command('settings', async ctx => {
            const card = await this.renderSettingsCard()
            await deliverRichCard(ctx, card, {ephemeral: true})
        })

        bot.command('ai', async ctx => {
            await this.handleAiCommand(ctx)
        })

        bot.command('sync', async (ctx) => {
            await this.handleSyncCommand(ctx, String((ctx as any).payload || '').trim())
        })

        bot.command('unbind', async (ctx) => {
            if (await this.blockForumMutation(ctx)) return
            if (ctx.chat && ctx.chat.type.includes('group')) {
                const threadId = this.currentThread(ctx)
                if (threadId && threadId > 1 && await ChatForumService.getInstance().isManagedForum(ctx.chat.id).catch(() => false)) {
                    const unbound = await this.bindGroupService.unbindTopic(ctx.chat.id, threadId)
                    await ctx.reply(unbound ? this.i18n.t('unbind.success') : this.i18n.t('message.not_bound'), {message_thread_id: threadId})
                    return
                }
                await this.bindGroupService.removeByChatIdOrWxId(ctx.chat.id, undefined)
                ctx.reply(this.i18n.t('unbind.success'))
            } else {
                return ctx.reply(this.i18n.t('unbind.group_only'))
            }
        })

        bot.command('message', async (ctx) => {
            if (ctx.chat && ctx.chat.type.includes('group')) {
                const bindGroup = await this.bindGroupService.resolveTelegram(ctx.chat.id, this.currentThread(ctx))
                if (!bindGroup) {
                    ctx.reply(this.i18n.t('message.not_bound'))
                    return
                }
                const card = this.renderReceiveStatusCard(bindGroup.isReceive)
                await deliverRichCard(ctx, card, {ephemeral: true})
            } else {
                return ctx.reply(this.i18n.t('message.group_only'))
            }
        })

        bot.command('blacklist', async (ctx) => {
            await this.getBlacklistCommandHandler().handleCommand(ctx, (ctx as any).payload)
        })

        bot.command('forward', async (ctx) => {
            if (ctx.chat && ctx.chat.type.includes('group')) {
                const bindGroup = await this.bindGroupService.resolveTelegram(ctx.chat.id, this.currentThread(ctx))
                if (!bindGroup) {
                    ctx.reply(this.i18n.t('forward.not_bound'))
                    return
                }
                const card = this.renderForwardStatusCard(bindGroup.isForwardOthers)
                await deliverRichCard(ctx, card, {ephemeral: true})
            } else {
                return ctx.reply(this.i18n.t('forward.group_only'))
            }
        })

        bot.command('add', async ctx => {
            if (!TelegramBotClient.getSpyClient('wxClient').hasLogin) {
                ctx.reply(this.i18n.t('login.please_login_wx'))
                return
            }
            // 获取消息文本
            const messageText = ctx.update.message.text

            // 正则表达式用来分离命令后面的参数
            const match = messageText.match(/\/add\s+([\p{L}\p{N}_]+)/u)
            if (match && match.length > 1) {
                const contact = await TelegramBotClient.getSpyClient('wxClient').client.Friendship.search(match[1])
                if (!contact.v3) {
                    return ctx.reply(this.i18n.t('add.no_user'))
                }
                TelegramBotClient.getSpyClient('wxClient').client.Friendship.add(contact, this.i18n.t('add.greeting'))
                ctx.reply(this.i18n.t('add.request_sent'))
            } else {
                ctx.reply(this.i18n.t('add.usage'))
            }
        })

        // Initiate a solitaire in the bound WeChat group: /solitaire 标题 | 首条 | 尾注
        bot.command('solitaire', async ctx => {
            if (!TelegramBotClient.getSpyClient('wxClient')?.hasLogin) {
                await replyDirectoryText(ctx, this.i18n.t('login.please_login_wx'))
                return
            }
            const payload = ctx.payload.trim()
            const [title, first, ...rest] = payload.split('|').map(part => part.trim())
            if (!title || !first) {
                await replyDirectoryText(ctx, this.i18n.t('solitaire.create_usage'))
                return
            }
            const binding = ctx.chat?.type.includes('group')
                ? await this.bindGroupService.resolveTelegram(ctx.chat.id, this.currentThread(ctx)) : undefined
            if (!binding || binding.type !== 1 || !binding.wxId?.endsWith('@chatroom')) {
                await replyDirectoryText(ctx, this.i18n.t('solitaire.create_group_only'))
                return
            }
            const wxClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient
            try {
                const body = solitaireCreateBody({
                    wxid: wxClient.wxInfo?.wxid || '', toWxid: binding.wxId,
                    title, content: first, tail: rest.join(' | ') || undefined,
                })
                const outcome = await sendSolitaireCreate(body)
                if (outcome.status === 'rejected') {
                    await replyDirectoryText(ctx, this.i18n.t('solitaire.rejected', {reason: outcome.reason}))
                } else if (outcome.status === 'unknown') {
                    await replyDirectoryText(ctx, this.i18n.t('solitaire.unknown'))
                } else {
                    await this.sendSolitaireUpdate(ctx, {toWxid: binding.wxId, selfId: wxClient.wxInfo?.wxid || ''}, outcome.title, outcome.newMsgId)
                }
            } catch (error) {
                this.logger?.warn('Solitaire create unavailable', error?.message || error?.name)
                await replyDirectoryText(ctx, this.i18n.t('solitaire.create_usage'))
            }
        })

        // Join with custom text: /join 2 份  (replaces the nickname entirely)
        bot.command('join', async ctx => {
            const ownerId = ctx.from?.id
            const config = await this.configurationService.getConfig()
            if (!ownerId || ownerId !== config.chatId) {
                await replyDirectoryText(ctx, this.i18n.t('solitaire.owner_only'))
                return
            }
            const content = ctx.payload.trim()
            const threadId = this.currentThread(ctx)
            const target = solitaireJoins.takePending(ownerId, ctx.chat?.id, threadId)
                || await this.latestSolitaireTarget(ctx, ownerId)
            if (!target) {
                await replyDirectoryText(ctx, this.i18n.t('solitaire.no_target'))
                return
            }
            if (!content) {
                solitaireJoins.setPending(ownerId, ctx.chat?.id, threadId, target)
                await ctx.reply(this.i18n.t('solitaire.custom_prompt'), {
                    ...(threadId ? {message_thread_id: threadId} : {}),
                    reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: 'pc:cancel', style: 'danger'} as any]]},
                })
                return
            }
            await this.submitSolitaireContent(ctx, target, content)
        })

        // Telegraf's payload already excludes /command@bot and preserves the full query.
        bot.command('user', ctx => this.showContactList(ctx, ctx.payload.trim(), false))
        bot.command('official', ctx => this.showContactList(ctx, ctx.payload.trim(), true))

        bot.command('room', ctx => this.showDirectoryPage(ctx, 'ro', ctx.payload.trim(), 1, false))

        bot.command(['info','member'], async ctx => {
            if (!TelegramBotClient.getSpyClient('wxClient')?.hasLogin) return replyDirectoryText(ctx, this.i18n.t('login.please_login_wx'))
            try {
                const scope = this.directoryScope(ctx)
                const binding = ctx.chat?.type.includes('group') ? await this.bindGroupService.resolveTelegram(ctx.chat.id, this.currentThread(ctx)) : undefined
                if (JSON.stringify(scope) !== JSON.stringify(this.directoryScope(ctx))) return replyDirectoryText(ctx, this.i18n.t('pagination.expired'))
                if (!binding?.wxId) return replyDirectoryText(ctx, this.i18n.t('directory.no_binding'))
                if (binding.type === 1) {
                    await this.showDirectoryPage(ctx, 'gm', '', 1, false, false, {roomId: binding.wxId, boundName: binding.name})
                } else {
                    await this.showContactDetails(ctx, null, binding.wxId, binding.name)
                }
            } catch (error) {
                this.logger?.warn('Bound profile unavailable', error?.code || error?.name)
                await replyDirectoryText(ctx, this.i18n.t('pagination.unavailable'))
            }
        })

        // Read-only browsing never enters the existing bind/create selection path.
        bot.command('contacts', async ctx => {
            if (!TelegramBotClient.getSpyClient('wxClient')?.hasLogin) {
                await replyDirectoryText(ctx, this.i18n.t('login.please_login_wx'))
                return
            }
            try {
                const scope = this.directoryScope(ctx)
                const query = ctx.payload.trim()
                const binding = !query && ctx.chat?.type.includes('group')
                    ? await this.bindGroupService.resolveTelegram(ctx.chat.id, this.currentThread(ctx)) : undefined
                if (JSON.stringify(scope) !== JSON.stringify(this.directoryScope(ctx))) {
                    await replyDirectoryText(ctx, this.i18n.t('pagination.expired'))
                    return
                }
                if (binding?.type === 0 && binding.wxId && !binding.wxId.endsWith('@chatroom')) {
                    // Retain a scoped return route without loading or sending the full directory first.
                    const view = this.getDirectoryPager().render({
                        scope, kind: 'ct', query: '', page: 1,
                        items: [{remark: binding.name || binding.wxId, action: binding.wxId}],
                        prompt: '', emptyText: ''
                    }, (key, params) => this.translateDirectory(key, params))
                    await this.showContactDetails(ctx, view.state, binding.wxId, binding.name)
                } else {
                    await this.showDirectoryPage(ctx, 'ct', query, 1, false)
                }
            } catch (error) {
                this.logger?.warn('Contact details unavailable', error?.code || error?.name)
                await replyDirectoryText(ctx, this.i18n.t('pagination.unavailable'))
            }
        })
        bot.command('members', async ctx => {
            if (!TelegramBotClient.getSpyClient('wxClient')?.hasLogin) {
                await replyDirectoryText(ctx, this.i18n.t('login.please_login_wx'))
                return
            }
            try {
                const scope = this.directoryScope(ctx)
                const query = ctx.payload.trim()
                const binding = !query && ctx.chat?.type.includes('group')
                    ? await this.bindGroupService.resolveTelegram(ctx.chat.id, this.currentThread(ctx)) : undefined
                if (JSON.stringify(scope) !== JSON.stringify(this.directoryScope(ctx))) {
                    await replyDirectoryText(ctx, this.i18n.t('pagination.expired'))
                    return
                }
                if (binding?.type === 1 && binding.wxId?.endsWith('@chatroom')) {
                    await this.showDirectoryPage(ctx, 'gm', '', 1, false, false, {roomId: binding.wxId})
                } else {
                    await this.showDirectoryPage(ctx, 'gr', query, 1, false)
                }
            } catch (error) {
                this.logger?.warn('Member directory unavailable', error?.code || error?.name)
                await replyDirectoryText(ctx, this.i18n.t('pagination.unavailable'))
            }
        })

        bot.command('location',ctx=>this.restoreLocationCard(ctx))

        bot.command('revoke', async ctx => {
            const replyMessageId = getRealReplyToMessage(ctx.update.message)?.message_id
            if (!replyMessageId) {
                return ctx.reply(this.i18n.t('revoke.reply_required'))
            }
            const msg = await this.messageService.getByBotMsgId(ctx.chat.id, replyMessageId, this.currentThread(ctx))
            if (!this.belongsToContext(msg, ctx)) {
                return ctx.reply(this.i18n.t('revoke.failed'))
            }
            const wxClient: WeChatClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient
            if (!wxClient?.hasLogin || !wxClient.wxInfo?.wxid) {
                return ctx.reply(this.i18n.t('login.please_login_wx'))
            }
            if (wxClient.wxInfo.wxid !== msg.wxSenderId) {
                return ctx.reply(this.i18n.t('revoke.cannot_revoke_others'))
            }
            await wxClient.revokeMessage(msg)
            ctx.reply(this.i18n.t('revoke.request_sent'))
        })

        bot.command('getqr', async ctx => {
            if (!TelegramBotClient.getSpyClient('wxClient')?.hasLogin) {
                ctx.reply(this.i18n.t('login.please_login_wx'))
                return
            }
            try {
                const qr = await getWechatQrCode()
                const base64Data = qr.qrCode.replace(/^data:image\/\w+;base64,/, '')
                const imageBuffer = Buffer.from(base64Data, 'base64')
                await ctx.replyWithPhoto({source: imageBuffer}, {
                    caption: '<b>我的微信二维码名片</b>',
                    parse_mode: 'HTML',
                })
            } catch (error) {
                this.logger.warn('获取微信二维码失败:', safeErrorDetails(error))
                await ctx.reply('❌ 获取微信二维码失败，请稍后重试')
            }
        })

        bot.command('follow', async ctx => {
            await this.handleFollowOfficialCommand(ctx, String((ctx as any).payload || '').trim())
        })

        bot.command('group', async ctx => {
            await this.handleGroupPanelCommand(ctx, String((ctx as any).payload || '').trim())
        })

        bot.command('creategroup', async ctx => {
            await this.getGroupActionHandler().openCreateGroupPicker(
                ctx,
                String((ctx as any).payload || '').trim(),
                this.currentThread(ctx),
            )
        })

        bot.command('invite', async ctx => {
            await this.handleGroupPanelCommand(ctx, 'invite')
        })

        bot.command('announce', async ctx => {
            const arg = String((ctx as any).payload || '').trim()
            await this.handleGroupPanelCommand(ctx, arg ? `announce ${arg}` : 'announce')
        })

        bot.command('quitgroup', async ctx => {
            await this.handleGroupPanelCommand(ctx, 'quit')
        })

        bot.command('rename', async ctx => {
            const nameArg = String((ctx as any).payload || '').trim()
            await this.handleGroupPanelCommand(ctx, nameArg ? `name ${nameArg}` : '')
        })

        bot.command('remark', async ctx => {
            await this.handleRemarkCommand(ctx, String((ctx as any).payload || '').trim())
        })

        bot.command('nick', async ctx => {
            await this.handleGroupNickCommand(ctx, String((ctx as any).payload || '').trim())
        })

        bot.command('at', async ctx => {
            await this.handleAtCommand(ctx, String((ctx as any).payload || '').trim())
        })
    }

    private prunePendingAtState(now = Date.now()) {
        const pruneMap = <T extends {expiresAt: number}>(map?: Map<string, T>) => {
            if (!map) return
            for (const [k, v] of map) {
                if (v.expiresAt <= now) map.delete(k)
            }
            while (map.size > 50) {
                const oldest = map.keys().next().value
                if (!oldest) break
                map.delete(oldest)
            }
        }
        pruneMap(this.pendingAtPickers)
        pruneMap(this.pendingAtDisambiguations)
        pruneMap(this.pendingAtPrompts)
    }

    private duplicateMentionNames(members: GroupMember[]): Set<string> {
        const counts = new Map<string, number>()
        for (const m of members) {
            counts.set(m.name, (counts.get(m.name) || 0) + 1)
        }
        const dups = new Set<string>()
        for (const [name, count] of counts) {
            if (count > 1) dups.add(name)
        }
        return dups
    }

    private formatMentionMemberLabel(member: GroupMember, dups: Set<string>): string {
        let label = member.name || member.wxId
        if (dups.has(member.name)) {
            const extra = member.nickname && member.nickname !== member.name
                ? member.nickname
                : member.wxId.slice(-6)
            label = `${label} (${extra})`
        }
        return label.length > 20 ? `${label.slice(0, 19)}…` : label
    }

    private buildAtPickerCard(ticketId: string, state: {
        wxId?: string
        bindGroupId?: number
        query: string
        members: GroupMember[]
        selected: Set<string>
        page: number
    }) {
        const pageSize = 8
        const totalPages = Math.max(1, Math.ceil(state.members.length / pageSize))
        const page = Math.max(0, Math.min(state.page, totalPages - 1))
        state.page = page
        const slice = state.members.slice(page * pageSize, (page + 1) * pageSize)
        const dups = this.duplicateMentionNames(state.members)
        const rows: any[][] = []

        rows.push([{text: '@所有人', callback_data: `ata:${ticketId}`}])

        for (let i = 0; i < slice.length; i += 2) {
            const row: any[] = []
            for (const member of slice.slice(i, i + 2)) {
                const idx = state.members.indexOf(member)
                const checked = state.selected.has(member.wxId)
                const text = `${checked ? '✓ ' : ''}${this.formatMentionMemberLabel(member, dups)}`
                row.push(Markup.button.callback(text, `atm:${ticketId}:${idx}`))
            }
            rows.push(row)
        }

        if (totalPages > 1) {
            const nav: any[] = []
            if (page > 0) nav.push(Markup.button.callback('‹ 上一页', `atp:${ticketId}:${page - 1}`))
            nav.push(Markup.button.callback(`${page + 1} / ${totalPages}`, `atp:${ticketId}:${page}`))
            if (page < totalPages - 1) nav.push(Markup.button.callback('下一页 ›', `atp:${ticketId}:${page + 1}`))
            rows.push(nav)
        }

        const selectedCount = state.selected.size
        rows.push([
            selectedCount > 0
                ? {text: `下一步（已选 ${selectedCount} 人）`, callback_data: `atg:${ticketId}`, style: 'primary'}
                : {text: '下一步', callback_data: `atg:${ticketId}`},
            {text: '❌ 取消', callback_data: `atx:${ticketId}`, style: 'danger'},
        ])

        const chosenNames = state.members
            .filter(m => state.selected.has(m.wxId))
            .map(m => `@${m.name}`)
        const metaText = state.query
            ? `筛选：${state.query} · 共 ${state.members.length} 人`
            : `共 ${state.members.length} 人 · 支持多选`
        const header = `<b>选择要 @ 的群成员</b>（${FormatUtils.escapeHtml(metaText)}）`
        const selectedLine = chosenNames.length
            ? `\n已选 ${chosenNames.length} 人：<b>${FormatUtils.escapeHtml(chosenNames.join('、'))}</b>\n直接发消息即可发出，或点下方按钮继续。`
            : '\n点选 1 位或多位成员后，直接发送消息内容即可。'
        const richBlocks = [
            '<h4><b>选择要 @ 的群成员</b></h4>',
            `<footer>${FormatUtils.escapeHtml(metaText)}</footer>`,
            '<hr/>',
            ...(chosenNames.length
                ? [
                    `<p>已选 ${chosenNames.length} 人：<b>${FormatUtils.escapeHtml(chosenNames.join('、'))}</b></p>`,
                    '<footer>直接发消息即可发出，或点下方按钮继续</footer>',
                ]
                : ['<footer>点选 1 位或多位成员后，直接发送消息内容即可</footer>']),
        ]
        return {
            html: `${header}${selectedLine}`,
            richHtml: richBlocks.join('\n'),
            reply_markup: {inline_keyboard: rows},
        }
    }

    private async openAtPicker(
        ctx: Context,
        wxId: string,
        members: GroupMember[],
        query: string,
        _replyOpts: any,
        bindGroupId?: number,
        options?: {preselectedWxIds?: string[]; editMessageId?: number},
    ) {
        this.pendingAtPickers ??= new Map()
        this.prunePendingAtState()
        const ticketId = `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 7)}`
        const preselected = new Set<string>(
            (options?.preselectedWxIds || []).filter(id => members.some(m => m.wxId === id)).slice(0, 20),
        )
        const state = {
            chatId: ctx.chat.id,
            threadId: this.currentThread(ctx),
            wxId,
            bindGroupId,
            query,
            members,
            selected: preselected,
            page: 0,
            expiresAt: Date.now() + 10 * 60 * 1000,
        }
        this.pendingAtPickers.set(ticketId, state)
        const card = this.buildAtPickerCard(ticketId, state)
        const delivered = await deliverRichCard(ctx, card, {
            threadId: state.threadId,
            ...(options?.editMessageId ? {edit: true, messageId: options.editMessageId} : {ephemeral: true}),
        })
        const deliveredRef: CardMessageRef | undefined = delivered.ephemeral && delivered.messageId && ctx.from?.id
            ? {chatId: state.chatId, ephemeralMessageId: delivered.messageId, ephemeralUserId: ctx.from.id}
            : (delivered.messageId ?? options?.editMessageId)
                ? {chatId: state.chatId, messageId: delivered.messageId ?? options?.editMessageId}
                : undefined
        if (preselected.size > 0) {
            const chosenLabels = members.filter(m => preselected.has(m.wxId)).map(m => `@${m.name}`)
            this.pendingAtPrompts ??= new Map()
            this.pendingAtPrompts.set(this.followPromptKey(ctx), {
                chatId: state.chatId,
                threadId: state.threadId,
                wxId: state.wxId,
                members: state.members,
                selectedWxIds: [...preselected],
                all: false,
                displayLabels: chosenLabels,
                panelMessageId: deliveredRef?.messageId,
                panelRef: deliveredRef,
                ticketId,
                expiresAt: state.expiresAt,
            })
        }
        return {ticketId, messageId: delivered.messageId ?? options?.editMessageId}
    }

    private buildAtDisambiguationCard(ticketId: string, token: string, candidates: GroupMember[]) {
        const dups = this.duplicateMentionNames(candidates)
        const rows: any[][] = []
        for (let i = 0; i < candidates.length; i += 2) {
            const row: any[] = []
            for (let j = i; j < Math.min(i + 2, candidates.length); j++) {
                row.push(Markup.button.callback(
                    `@${this.formatMentionMemberLabel(candidates[j], dups)}`,
                    `atd:${ticketId}:${j}`,
                ))
            }
            rows.push(row)
        }
        rows.push([
            {text: '📝 按原文本直接发送', callback_data: `atr:${ticketId}`, style: 'primary'},
            {text: '❌ 取消', callback_data: `atx:${ticketId}`, style: 'danger'},
        ])
        return {
            html: `找到多位匹配 <b>@${FormatUtils.escapeHtml(token)}</b> 的群成员，请选择要 @ 的人：`,
            reply_markup: {inline_keyboard: rows},
        }
    }

    private async openAtDisambiguation(
        ctx: Context,
        wxId: string,
        sourceMessageId: number,
        members: GroupMember[],
        ambiguous: Extract<ReturnType<typeof resolveDirectGroupMentions>, {status: 'ambiguous'}>,
    ) {
        this.pendingAtDisambiguations ??= new Map()
        this.prunePendingAtState()
        const threadId = this.currentThread(ctx)
        const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
        if (sourceMessageId > 0) {
            replyOpts.reply_parameters = {message_id: sourceMessageId}
        }
        const ticketId = `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 7)}`
        this.pendingAtDisambiguations.set(ticketId, {
            chatId: ctx.chat.id,
            threadId,
            wxId,
            sourceMessageId,
            token: ambiguous.token,
            spanStart: ambiguous.spanStart,
            spanEnd: ambiguous.spanEnd,
            candidates: ambiguous.candidates,
            members,
            originalText: ambiguous.originalText,
            forced: [...ambiguous.forced],
            expiresAt: Date.now() + 10 * 60 * 1000,
        })
        const card = this.buildAtDisambiguationCard(ticketId, ambiguous.token, ambiguous.candidates)
        await deliverRichCard(ctx, card, {threadId, ephemeral: true})
    }

    private dispatchWechatMentionMessage(
        chatId: number,
        threadId: number | undefined,
        wxId: string,
        sourceMessageId: number,
        content: string,
        at: string,
    ) {
        const message: BaseMessage = {
            id: String(sourceMessageId || Date.now()),
            senderId: '',
            wxId: '',
            sender: '{me}',
            chatId,
            threadId,
            conversationWxId: wxId,
            content,
            type: 0,
            param: {
                at,
                ...(sourceMessageId > 0 ? {mentionReactionMessageId: sourceMessageId} : {}),
            },
        }
        TelegramBotClient.getSpyClient('wxClient').sendMessage(message)
    }

    private async handleAtCommand(ctx: Context, rawArgs: string) {
        const threadId = this.currentThread(ctx)
        const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
        const wxClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient
        if (!wxClient?.hasLogin) {
            await ctx.reply(this.i18n.t('login.please_login_wx'), replyOpts)
            return
        }
        const bound = await this.bindGroupService.resolveTelegram(ctx.chat.id, threadId)
        if (!isMentionableWechatGroup(bound)) {
            await ctx.reply('请在已绑定的微信群聊中使用 /at。', replyOpts)
            return
        }

        const selfWxId = wxClient.wxInfo?.wxid || ''
        const replyToId = Number(getRealReplyToMessage(ctx.message)?.message_id || 0)
        if (replyToId > 0) {
            const storedReply = await this.messageService.getByBotMsgId(ctx.chat.id, replyToId, threadId)
            const targetWxId = String(storedReply?.wxSenderId || '').trim()
            if (targetWxId && !targetWxId.endsWith('@chatroom')) {
                if (selfWxId && targetWxId === selfWxId) {
                    await ctx.reply('这条消息是你自己发的，无法 @ 自己。', replyOpts)
                    return
                }
                const members = await this.getDirectoryMembers().members(bound.wxId).catch(() => [] as GroupMember[])
                const matched = members.find(m => m.wxId === targetWxId)
                const fallbackName = String(storedReply?.sender || '').replace(/<[^>]*>/g, '').replace(/[：:]\s*$/, '').trim()
                const displayName = matched?.name || fallbackName || targetWxId
                if (rawArgs) {
                    const content = `@${displayName}\u2005${rawArgs}`
                    this.dispatchWechatMentionMessage(ctx.chat.id, threadId, bound.wxId, (ctx.message as any)?.message_id || 0, content, targetWxId)
                    return
                }
                this.pendingAtPrompts ??= new Map()
                this.prunePendingAtState()
                const targetMember: GroupMember = matched || {wxId: targetWxId, name: displayName, nickname: displayName, displayName, hasAvatar: false}
                const ticketId = `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 7)}`
                const delivered = await deliverRichCard(ctx, {
                    html: `已选择 <b>@${FormatUtils.escapeHtml(displayName)}</b>，请直接发送消息内容。`,
                    reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: `atx:${ticketId}`, style: 'danger'}]]},
                }, {threadId, ephemeral: true})
                const panelRef: CardMessageRef | undefined = delivered.ephemeral && delivered.messageId && ctx.from?.id
                    ? {chatId: ctx.chat.id, ephemeralMessageId: delivered.messageId, ephemeralUserId: ctx.from.id}
                    : delivered.messageId
                        ? {chatId: ctx.chat.id, messageId: delivered.messageId}
                        : undefined
                this.pendingAtPrompts.set(this.followPromptKey(ctx), {
                    chatId: ctx.chat.id,
                    threadId,
                    wxId: bound.wxId,
                    members: [targetMember],
                    selectedWxIds: [targetWxId],
                    all: false,
                    displayLabels: [`@${displayName}`],
                    panelMessageId: panelRef?.messageId,
                    panelRef,
                    ticketId,
                    expiresAt: Date.now() + 10 * 60 * 1000,
                })
                return
            }
        }

        let members: GroupMember[]
        try {
            members = await this.getDirectoryMembers().members(bound.wxId)
        } catch {
            await ctx.reply('获取微信群成员列表失败，请稍后重试。', replyOpts)
            return
        }
        const selectable = memberSelectableList(members, selfWxId)
        if (selectable.length === 0) {
            await ctx.reply('当前微信群聊没有其他可 @ 的成员。', replyOpts)
            return
        }

        if (!rawArgs) {
            await this.openAtPicker(ctx, bound.wxId, selectable, '', replyOpts, bound.id)
            return
        }

        const firstSpace = rawArgs.search(/\s/)
        if (firstSpace < 0) {
            const token = rawArgs.replace(/^@/, '').trim()
            if (token.toLowerCase() === 'all' || token === '所有人') {
                this.pendingAtPrompts ??= new Map()
                this.prunePendingAtState()
                const ticketId = `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 7)}`
                const delivered = await deliverRichCard(ctx, {
                    html: '已选择 <b>@所有人</b>，请直接发送消息内容。',
                    reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: `atx:${ticketId}`, style: 'danger'}]]},
                }, {threadId, ephemeral: true})
                const panelRef: CardMessageRef | undefined = delivered.ephemeral && delivered.messageId && ctx.from?.id
                    ? {chatId: ctx.chat.id, ephemeralMessageId: delivered.messageId, ephemeralUserId: ctx.from.id}
                    : delivered.messageId
                        ? {chatId: ctx.chat.id, messageId: delivered.messageId}
                        : undefined
                this.pendingAtPrompts.set(this.followPromptKey(ctx), {
                    chatId: ctx.chat.id,
                    threadId,
                    wxId: bound.wxId,
                    members: selectable,
                    selectedWxIds: [],
                    all: true,
                    displayLabels: ['@所有人'],
                    panelMessageId: panelRef?.messageId,
                    panelRef,
                    ticketId,
                    expiresAt: Date.now() + 10 * 60 * 1000,
                })
                return
            }
            const filtered = filterGroupMembers(selectable, token)
            if (filtered.length === 0) {
                await ctx.reply(`未找到匹配「${FormatUtils.escapeHtml(token)}」的群成员，发送 <code>/at</code> 查看全部成员。`, {
                    ...replyOpts,
                    parse_mode: 'HTML',
                })
                return
            }
            await this.openAtPicker(ctx, bound.wxId, filtered, token, replyOpts, bound.id)
            return
        }

        const targetToken = rawArgs.slice(0, firstSpace).replace(/^@/, '').trim()
        const bodyText = rawArgs.slice(firstSpace + 1).trim()
        const cmdMsgId = Number((ctx.message as any)?.message_id || 0)

        if (targetToken.toLowerCase() === 'all' || targetToken === '所有人') {
            this.dispatchWechatMentionMessage(ctx.chat.id, threadId, bound.wxId, cmdMsgId, `@所有人\u2005${bodyText}`, 'notify@all')
            return
        }

        const matched = matchMemberQuery(selectable, targetToken)
        if (matched.length === 1) {
            const payload = buildWechatMentionPayload(selectable, [matched[0].wxId], false, bodyText)
            this.dispatchWechatMentionMessage(ctx.chat.id, threadId, bound.wxId, cmdMsgId, payload.text, payload.at)
            return
        }
        if (matched.length > 1) {
            await this.openAtDisambiguation(ctx, bound.wxId, cmdMsgId, selectable, {
                status: 'ambiguous',
                token: targetToken,
                spanStart: 0,
                spanEnd: targetToken.length + 1,
                candidates: matched.slice(0, 12),
                originalText: `@${targetToken} ${bodyText}`,
                forced: [],
            })
            return
        }

        // Also try direct resolution in case the member's display name contains spaces (e.g. /at Alice (产品) 你好)
        const directFromArgs = resolveDirectGroupMentions(`@${rawArgs.replace(/^@/, '')}`, selectable, selfWxId)
        if (directFromArgs.status === 'resolved') {
            this.dispatchWechatMentionMessage(ctx.chat.id, threadId, bound.wxId, cmdMsgId, directFromArgs.text, directFromArgs.at)
            return
        }
        if (directFromArgs.status === 'ambiguous') {
            await this.openAtDisambiguation(ctx, bound.wxId, cmdMsgId, selectable, directFromArgs)
            return
        }

        await ctx.reply(`未找到匹配「${FormatUtils.escapeHtml(targetToken)}」的群成员，发送 <code>/at</code> 按钮选人。`, {
            ...replyOpts,
            parse_mode: 'HTML',
        })
    }

    private async consumePendingAtPrompt(ctx: Context, rawText: string): Promise<boolean> {
        this.prunePendingAtState()
        const key = this.followPromptKey(ctx)
        const pending = this.pendingAtPrompts?.get(key)
        if (!pending) return false
        const threadId = this.currentThread(ctx)
        const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
        const trimmed = rawText.trim()

        if (/^\/cancel(?:@[a-zA-Z0-9_]+)?$/i.test(trimmed)) {
            this.pendingAtPrompts.delete(key)
            if (pending.ticketId) this.pendingAtPickers?.delete(pending.ticketId)
            const ref = pending.panelRef ?? (pending.panelMessageId ? {chatId: pending.chatId, messageId: pending.panelMessageId} : undefined)
            const dismissed = await deleteCardByRef(ctx.telegram, ref)
            if (!dismissed) {
                if (ref) {
                    await editCardByRef(ctx.telegram, ref, '已取消 @ 群成员。')
                } else {
                    await ctx.reply('已取消 @ 群成员。', replyOpts)
                }
            }
            return true
        }
        if (trimmed.startsWith('/')) {
            this.pendingAtPrompts.delete(key)
            if (pending.ticketId) this.pendingAtPickers?.delete(pending.ticketId)
            return false
        }

        this.pendingAtPrompts.delete(key)
        if (pending.ticketId) this.pendingAtPickers?.delete(pending.ticketId)
        const entities = 'entities' in ctx.message && Array.isArray((ctx.message as any).entities) ? (ctx.message as any).entities : undefined
        const restored = await this.restoreIncomingEmoji(rawText, entities, ctx as any)
        const payload = buildWechatMentionPayload(pending.members, pending.selectedWxIds, pending.all, restored)
        const msgId = Number((ctx.message as any)?.message_id || 0)
        this.dispatchWechatMentionMessage(pending.chatId, pending.threadId, pending.wxId, msgId, payload.text, payload.at)
        const panelRef = pending.panelRef ?? (pending.panelMessageId ? {chatId: pending.chatId, messageId: pending.panelMessageId} : undefined)
        if (panelRef) {
            const preview = restored.trim().slice(0, 80)
            const summary = `✅ 已发送给 <b>${FormatUtils.escapeHtml(payload.displayLabels.join(' '))}</b>${preview ? `：${FormatUtils.escapeHtml(preview)}` : ''}`
            await editCardByRef(ctx.telegram, panelRef, summary)
        }
        return true
    }

    private async handleAtPickerToggle(ctx: Context, ticketId: string, index: number) {
        this.prunePendingAtState()
        const state = this.pendingAtPickers?.get(ticketId)
        if (!state || state.chatId !== ctx.chat?.id) {
            await ctx.answerCbQuery('选人面板已过期，请重新发送 /at').catch(() => undefined)
            return
        }
        const member = state.members[index]
        if (!member) {
            await ctx.answerCbQuery('成员不存在').catch(() => undefined)
            return
        }
        if (state.selected.has(member.wxId)) {
            state.selected.delete(member.wxId)
        } else {
            if (state.selected.size >= 20) {
                await ctx.answerCbQuery('单条消息最多 @ 20 位成员').catch(() => undefined)
                return
            }
            state.selected.add(member.wxId)
        }
        state.expiresAt = Date.now() + 10 * 60 * 1000
        const key = this.followPromptKey(ctx)
        const panelRef = extractCardMessageRef(ctx)
        const panelMessageId = panelRef?.messageId
        if (state.selected.size > 0) {
            const chosenLabels = state.members
                .filter(m => state.selected.has(m.wxId))
                .map(m => `@${m.name}`)
            this.pendingAtPrompts ??= new Map()
            this.pendingAtPrompts.set(key, {
                chatId: state.chatId,
                threadId: state.threadId,
                wxId: state.wxId,
                members: state.members,
                selectedWxIds: [...state.selected],
                all: false,
                displayLabels: chosenLabels,
                panelMessageId,
                panelRef,
                ticketId,
                expiresAt: state.expiresAt,
            })
        } else {
            const existing = this.pendingAtPrompts?.get(key)
            if (existing?.ticketId === ticketId) {
                this.pendingAtPrompts?.delete(key)
            }
        }
        const card = this.buildAtPickerCard(ticketId, state)
        await deliverRichCard(ctx, card, {edit: true})
        await ctx.answerCbQuery(
            state.selected.size > 0 ? `已选 ${state.selected.size} 人，直接发消息即可` : '已取消选择',
        ).catch(() => undefined)
    }

    private async handleAtPickerPage(ctx: Context, ticketId: string, page: number) {
        this.prunePendingAtState()
        const state = this.pendingAtPickers?.get(ticketId)
        if (!state || state.chatId !== ctx.chat?.id) {
            await ctx.answerCbQuery('选人面板已过期，请重新发送 /at').catch(() => undefined)
            return
        }
        state.page = Number.isFinite(page) ? page : 0
        state.expiresAt = Date.now() + 10 * 60 * 1000
        const card = this.buildAtPickerCard(ticketId, state)
        await deliverRichCard(ctx, card, {edit: true})
        await ctx.answerCbQuery().catch(() => undefined)
    }

    private async handleAtPickerSelectAll(ctx: Context, ticketId: string) {
        this.prunePendingAtState()
        const state = this.pendingAtPickers?.get(ticketId)
        if (!state || state.chatId !== ctx.chat?.id) {
            await ctx.answerCbQuery('选人面板已过期，请重新发送 /at').catch(() => undefined)
            return
        }
        this.pendingAtPickers?.delete(ticketId)
        const panelRef = extractCardMessageRef(ctx)
        const panelMessageId = panelRef?.messageId
        this.pendingAtPrompts ??= new Map()
        this.pendingAtPrompts.set(this.followPromptKey(ctx), {
            chatId: state.chatId,
            threadId: state.threadId,
            wxId: state.wxId,
            members: state.members,
            selectedWxIds: [],
            all: true,
            displayLabels: ['@所有人'],
            panelMessageId,
            panelRef,
            ticketId,
            expiresAt: Date.now() + 10 * 60 * 1000,
        })
        await deliverRichCard(ctx, {
            html: '已选择 <b>@所有人</b>，请直接发送消息内容。',
            reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: `atx:${ticketId}`, style: 'danger'}]]},
        }, {edit: true})
        await ctx.answerCbQuery('请输入消息内容').catch(() => undefined)
    }

    private async handleAtPickerConfirm(ctx: Context, ticketId: string) {
        this.prunePendingAtState()
        const state = this.pendingAtPickers?.get(ticketId)
        if (!state || state.chatId !== ctx.chat?.id) {
            await ctx.answerCbQuery('选人面板已过期，请重新发送 /at').catch(() => undefined)
            return
        }
        const selectedWxIds = [...state.selected]
        if (selectedWxIds.length === 0) {
            await ctx.answerCbQuery('请先点击选择至少 1 位群成员').catch(() => undefined)
            return
        }
        this.pendingAtPickers?.delete(ticketId)
        const chosenLabels = state.members
            .filter(m => state.selected.has(m.wxId))
            .map(m => `@${m.name}`)
        const panelRef = extractCardMessageRef(ctx)
        const panelMessageId = panelRef?.messageId
        this.pendingAtPrompts ??= new Map()
        this.pendingAtPrompts.set(this.followPromptKey(ctx), {
            chatId: state.chatId,
            threadId: state.threadId,
            wxId: state.wxId,
            members: state.members,
            selectedWxIds,
            all: false,
            displayLabels: chosenLabels,
            panelMessageId,
            panelRef,
            ticketId,
            expiresAt: Date.now() + 10 * 60 * 1000,
        })
        await deliverRichCard(ctx, {
            html: `已选择 <b>${FormatUtils.escapeHtml(chosenLabels.join(' '))}</b>，请直接发送消息内容。`,
            reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: `atx:${ticketId}`, style: 'danger'}]]},
        }, {edit: true})
        await ctx.answerCbQuery('请输入消息内容').catch(() => undefined)
    }

    private async handleAtCancel(ctx: Context, ticketId: string) {
        this.pendingAtPickers?.delete(ticketId)
        this.pendingAtDisambiguations?.delete(ticketId)
        const key = this.followPromptKey(ctx)
        if (this.pendingAtPrompts?.get(key)?.ticketId === ticketId) {
            this.pendingAtPrompts.delete(key)
        }
        await dismissRichCard(ctx, '已取消 @ 群成员。')
        await ctx.answerCbQuery('已取消').catch(() => undefined)
    }

    private async handleAtDisambiguatePick(ctx: Context, ticketId: string, index: number) {
        this.prunePendingAtState()
        const state = this.pendingAtDisambiguations?.get(ticketId)
        if (!state || state.chatId !== ctx.chat?.id) {
            await ctx.answerCbQuery('确认已过期，请重新发送消息').catch(() => undefined)
            return
        }
        const picked = state.candidates[index]
        if (!picked) {
            await ctx.answerCbQuery('成员不存在').catch(() => undefined)
            return
        }
        const wxClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient
        const selfWxId = wxClient?.wxInfo?.wxid || ''
        const nextForced: ForcedMentionMatch[] = [
            ...state.forced,
            {spanStart: state.spanStart, spanEnd: state.spanEnd, member: picked},
        ]
        const resolved = resolveDirectGroupMentions(state.originalText, state.members, selfWxId, nextForced)
        if (resolved.status === 'ambiguous') {
            state.token = resolved.token
            state.spanStart = resolved.spanStart
            state.spanEnd = resolved.spanEnd
            state.candidates = resolved.candidates
            state.forced = nextForced
            state.expiresAt = Date.now() + 10 * 60 * 1000
            const card = this.buildAtDisambiguationCard(ticketId, resolved.token, resolved.candidates)
            await deliverRichCard(ctx, card, {edit: true})
            await ctx.answerCbQuery(`已选择 @${picked.name}，请继续确认下一个 @`).catch(() => undefined)
            return
        }
        this.pendingAtDisambiguations?.delete(ticketId)
        if (resolved.status === 'resolved') {
            this.dispatchWechatMentionMessage(state.chatId, state.threadId, state.wxId, state.sourceMessageId, resolved.text, resolved.at)
            await deliverRichCard(ctx, {
                html: `✅ 已发送并 @ <b>${FormatUtils.escapeHtml(resolved.displayLabels.join(' '))}</b>`,
            }, {edit: true})
            await ctx.answerCbQuery('已发送').catch(() => undefined)
            return
        }
        await ctx.answerCbQuery('解析失败，请重试').catch(() => undefined)
    }

    private async handleAtDisambiguateRaw(ctx: Context, ticketId: string) {
        this.prunePendingAtState()
        const state = this.pendingAtDisambiguations?.get(ticketId)
        if (!state || state.chatId !== ctx.chat?.id) {
            await ctx.answerCbQuery('确认已过期').catch(() => undefined)
            return
        }
        this.pendingAtDisambiguations?.delete(ticketId)
        const message: BaseMessage = {
            id: String(state.sourceMessageId || Date.now()),
            senderId: '',
            wxId: '',
            sender: '{me}',
            chatId: state.chatId,
            threadId: state.threadId,
            conversationWxId: state.wxId,
            content: state.originalText,
            type: 0,
        }
        TelegramBotClient.getSpyClient('wxClient').sendMessage(message)
        await deliverRichCard(ctx, {html: '✅ 已按原文本直接发送（未带 @ 提醒）。'}, {edit: true})
        await ctx.answerCbQuery('已发送原文本').catch(() => undefined)
    }

    private prunePendingRemarkPrompts(now = Date.now()) {
        if (!this.pendingRemarkPrompts) return
        for (const [key, entry] of this.pendingRemarkPrompts) {
            if (entry.expiresAt <= now) this.pendingRemarkPrompts.delete(key)
        }
        while (this.pendingRemarkPrompts.size > 50) {
            const oldest = this.pendingRemarkPrompts.keys().next().value
            if (!oldest) break
            this.pendingRemarkPrompts.delete(oldest)
        }
    }

    private async resolveFriendDisplayName(wxId: string): Promise<string> {
        try {
            const contact = await WxContactRepository.getInstance().getByUserName(wxId)
            if (contact?.remark || contact?.nickName) {
                return String(contact.remark || contact.nickName)
            }
        } catch {
            // Fall through to binding or wxId.
        }
        try {
            const bind = await this.bindGroupService.getBindingByWxId(wxId)
            if (bind?.alias || bind?.name) {
                return String(bind.alias || bind.name)
            }
        } catch {
            // Fall through to wxId.
        }
        return wxId
    }

    private async startRemarkPrompt(ctx: Context, wxId: string, displayName: string, replyOpts: any) {
        this.pendingRemarkPrompts ??= new Map()
        this.prunePendingRemarkPrompts()
        const key = this.followPromptKey(ctx)
        this.pendingRemarkPrompts.set(key, {
            wxId,
            displayName,
            expiresAt: Date.now() + 10 * 60 * 1000,
        })
        await ctx.reply(
            `请直接发送给 <b>${FormatUtils.escapeHtml(displayName)}</b> 设置的新备注（发送 <code>-</code> 清空备注）。`,
            {
                ...replyOpts,
                parse_mode: 'HTML',
                reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: 'pc:cancel', style: 'danger'} as any]]},
            },
        )
    }

    private async consumePendingRemarkPrompt(ctx: Context, rawText: string): Promise<boolean> {
        this.prunePendingRemarkPrompts()
        const key = this.followPromptKey(ctx)
        const pending = this.pendingRemarkPrompts?.get(key)
        if (!pending) return false
        const threadId = this.currentThread(ctx)
        const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
        const trimmed = rawText.trim()
        if (/^\/cancel(?:@[a-zA-Z0-9_]+)?$/i.test(trimmed)) {
            this.pendingRemarkPrompts.delete(key)
            await ctx.reply('已取消修改备注。', replyOpts)
            return true
        }
        if (trimmed.startsWith('/')) {
            this.pendingRemarkPrompts.delete(key)
            return false
        }
        this.pendingRemarkPrompts.delete(key)
        await this.applyFriendRemark(ctx, pending.wxId, trimmed, replyOpts)
        return true
    }

    private async handleRemarkCommand(ctx: Context, rawArgs: string) {
        const threadId = this.currentThread(ctx)
        const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
        if (!TelegramBotClient.getSpyClient('wxClient')?.hasLogin) {
            await ctx.reply(this.i18n.t('login.please_login_wx'), replyOpts)
            return
        }
        const bound = await this.bindGroupService.resolveTelegram(ctx.chat.id, threadId)
        let targetWxId = ''
        let remarkInput = rawArgs.trim()

        if (bound) {
            if (bound.type === 1 && isEditableRoomWxId(bound.wxId)) {
                await this.handleGroupPanelCommand(ctx, remarkInput ? `remark ${remarkInput}` : '')
                return
            }
            if (bound.type === 1 || !isEditableFriendWxId(bound.wxId)) {
                await ctx.reply('仅支持修改普通微信好友的备注（不支持公众号）。', replyOpts)
                return
            }
            targetWxId = bound.wxId
        } else if (remarkInput) {
            const firstSpace = remarkInput.search(/\s/)
            if (firstSpace > 0) {
                const candidate = remarkInput.slice(0, firstSpace).trim()
                if (isEditableFriendWxId(candidate)) {
                    targetWxId = candidate
                    remarkInput = remarkInput.slice(firstSpace + 1).trim()
                }
            } else if (isEditableFriendWxId(remarkInput)) {
                targetWxId = remarkInput
                remarkInput = ''
            }
        }

        if (!targetWxId) {
            await ctx.reply(
                '请在好友对应的 Telegram 群组中使用 <code>/remark 新备注</code>（传 <code>-</code> 清空），或直接发送 <code>/remark</code> 进入输入模式；\n也可在私聊中使用 <code>/remark 好友wxid 新备注</code>。',
                {...replyOpts, parse_mode: 'HTML'},
            )
            return
        }

        if (!remarkInput) {
            const displayName = await this.resolveFriendDisplayName(targetWxId)
            await this.startRemarkPrompt(ctx, targetWxId, displayName, replyOpts)
            return
        }

        this.pendingRemarkPrompts?.delete(this.followPromptKey(ctx))
        await this.applyFriendRemark(ctx, targetWxId, remarkInput, replyOpts)
    }

    private async applyFriendRemark(ctx: Context, targetWxId: string, rawRemark: string, replyOpts: any) {
        try {
            const result = await setWechatFriendRemark(targetWxId, rawRemark)
            let groupSynced = false
            const wxClient = TelegramBotClient.getSpyClient('wxClient')
            try {
                const wxContact = await wxClient?.client?.Contact?.find?.({id: targetWxId})
                if (wxContact?.sync) {
                    await wxContact.sync().catch(() => undefined)
                }
            } catch {
                // Best-effort puppet contact sync.
            }
            let syncedNickName = ''
            try {
                const repo = WxContactRepository.getInstance()
                const stored = await repo.getByUserName(targetWxId)
                if (stored) {
                    syncedNickName = String(stored.nickName || '').trim()
                    if (stored.remark !== result.remark) {
                        stored.remark = result.remark
                        await repo.createOrUpdate(stored)
                    }
                }
            } catch {
                // Best-effort local contact cache sync.
            }
            try {
                messageEvents.publish({type: 'contacts'})
            } catch {
                // Ignore if WebUI event bus is unavailable.
            }
            try {
                const bindItem = await this.bindGroupService.getBindingByWxId(targetWxId)
                if (bindItem && bindItem.type === 0) {
                    bindItem.alias = result.remark
                    if (syncedNickName) {
                        bindItem.name = syncedNickName
                    }
                    const isChatForumTopic = Boolean(bindItem.threadId && await ChatForumService.getInstance().isManagedForum(bindItem.chatId).catch(() => false))
                    const canSyncLegacy = !bindItem.threadId && !await this.bindGroupService.isManagedForum(bindItem.chatId)
                    if (isChatForumTopic || canSyncLegacy) {
                        const userMtpClient = TelegramBotClient.getSpyClient('userMTPClient')?.client
                        if (isChatForumTopic || userMtpClient) {
                            const telegramGroupOperateService = new TelegramGroupOperateService(this.bindGroupService, userMtpClient)
                            await telegramGroupOperateService.updateGroup(bindItem)
                            groupSynced = true
                        } else {
                            await this.bindGroupService.createOrUpdate(bindItem)
                        }
                    }
                }
            } catch (syncErr) {
                this.logger.warn('修改备注后同步 Telegram 群名称失败:', safeErrorDetails(syncErr))
            }

            const statusLine = result.remark
                ? `✅ 好友备注已更新为：<b>${FormatUtils.escapeHtml(result.remark)}</b>`
                : '✅ 已清空好友备注'
            const syncNote = groupSynced ? '\n已同步更新绑定的 Telegram 群名称。' : ''
            await ctx.reply(`${statusLine}${syncNote}`, {
                ...replyOpts,
                parse_mode: 'HTML',
            })
        } catch (e: any) {
            const msg = e instanceof FriendRemarkError ? e.message : String(e?.message || e)
            this.logger.warn('修改好友备注失败:', safeErrorDetails(e))
            await ctx.reply(`修改好友备注失败：${FormatUtils.escapeHtml(msg)}`, {
                ...replyOpts,
                parse_mode: 'HTML',
            })
        }
    }

    private prunePendingGroupNickPrompts(now = Date.now()) {
        if (!this.pendingGroupNickPrompts) return
        for (const [key, entry] of this.pendingGroupNickPrompts) {
            if (entry.expiresAt <= now) this.pendingGroupNickPrompts.delete(key)
        }
        while (this.pendingGroupNickPrompts.size > 50) {
            const oldest = this.pendingGroupNickPrompts.keys().next().value
            if (!oldest) break
            this.pendingGroupNickPrompts.delete(oldest)
        }
    }

    private async resolveGroupDisplayName(chatRoomId: string): Promise<string> {
        try {
            const bound = await this.bindGroupService.getBindingByWxId(chatRoomId)
            const name = String(bound?.name || bound?.alias || '').trim()
            if (name) return name
        } catch {
            // Fall back to chatRoomId.
        }
        return chatRoomId
    }

    private async startGroupNickPrompt(ctx: Context, chatRoomId: string, groupName: string, replyOpts: any) {
        this.pendingGroupNickPrompts ??= new Map()
        this.prunePendingGroupNickPrompts()
        const key = this.followPromptKey(ctx)
        this.pendingGroupNickPrompts.set(key, {
            chatRoomId,
            groupName,
            expiresAt: Date.now() + 10 * 60 * 1000,
        })
        await ctx.reply(
            `请直接发送你在群 <b>${FormatUtils.escapeHtml(groupName)}</b> 内的新昵称（发送 <code>-</code> 清空自定义昵称）。`,
            {
                ...replyOpts,
                parse_mode: 'HTML',
                reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: 'pc:cancel', style: 'danger'} as any]]},
            },
        )
    }

    private async consumePendingGroupNickPrompt(ctx: Context, rawText: string): Promise<boolean> {
        this.prunePendingGroupNickPrompts()
        const key = this.followPromptKey(ctx)
        const pending = this.pendingGroupNickPrompts?.get(key)
        if (!pending) return false
        const threadId = this.currentThread(ctx)
        const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
        const trimmed = rawText.trim()
        if (/^\/cancel(?:@[a-zA-Z0-9_]+)?$/i.test(trimmed)) {
            this.pendingGroupNickPrompts.delete(key)
            await ctx.reply('已取消修改群内昵称。', replyOpts)
            return true
        }
        if (trimmed.startsWith('/')) {
            this.pendingGroupNickPrompts.delete(key)
            return false
        }
        this.pendingGroupNickPrompts.delete(key)
        await this.applyGroupNickname(ctx, pending.chatRoomId, pending.groupName, trimmed, replyOpts)
        return true
    }

    private async handleGroupNickCommand(ctx: Context, rawArgs: string) {
        const threadId = this.currentThread(ctx)
        const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
        if (!TelegramBotClient.getSpyClient('wxClient')?.hasLogin) {
            await ctx.reply(this.i18n.t('login.please_login_wx'), replyOpts)
            return
        }
        const bound = await this.bindGroupService.resolveTelegram(ctx.chat.id, threadId)
        let targetRoomId = ''
        let nickInput = rawArgs.trim()

        if (bound) {
            if (bound.type !== 1 || !isEditableGroupChatId(bound.wxId)) {
                await ctx.reply('仅支持在微信群聊对应的 Telegram 群组/话题中修改自己在群内的昵称。', replyOpts)
                return
            }
            targetRoomId = bound.wxId
        } else if (nickInput) {
            const firstSpace = nickInput.search(/\s/)
            if (firstSpace > 0) {
                const candidate = nickInput.slice(0, firstSpace).trim()
                if (isEditableGroupChatId(candidate)) {
                    targetRoomId = candidate
                    nickInput = nickInput.slice(firstSpace + 1).trim()
                }
            } else if (isEditableGroupChatId(nickInput)) {
                targetRoomId = nickInput
                nickInput = ''
            }
        }

        if (!targetRoomId) {
            await ctx.reply(
                '请在微信群聊对应的 Telegram 群组/话题中使用 <code>/nick 新昵称</code>（传 <code>-</code> 清空），或直接发送 <code>/nick</code> 进入输入模式；\n也可在私聊中使用 <code>/nick 群ID@chatroom 新昵称</code>。',
                {...replyOpts, parse_mode: 'HTML'},
            )
            return
        }

        const groupName = await this.resolveGroupDisplayName(targetRoomId)
        if (!nickInput) {
            await this.startGroupNickPrompt(ctx, targetRoomId, groupName, replyOpts)
            return
        }

        this.pendingGroupNickPrompts?.delete(this.followPromptKey(ctx))
        await this.applyGroupNickname(ctx, targetRoomId, groupName, nickInput, replyOpts)
    }

    private async applyGroupNickname(ctx: Context, chatRoomId: string, groupName: string, rawNickname: string, replyOpts: any) {
        try {
            const result = await setWechatGroupNickname(chatRoomId, rawNickname)
            const wxClient = TelegramBotClient.getSpyClient('wxClient')
            try {
                const wxRoom = await wxClient?.client?.Room?.find?.({id: chatRoomId})
                if (wxRoom?.sync) {
                    await wxRoom.sync().catch(() => undefined)
                }
            } catch {
                // Best-effort puppet room sync.
            }
            try {
                messageEvents.publish({type: 'contacts'})
            } catch {
                // Ignore if WebUI event bus is unavailable.
            }

            const statusLine = result.nickname
                ? `✅ 已将你在群 <b>${FormatUtils.escapeHtml(groupName)}</b> 内的昵称修改为：<b>${FormatUtils.escapeHtml(result.nickname)}</b>`
                : `✅ 已清空你在群 <b>${FormatUtils.escapeHtml(groupName)}</b> 内的自定义昵称（恢复为默认微信昵称）`
            await ctx.reply(statusLine, {
                ...replyOpts,
                parse_mode: 'HTML',
            })
        } catch (e: any) {
            const msg = e instanceof GroupNicknameError ? e.message : String(e?.message || e)
            this.logger.warn('修改群内昵称失败:', safeErrorDetails(e))
            await ctx.reply(`修改群内昵称失败：${FormatUtils.escapeHtml(msg)}`, {
                ...replyOpts,
                parse_mode: 'HTML',
            })
        }
    }

    private async executeGroupManageAction(
        kind: 'group_remark' | 'group_name' | 'group_announce' | 'group_nick',
        roomWxId: string,
        rawValue: string,
    ): Promise<{
        ok: boolean
        statusLine?: string
        errorMessage?: string
        overrides?: {actualName?: string; remark?: string; myNick?: string; announcement?: string}
    }> {
        try {
            let statusLine = ''
            let newRemark: string | undefined
            let newName: string | undefined
            let newNick: string | undefined
            let newAnnouncement: string | undefined
            const cachedOwnerDep = {
                getCachedOwner: async (id: string) => {
                    const rooms = await WxRoomRepository.getInstance().getAll().catch(() => [])
                    return rooms.find(r => r.chatroomId === id)?.chatRoomOwner || ''
                },
            }
            if (kind === 'group_remark') {
                const res = await setWechatGroupRemark(roomWxId, rawValue)
                newRemark = res.remark
                statusLine = res.remark
                    ? `✅ 群备注已更新为：<b>${FormatUtils.escapeHtml(res.remark)}</b>`
                    : '✅ 已清空群备注'
            } else if (kind === 'group_name') {
                const res = await setWechatGroupName(roomWxId, rawValue, cachedOwnerDep)
                newName = res.name
                statusLine = `✅ 群实际名称已更新为：<b>${FormatUtils.escapeHtml(res.name)}</b>`
            } else if (kind === 'group_announce') {
                const res = await setWechatGroupAnnouncement(roomWxId, rawValue, cachedOwnerDep)
                newAnnouncement = res.announcement
                statusLine = res.announcement
                    ? `✅ 群公告已发布：<b>${FormatUtils.escapeHtml(res.announcement.slice(0, 120))}${res.announcement.length > 120 ? '…' : ''}</b>`
                    : '✅ 已清空群公告'
            } else {
                const res = await setWechatGroupSelfNickname(roomWxId, rawValue)
                newNick = res.nickname
                statusLine = res.nickname
                    ? `✅ 我在本群的昵称已更新为：<b>${FormatUtils.escapeHtml(res.nickname)}</b>`
                    : '✅ 已清空我在本群的昵称'
            }

            let groupSynced = false
            if (kind === 'group_remark' || kind === 'group_name') {
                const wxClient = TelegramBotClient.getSpyClient('wxClient')
                try {
                    const wxRoom = await wxClient?.client?.Room?.find?.({id: roomWxId})
                    if (wxRoom?.sync) await wxRoom.sync().catch(() => undefined)
                } catch {
                    // Best-effort puppet room sync.
                }
                try {
                    const bindItem = await this.bindGroupService.getBindingByWxId(roomWxId)
                    if (bindItem && bindItem.type === 1) {
                        if (newRemark !== undefined) bindItem.alias = newRemark
                        if (newName !== undefined) bindItem.name = newName
                        const isChatForumTopic = Boolean(bindItem.threadId && await ChatForumService.getInstance().isManagedForum(bindItem.chatId).catch(() => false))
                        const canSyncTgGroup = !bindItem.threadId && !await this.bindGroupService.isManagedForum(bindItem.chatId)
                        const userMtpClient = canSyncTgGroup ? TelegramBotClient.getSpyClient('userMTPClient')?.client : undefined
                        if (isChatForumTopic || userMtpClient) {
                            const telegramGroupOperateService = new TelegramGroupOperateService(this.bindGroupService, userMtpClient)
                            await telegramGroupOperateService.updateGroup(bindItem)
                            groupSynced = true
                        } else {
                            await this.bindGroupService.createOrUpdate(bindItem)
                        }
                    }
                } catch (syncErr) {
                    this.logger?.warn('修改群信息后同步 Telegram 群名称失败:', safeErrorDetails(syncErr))
                }
                try {
                    messageEvents.publish({type: 'contacts'})
                } catch {
                    // Ignore if WebUI event bus is unavailable.
                }
            }

            const syncNote = groupSynced ? '\n已同步更新绑定的 Telegram 群名称。' : ''
            return {
                ok: true,
                statusLine: `${statusLine}${syncNote}`,
                overrides: {
                    ...(newName !== undefined ? {actualName: newName} : {}),
                    ...(newRemark !== undefined ? {remark: newRemark} : {}),
                    ...(newNick !== undefined ? {myNick: newNick} : {}),
                    ...(newAnnouncement !== undefined ? {announcement: newAnnouncement} : {}),
                },
            }
        } catch (e: any) {
            const msg = e instanceof GroupManageError ? e.message : String(e?.message || e)
            this.logger?.warn('修改微信群信息失败:', safeErrorDetails(e))
            return {ok: false, errorMessage: msg}
        }
    }

    private prunePendingGroupManagePrompts(now = Date.now()) {
        if (!this.pendingGroupManagePrompts) return
        for (const [k, v] of this.pendingGroupManagePrompts) {
            if (v.expiresAt <= now) this.pendingGroupManagePrompts.delete(k)
        }
        while (this.pendingGroupManagePrompts.size > 50) {
            const oldest = this.pendingGroupManagePrompts.keys().next().value
            if (!oldest) break
            this.pendingGroupManagePrompts.delete(oldest)
        }
    }

    private async buildGroupPanelCard(
        binding: BindGroup,
        statusBanner?: string,
        overrides?: {actualName?: string; remark?: string; myNick?: string; announcement?: string},
    ): Promise<{html: string; reply_markup: {inline_keyboard: Array<Array<Record<string, unknown>>>}}> {
        const roomWxId = binding.wxId
        let actualName = overrides?.actualName !== undefined ? overrides.actualName : String(binding.name || '').trim()
        let remark = overrides?.remark !== undefined ? overrides.remark : String(binding.alias || '').trim()
        let cachedOwner = ''
        try {
            const rooms = await WxRoomRepository.getInstance().getAll()
            const stored = rooms.find(r => r.chatroomId === roomWxId)
            if (overrides?.actualName === undefined && stored?.nickName) actualName = stored.nickName
            if (overrides?.remark === undefined && stored?.remark !== undefined && !remark) remark = String(stored.remark || '').trim()
            if (stored?.chatRoomOwner) cachedOwner = stored.chatRoomOwner
        } catch {
            // Fall back to binding metadata.
        }

        const roomInfo = await getWechatRoomManagementInfo(roomWxId, {
            getCachedOwner: async () => cachedOwner,
        }).catch(() => null)
        if (overrides?.actualName === undefined && roomInfo?.name) actualName = roomInfo.name
        const isOwner = Boolean(roomInfo?.isOwner)
        const isAdmin = Boolean(roomInfo?.isAdmin)
        const announcement = overrides?.announcement !== undefined
            ? overrides.announcement
            : (roomInfo?.announcement || '')

        let myNick = overrides?.myNick !== undefined ? overrides.myNick : ''
        if (overrides?.myNick === undefined) {
            try {
                const wxClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient | undefined
                const selfWxId = wxClient?.wxInfo?.wxid || ''
                if (selfWxId) {
                    const members = await this.getDirectoryMembers().members(roomWxId).catch(() => [] as GroupMember[])
                    const me = members.find(m => m.wxId === selfWxId)
                    myNick = String(me?.displayName || '').trim()
                }
            } catch {
                // Best-effort own group nickname lookup.
            }
        }

        const displayTitle = remark || actualName || roomWxId
        const roleLabel = isOwner ? '群主' : isAdmin ? '群管理员' : '普通成员'
        const sections: string[] = [
            `<b>${FormatUtils.escapeHtml(displayTitle)} · 微信群管理</b>`,
        ]
        if (statusBanner) {
            sections.push(`<blockquote>${statusBanner}</blockquote>`)
        }
        const metaLines = [
            `群实际名称：<code>${FormatUtils.escapeHtml(actualName || '未命名群聊')}</code>`,
            `群备注：<code>${FormatUtils.escapeHtml(remark || '未设置')}</code>`,
            `我的群昵称：<code>${FormatUtils.escapeHtml(myNick || '默认微信昵称')}</code>`,
            `我的身份：<code>${roleLabel}</code>`,
            ...(announcement ? [`群公告：${FormatUtils.escapeHtml(announcement.slice(0, 120))}${announcement.length > 120 ? '…' : ''}`] : []),
            `微信群 ID：<code>${FormatUtils.escapeHtml(roomWxId)}</code>`,
        ]
        sections.push(metaLines.join('\n'))
        sections.push(isAdmin
            ? '<i>你是群主/管理员，可修改群名和群公告；所有成员均可 @ 成员、改群备注/群昵称或邀请好友进群。</i>'
            : '<i>改群名和群公告仅限群主或群管理员操作；你仍可 @ 成员、改群备注/群昵称或邀请好友进群。</i>')

        const rows: Array<Array<Record<string, unknown>>> = []
        rows.push([
            {text: '👥 点选 @ 群成员', callback_data: 'gm:at'},
            {text: '➕ 邀请好友进群', callback_data: 'gm:invite'},
        ])
        rows.push([
            {text: '✏️ 改群备注', callback_data: 'gm:remark'},
            {text: '🪪 改我的群昵称', callback_data: 'gm:nick'},
        ])
        if (isAdmin) {
            rows.push([
                {text: '🏷 改群实际名称', callback_data: 'gm:name'},
                {text: '📢 改群公告', callback_data: 'gm:announce'},
            ])
        }
        rows.push([
            {text: '🔄 刷新信息', callback_data: 'gm:refresh'},
            {text: '🚪 退出群聊', callback_data: 'gm:quit', style: 'danger'},
        ])
        return {
            html: sections.join('\n\n'),
            reply_markup: {inline_keyboard: rows},
        }
    }

    private async handleGroupPanelCommand(ctx: Context, rawArgs: string): Promise<void> {
        const threadId = this.currentThread(ctx)
        const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
        if (!TelegramBotClient.getSpyClient('wxClient')?.hasLogin) {
            await ctx.reply(this.i18n.t('login.please_login_wx'), replyOpts)
            return
        }
        const bound = await this.bindGroupService.resolveTelegram(ctx.chat.id, threadId)
        if (!bound?.wxId) {
            await ctx.reply('请在已绑定的微信群或好友聊天中使用 /group（创建新群请使用 /creategroup）。', replyOpts)
            return
        }
        // In a 1-on-1 friend chat, show a clean rich friend management card with remark & delete actions.
        if (bound.type === 0 && isEditableFriendWxId(bound.wxId)) {
            const displayName = await this.resolveFriendDisplayName(bound.wxId)
            const remarkCb = buildRemarkCallbackData(bound.wxId)
            const deleteCb = this.getGroupActionHandler().createDeleteFriendCallback(
                ctx.chat.id,
                bound.wxId,
                displayName,
                threadId,
                ctx.from?.id,
            )
            const actionRow: Array<Record<string, unknown>> = []
            if (remarkCb) actionRow.push({text: '✏️ 修改好友备注', callback_data: remarkCb})
            if (deleteCb) actionRow.push({text: '🗑 删除好友', callback_data: deleteCb, style: 'danger'})
            await deliverRichCard(ctx, {
                html: [
                    `<b>${FormatUtils.escapeHtml(displayName)} · 好友管理</b>`,
                    [
                        `当前备注：<code>${FormatUtils.escapeHtml(bound.alias || '未设置')}</code>`,
                        `微信 ID：<code>${FormatUtils.escapeHtml(bound.wxId)}</code>`,
                    ].join('\n'),
                    '<i>点击下方按钮可修改好友备注，或在二次确认后删除该微信好友。</i>',
                ].join('\n\n'),
                ...(actionRow.length ? {reply_markup: {inline_keyboard: [actionRow]}} : {}),
            }, {threadId})
            return
        }
        if (bound.type !== 1 || !isEditableRoomWxId(bound.wxId)) {
            await ctx.reply('当前聊天不支持群管理面板（请在已绑定的微信群中使用）。', replyOpts)
            return
        }

        const args = rawArgs.trim()
        if (args) {
            if (/^(invite|邀请)$/i.test(args)) {
                const members = await this.getDirectoryMembers().members(bound.wxId).catch(() => [] as GroupMember[])
                const existing = new Set(members.map(m => m.wxId))
                await this.getGroupActionHandler().openInviteMemberPicker(
                    ctx,
                    bound.wxId,
                    bound.alias || bound.name || bound.wxId,
                    existing,
                    threadId,
                    false,
                )
                return
            }
            if (/^(quit|退群|退出)$/i.test(args)) {
                const groupTitle = bound.alias || bound.name || bound.wxId
                await deliverRichCard(ctx, {
                    html: [
                        '<b>⚠️ 确认退出微信群聊？</b>',
                        `目标群聊：<b>${FormatUtils.escapeHtml(groupTitle)}</b>\n微信群 ID：<code>${FormatUtils.escapeHtml(bound.wxId)}</code>`,
                        '<i>退出后将无法再接收该群消息且不可撤销；本地绑定关系会同步解除，Telegram 已有历史记录不会被删除。</i>',
                    ].join('\n\n'),
                    reply_markup: {
                        inline_keyboard: [[
                            {text: '⚠️ 确认退出群聊', callback_data: 'gm:quit_confirm', style: 'danger'},
                            {text: '取消', callback_data: 'gm:cancel'},
                        ]],
                    },
                }, {threadId})
                return
            }
            if (/^(announce|公告)$/i.test(args)) {
                try {
                    await assertWechatRoomAdmin(bound.wxId, '修改群公告')
                } catch (e: any) {
                    const msg = e instanceof GroupManageError ? e.message : String(e?.message || e)
                    await ctx.reply(`❌ ${FormatUtils.escapeHtml(msg)}`, {...replyOpts, parse_mode: 'HTML'})
                    return
                }
                const key = this.followPromptKey(ctx)
                this.pendingGroupManagePrompts ??= new Map()
                this.prunePendingGroupManagePrompts()
                this.pendingGroupManagePrompts.set(key, {
                    kind: 'group_announce',
                    roomWxId: bound.wxId,
                    expiresAt: Date.now() + 10 * 60 * 1000,
                })
                await deliverRichCard(ctx, {
                    html: [
                        '<b>📢 修改群公告</b>',
                        '请直接发送新的群公告内容（发送 <code>-</code> 清空，仅群主/管理员可操作）。',
                        `<i>目标群：${FormatUtils.escapeHtml(bound.alias || bound.name || bound.wxId)}</i>`,
                    ].join('\n\n'),
                    reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: 'pc:cancel', style: 'danger'}]]},
                }, {threadId})
                return
            }
            const m = args.match(/^(remark|备注|name|群名|announce|公告|nick|群昵称)\s+([\s\S]+)$/i)
            if (m) {
                const kw = m[1].toLowerCase()
                const val = m[2].trim()
                const kind: 'group_remark' | 'group_name' | 'group_announce' | 'group_nick' =
                    (kw === 'remark' || kw === '备注') ? 'group_remark'
                        : (kw === 'name' || kw === '群名') ? 'group_name'
                            : (kw === 'announce' || kw === '公告') ? 'group_announce'
                                : 'group_nick'
                const outcome = await this.executeGroupManageAction(kind, bound.wxId, val)
                if (outcome.ok && outcome.statusLine) {
                    const refreshed = await this.bindGroupService.resolveTelegram(ctx.chat.id, threadId) || bound
                    const card = await this.buildGroupPanelCard(refreshed, outcome.statusLine, outcome.overrides)
                    await deliverRichCard(ctx, card, {threadId})
                } else {
                    await ctx.reply(`❌ 操作失败：${FormatUtils.escapeHtml(outcome.errorMessage || '未知错误')}`, {...replyOpts, parse_mode: 'HTML'})
                }
                return
            }
        }

        const card = await this.buildGroupPanelCard(bound)
        await deliverRichCard(ctx, card, {threadId})
    }

    private async handleGroupPanelCallback(
        ctx: Context,
        action: 'at' | 'remark' | 'name' | 'announce' | 'nick' | 'invite' | 'quit' | 'quit_confirm' | 'refresh' | 'cancel',
    ): Promise<void> {
        const threadId = this.currentThread(ctx)
        const wxClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient | undefined
        if (!wxClient?.hasLogin) {
            await ctx.answerCbQuery(this.i18n.t('login.please_login_wx'), {show_alert: true}).catch(() => undefined)
            return
        }
        const bound = await this.bindGroupService.resolveTelegram(ctx.chat.id, threadId)
        if (!bound || bound.type !== 1 || !isEditableRoomWxId(bound.wxId)) {
            await ctx.answerCbQuery('当前聊天未绑定微信群', {show_alert: true}).catch(() => undefined)
            return
        }
        const key = this.followPromptKey(ctx)
        if (action === 'at') {
            this.pendingGroupManagePrompts?.delete(key)
            const selfWxId = wxClient.wxInfo?.wxid || ''
            let members: GroupMember[]
            try {
                members = await this.getDirectoryMembers().members(bound.wxId)
            } catch {
                await ctx.answerCbQuery('获取群成员失败，请稍后重试', {show_alert: true}).catch(() => undefined)
                return
            }
            const selectable = memberSelectableList(members, selfWxId)
            if (selectable.length === 0) {
                await ctx.answerCbQuery('当前群没有其他可 @ 的成员', {show_alert: true}).catch(() => undefined)
                return
            }
            await this.openAtPicker(ctx, bound.wxId, selectable, '', threadId ? {message_thread_id: threadId} : {}, bound.id)
            await ctx.answerCbQuery('点选成员后直接发消息即可').catch(() => undefined)
            return
        }
        if (action === 'invite') {
            this.pendingGroupManagePrompts?.delete(key)
            const members = await this.getDirectoryMembers().members(bound.wxId).catch(() => [] as GroupMember[])
            const existing = new Set(members.map(m => m.wxId))
            const opened = await this.getGroupActionHandler().openInviteMemberPicker(
                ctx,
                bound.wxId,
                bound.alias || bound.name || bound.wxId,
                existing,
                threadId,
                true,
            )
            if (opened) await ctx.answerCbQuery('请选择要邀请进群的好友').catch(() => undefined)
            return
        }
        if (action === 'quit') {
            this.pendingGroupManagePrompts?.delete(key)
            const groupTitle = bound.alias || bound.name || bound.wxId
            await deliverRichCard(ctx, {
                html: [
                    '<b>⚠️ 确认退出微信群聊？</b>',
                    `目标群聊：<b>${FormatUtils.escapeHtml(groupTitle)}</b>\n微信群 ID：<code>${FormatUtils.escapeHtml(bound.wxId)}</code>`,
                    '<i>退出后将无法再接收该群消息且不可撤销；本地绑定关系会同步解除，Telegram 已有历史记录不会被删除。</i>',
                ].join('\n\n'),
                reply_markup: {
                    inline_keyboard: [[
                        {text: '⚠️ 确认退出群聊', callback_data: 'gm:quit_confirm', style: 'danger'},
                        {text: '❌ 取消并返回', callback_data: 'gm:cancel'},
                    ]],
                },
            }, {edit: true, threadId})
            await ctx.answerCbQuery('请再次确认退出群聊').catch(() => undefined)
            return
        }
        if (action === 'quit_confirm') {
            this.pendingGroupManagePrompts?.delete(key)
            await ctx.answerCbQuery('正在退出群聊…').catch(() => undefined)
            try {
                await quitWechatGroup(bound.wxId)
                await WxRoomRepository.getInstance().deleteByChatroomId(bound.wxId).catch(() => undefined)
                await this.bindGroupService.removeByChatIdOrWxId(bound.chatId, bound.wxId).catch(() => undefined)
                try {messageEvents.publish({type: 'contacts'})} catch { /* ignore */ }
                const groupTitle = bound.alias || bound.name || bound.wxId
                await deliverRichCard(ctx, {
                    html: [
                        '<b>✅ 已退出微信群聊</b>',
                        `群聊：<code>${FormatUtils.escapeHtml(groupTitle)}</code> (<code>${FormatUtils.escapeHtml(bound.wxId)}</code>)`,
                        '<i>已清理本地群缓存并解除绑定，Telegram 历史消息未删除。</i>',
                    ].join('\n\n'),
                    reply_markup: {inline_keyboard: []},
                }, {edit: true, threadId})
            } catch (e: any) {
                const msg = e instanceof GroupManageError ? e.message : String(e?.message || e)
                await deliverRichCard(ctx, {
                    html: `<b>❌ 退出群聊失败</b>\n\n${FormatUtils.escapeHtml(msg)}`,
                    reply_markup: {inline_keyboard: [[{text: '返回群管理', callback_data: 'gm:cancel'}]]},
                }, {edit: true, threadId})
            }
            return
        }
        if (action === 'cancel' || action === 'refresh') {
            this.pendingGroupManagePrompts?.delete(key)
            let banner: string | undefined
            let overrides: {actualName?: string; remark?: string; myNick?: string} | undefined
            if (action === 'refresh') {
                try {
                    const synced = await syncSingleWechatRoom(bound.wxId)
                    await this.getDirectoryMembers().members(bound.wxId, true).catch(() => undefined)
                    if (synced.room) {
                        bound.name = synced.room.nickName || bound.name
                        bound.alias = synced.room.remark
                        if (synced.room.smallHeadImgUrl) bound.avatarLink = synced.room.smallHeadImgUrl
                        await this.bindGroupService.createOrUpdate(bound).catch(() => undefined)
                        overrides = {actualName: synced.room.nickName, remark: synced.room.remark}
                    }
                    banner = `<i>已从微信同步最新群信息（群成员 ${synced.members.memberCount} 人）</i>`
                } catch {
                    banner = '<i>已刷新群信息</i>'
                }
            }
            const card = await this.buildGroupPanelCard(bound, banner, overrides)
            await deliverRichCard(ctx, card, {edit: true, threadId})
            await ctx.answerCbQuery(action === 'refresh' ? '已刷新' : '已取消').catch(() => undefined)
            return
        }

        if (action === 'name' || action === 'announce') {
            try {
                await assertWechatRoomAdmin(bound.wxId, action === 'name' ? '修改群名称' : '修改群公告', {
                    getCachedOwner: async (id: string) => {
                        const rooms = await WxRoomRepository.getInstance().getAll().catch(() => [])
                        return rooms.find(r => r.chatroomId === id)?.chatRoomOwner || ''
                    },
                })
            } catch (e: any) {
                const msg = e instanceof GroupManageError ? e.message : String(e?.message || e)
                await ctx.answerCbQuery(msg, {show_alert: true}).catch(() => undefined)
                return
            }
        }

        const kindMap = {
            remark: {kind: 'group_remark' as const, title: '✏️ 修改群备注', hint: '请直接发送新的群备注（发送 <code>-</code> 清空，仅自己可见）。'},
            name: {kind: 'group_name' as const, title: '🏷 修改群实际名称', hint: '请直接发送新的群实际名称（群内所有人可见，仅群主/管理员可改）。'},
            announce: {kind: 'group_announce' as const, title: '📢 修改群公告', hint: '请直接发送新的群公告内容（发送 <code>-</code> 清空，仅群主/管理员可改）。'},
            nick: {kind: 'group_nick' as const, title: '🪪 修改我的群昵称', hint: '请直接发送你在本群的新昵称（发送 <code>-</code> 恢复默认）。'},
        }[action]

        this.pendingGroupManagePrompts ??= new Map()
        this.prunePendingGroupManagePrompts()
        const panelMessageId = Number((ctx.callbackQuery?.message as any)?.message_id || 0) || undefined
        this.pendingGroupManagePrompts.set(key, {
            kind: kindMap.kind,
            roomWxId: bound.wxId,
            panelMessageId,
            expiresAt: Date.now() + 10 * 60 * 1000,
        })

        const groupTitle = bound.alias || bound.name || bound.wxId
        await deliverRichCard(ctx, {
            html: [
                `<b>${kindMap.title}</b>`,
                kindMap.hint,
                `<i>目标群：${FormatUtils.escapeHtml(groupTitle)}</i>`,
            ].join('\n\n'),
            reply_markup: {inline_keyboard: [[{text: '❌ 取消并返回', callback_data: 'gm:cancel', style: 'danger'}]]},
        }, {edit: true, threadId})
        await ctx.answerCbQuery('请在输入框发送新内容').catch(() => undefined)
    }

    private async consumePendingGroupManagePrompt(ctx: Context, rawText: string): Promise<boolean> {
        this.prunePendingGroupManagePrompts()
        const key = this.followPromptKey(ctx)
        const pending = this.pendingGroupManagePrompts?.get(key)
        if (!pending) return false
        const threadId = this.currentThread(ctx)
        const trimmed = rawText.trim()
        if (/^\/cancel(?:@[a-zA-Z0-9_]+)?$/i.test(trimmed)) {
            this.pendingGroupManagePrompts.delete(key)
            const bound = await this.bindGroupService.resolveTelegram(ctx.chat.id, threadId)
            if (bound?.type === 1 && pending.panelMessageId) {
                const card = await this.buildGroupPanelCard(bound)
                await deliverRichCard(ctx, card, {edit: true, messageId: pending.panelMessageId, threadId})
            }
            return true
        }
        if (trimmed.startsWith('/')) {
            this.pendingGroupManagePrompts.delete(key)
            return false
        }
        this.pendingGroupManagePrompts.delete(key)
        const outcome = await this.executeGroupManageAction(pending.kind, pending.roomWxId, trimmed)
        const bound = await this.bindGroupService.resolveTelegram(ctx.chat.id, threadId)
        if (bound?.type === 1 && isEditableRoomWxId(bound.wxId)) {
            const banner = outcome.ok && outcome.statusLine
                ? outcome.statusLine
                : `❌ 操作失败：${FormatUtils.escapeHtml(outcome.errorMessage || '未知错误')}`
            const card = await this.buildGroupPanelCard(bound, banner, outcome.ok ? outcome.overrides : undefined)
            await deliverRichCard(ctx, card, {
                edit: Boolean(pending.panelMessageId),
                messageId: pending.panelMessageId,
                threadId,
            })
        } else if (outcome.ok && outcome.statusLine) {
            await deliverRichCard(ctx, {html: outcome.statusLine}, {threadId})
        } else {
            await ctx.reply(`❌ 操作失败：${FormatUtils.escapeHtml(outcome.errorMessage || '未知错误')}`, {
                ...(threadId ? {message_thread_id: threadId} : {}),
                parse_mode: 'HTML',
            })
        }
        return true
    }

    private followPromptKey(ctx: Context): string {
        return `${ctx.chat?.id || 0}:${this.currentThread(ctx) || 0}`
    }

    private prunePendingOfficialFollows(now = Date.now()) {
        if (this.pendingOfficialFollows) {
            for (const [id, entry] of this.pendingOfficialFollows) {
                if (entry.expiresAt <= now) this.pendingOfficialFollows.delete(id)
            }
            while (this.pendingOfficialFollows.size > 50) {
                const oldest = this.pendingOfficialFollows.keys().next().value
                if (!oldest) break
                this.pendingOfficialFollows.delete(oldest)
            }
        }
        if (this.pendingFollowPrompts) {
            for (const [key, expiresAt] of this.pendingFollowPrompts) {
                if (expiresAt <= now) this.pendingFollowPrompts.delete(key)
            }
        }
    }

    private async consumePendingFollowPrompt(
        ctx: Context,
        input: {text?: string; photos?: Array<{file_id: string}>; document?: {file_id: string}},
    ): Promise<boolean> {
        this.prunePendingOfficialFollows()
        const key = this.followPromptKey(ctx)
        if (!this.pendingFollowPrompts?.has(key)) return false
        const threadId = this.currentThread(ctx)
        const replyOpts: any = threadId ? {message_thread_id: threadId} : {}

        if (input.text !== undefined) {
            const trimmed = input.text.trim()
            if (/^\/cancel(?:@[a-zA-Z0-9_]+)?$/i.test(trimmed)) {
                this.pendingFollowPrompts.delete(key)
                await ctx.reply('已取消扫码关注。', replyOpts)
                return true
            }
            if (/^https?:\/\/\S+$/i.test(trimmed)) {
                this.pendingFollowPrompts.delete(key)
                await this.handleFollowOfficialCommand(ctx, trimmed)
                return true
            }
            // Non-URL command or other text: do not hijack unrelated commands.
            if (trimmed.startsWith('/')) {
                this.pendingFollowPrompts.delete(key)
                return false
            }
            await ctx.reply('请发送公众号二维码图片或二维码链接。', {
                ...replyOpts,
                reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: 'pc:cancel', style: 'danger'} as any]]},
            })
            return true
        }

        if (input.photos?.length || input.document) {
            this.pendingFollowPrompts.delete(key)
            await this.handleFollowOfficialCommand(ctx, '', input.photos, input.document)
            return true
        }
        return false
    }

    private async handleFollowOfficialCommand(
        ctx: Context,
        rawArgs: string,
        attachedPhotos?: Array<{file_id: string}>,
        attachedDoc?: {file_id: string},
    ) {
        const threadId = this.currentThread(ctx)
        const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
        if (!TelegramBotClient.getSpyClient('wxClient')?.hasLogin) {
            await ctx.reply(this.i18n.t('login.please_login_wx'), replyOpts)
            return
        }

        const replyMsg = (ctx.message as any)?.reply_to_message
        const photos = attachedPhotos?.length ? attachedPhotos : replyMsg?.photo
        const replyDoc = attachedDoc || (!photos?.length && replyMsg?.document?.mime_type?.startsWith('image/') ? replyMsg.document : undefined)

        const trimmedArgs = rawArgs.trim()
        const urlMatch = trimmedArgs.match(/^(https?:\/\/\S+)$/i)
        const qrUrl = urlMatch ? urlMatch[1].trim() : ''

        if (!qrUrl && !photos?.length && !replyDoc) {
            this.pendingFollowPrompts ??= new Map()
            this.prunePendingOfficialFollows()
            this.pendingFollowPrompts.set(this.followPromptKey(ctx), Date.now() + 10 * 60 * 1000)
            await ctx.reply(
                '请直接发送公众号二维码图片或二维码链接（支持截图）。\n也可以回复已有二维码图片并发送 /follow，或直接发送 <code>/follow 二维码链接</code>。',
                {
                    ...replyOpts,
                    parse_mode: 'HTML',
                    reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: 'pc:cancel', style: 'danger'} as any]]},
                },
            )
            return
        }

        this.pendingFollowPrompts?.delete(this.followPromptKey(ctx))
        try {
            let imageBuffer: Buffer | undefined
            if (!qrUrl) {
                const fileId = photos?.length ? photos[photos.length - 1].file_id : replyDoc.file_id
                const fileLink = await ctx.telegram.getFileLink(fileId)
                imageBuffer = await FileUtils.downloadBufferWithProxy(fileLink.href)
            }
            const resolved = await resolveOfficialAccountFromQr({qrUrl: qrUrl || undefined, imageBuffer})
            this.pendingOfficialFollows ??= new Map()
            this.prunePendingOfficialFollows()
            const ticketId = `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`
            this.pendingOfficialFollows.set(ticketId, {
                chatId: ctx.chat.id,
                threadId,
                resolved,
                expiresAt: Date.now() + 10 * 60 * 1000,
            })

            const officialTitle = resolved.nickName || '未命名公众号'
            const lines = [
                `<b>${FormatUtils.escapeHtml(officialTitle)}</b> · 公众号`,
            ]
            if (resolved.signature) {
                lines.push(FormatUtils.escapeHtml(resolved.signature.slice(0, 200)))
            }
            const caption = lines.join('\n')
            const richHtml = [
                `<h4><b>${FormatUtils.escapeHtml(officialTitle)}</b></h4>`,
                '<footer>公众号</footer>',
                ...(resolved.signature ? ['<hr/>', `<p>${FormatUtils.escapeHtml(resolved.signature.slice(0, 200))}</p>`] : []),
            ].join('\n')
            const keyboard = {
                inline_keyboard: [[
                    {text: '✅ 确认关注', callback_data: `wof:${ticketId}`, style: 'primary'},
                    {text: '❌ 取消', callback_data: `wofc:${ticketId}`, style: 'danger'},
                ]],
            }
            await deliverRichCard(ctx, {html: caption, richHtml, reply_markup: keyboard}, {threadId, ephemeral: true})
        } catch (error) {
            const msg = error instanceof OfficialFollowError
                ? error.message
                : `识别公众号二维码失败：${(error as any)?.message || error}`
            await ctx.reply(msg, replyOpts)
        }
    }

    private async handleFollowOfficialConfirm(ctx: Context, ticketId: string) {
        this.prunePendingOfficialFollows()
        const entry = this.pendingOfficialFollows?.get(ticketId)
        if (!entry || entry.chatId !== ctx.chat?.id) {
            await ctx.answerCbQuery('该关注请求已过期或无效').catch(() => undefined)
            return
        }
        this.pendingOfficialFollows!.delete(ticketId)
        await ctx.answerCbQuery('正在关注公众号…').catch(() => undefined)
        const updateCard = async (html: string) => {
            const res = await deliverRichCard(ctx, {html}, {edit: true})
            if (!res.ok) {
                await ctx.reply(html, {parse_mode: 'HTML'}).catch(() => undefined)
            }
        }
        try {
            const {username} = await followOfficialAccount(entry.resolved)
            const lines = [
                `✅ 已关注公众号 <b>${FormatUtils.escapeHtml(entry.resolved.nickName || username)}</b>`,
                `<code>${FormatUtils.escapeHtml(username)}</code>`,
            ]
            await updateCard(lines.join('\n'))
        } catch (error) {
            const reason = error instanceof OfficialFollowError ? error.message : ((error as any)?.message || String(error))
            await updateCard(`❌ 关注公众号失败：${FormatUtils.escapeHtml(reason)}`)
        }
    }

    private async handleFollowOfficialCancel(ctx: Context, ticketId: string) {
        this.prunePendingOfficialFollows()
        const entry = this.pendingOfficialFollows?.get(ticketId)
        if (!entry || entry.chatId !== ctx.chat?.id) {
            await ctx.answerCbQuery('操作已过期').catch(() => undefined)
            return
        }
        this.pendingOfficialFollows!.delete(ticketId)
        await ctx.answerCbQuery('已取消').catch(() => undefined)
        await dismissRichCard(ctx, `已取消关注 <b>${FormatUtils.escapeHtml(entry.resolved.nickName || '公众号')}</b>`)
    }

    private async syncTelegramBindingMetadata(bindItem: BindGroup, updated: {name?: string; alias?: string; avatarLink?: string}): Promise<boolean> {
        if (updated.name) bindItem.name = updated.name
        if (updated.alias !== undefined) bindItem.alias = updated.alias
        if (updated.avatarLink) bindItem.avatarLink = updated.avatarLink
        const isChatForumTopic = Boolean(bindItem.threadId && await ChatForumService.getInstance().isManagedForum(bindItem.chatId).catch(() => false))
        const canSyncTgGroup = !bindItem.threadId && !await this.bindGroupService.isManagedForum(bindItem.chatId)
        const userMtpClient = canSyncTgGroup ? TelegramBotClient.getSpyClient('userMTPClient')?.client : undefined
        if (isChatForumTopic || userMtpClient) {
            try {
                const telegramGroupOperateService = new TelegramGroupOperateService(this.bindGroupService, userMtpClient)
                await telegramGroupOperateService.updateGroup(bindItem)
                return true
            } catch (err) {
                this.logger?.warn('同步 Telegram 群头像/名称失败:', safeErrorDetails(err))
            }
        }
        await this.bindGroupService.createOrUpdate(bindItem).catch(() => undefined)
        return false
    }

    private async handleSyncCommand(ctx: Context, rawArgs: string): Promise<void> {
        const threadId = this.currentThread(ctx)
        const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
        const isGroupChat = Boolean(ctx.chat && ctx.chat.type.includes('group'))
        const forceAll = /^all$/i.test(rawArgs.trim())

        if (isGroupChat && !forceAll && await this.blockForumMutation(ctx)) return

        const wxClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient | undefined
        if (!wxClient?.hasLogin) {
            await ctx.reply(this.i18n.t('login.please_login_wx'), replyOpts)
            return
        }

        // Group chat without "all": sync the bound WeChat room (+ all its members) or bound personal contact.
        if (isGroupChat && !forceAll) {
            const bound = await this.bindGroupService.resolveTelegram(ctx.chat.id, threadId)
            if (!bound?.wxId) {
                await ctx.reply(this.i18n.t('message.not_bound'), replyOpts)
                return
            }
            const progress = await deliverRichCard(ctx, {
                html: bound.type === 1
                    ? '<b>⏳ 正在同步微信群及全部群成员信息…</b>'
                    : '<b>⏳ 正在同步微信联系人最新资料…</b>',
            }, {threadId})
            const editOpts = {edit: Boolean(progress.messageId), messageId: progress.messageId, threadId}
            try {
                if (bound.type === 1 && bound.wxId.endsWith('@chatroom')) {
                    const res = await syncSingleWechatRoom(bound.wxId)
                    await this.getDirectoryMembers().members(bound.wxId, true).catch(() => undefined)
                    const tgSynced = res.room
                        ? await this.syncTelegramBindingMetadata(bound, {
                            name: res.room.nickName,
                            alias: res.room.remark,
                            avatarLink: res.room.smallHeadImgUrl,
                        })
                        : false
                    try { messageEvents.publish({type: 'contacts'}) } catch { /* ignore */ }
                    const actualName = res.room?.nickName || bound.name || bound.wxId
                    const remark = res.room?.remark || ''
                    const memberNote = res.members.contactsFailed > 0
                        ? `共 ${res.members.memberCount} 人（已同步 ${res.members.contactsSynced} 人，失败 ${res.members.contactsFailed} 人）`
                        : `共 ${res.members.memberCount} 人（已同步 ${res.members.contactsSynced} 人）`
                    await deliverRichCard(ctx, {
                        html: [
                            '<b>✅ 微信群信息同步完成</b>',
                            [
                                `群实际名称：<code>${FormatUtils.escapeHtml(actualName)}</code>`,
                                `群备注：<code>${FormatUtils.escapeHtml(remark || '未设置')}</code>`,
                                `群成员资料：<code>${FormatUtils.escapeHtml(memberNote)}</code>`,
                                `Telegram 群同步：<code>${tgSynced ? '已同步头像与群名' : '已更新本地绑定资料'}</code>`,
                            ].join('\n'),
                            '<i>提示：在机器人私聊发送 /sync 或群内发送 /sync all 可全量同步全部联系人、群组及所有群成员。</i>',
                        ].join('\n\n'),
                    }, editOpts)
                    return
                }

                // Bound 1-on-1 contact / official account
                const res = await syncWechatContacts([bound.wxId])
                const contact = res.synced[0]
                if (!contact) {
                    await deliverRichCard(ctx, {html: '<b>❌ 同步失败</b>\n\n未能从微信接口获取到该联系人的最新资料。'}, editOpts)
                    return
                }
                const resolvedNick = contact.nickName && contact.nickName !== 'no name' && contact.nickName !== bound.wxId
                    ? contact.nickName
                    : (bound.name || contact.nickName)
                const tgSynced = await this.syncTelegramBindingMetadata(bound, {
                    name: resolvedNick,
                    alias: contact.remark && contact.remark !== resolvedNick ? contact.remark : (bound.wxId.endsWith('@openim') ? bound.alias : ''),
                    avatarLink: contact.bigHeadImgUrl || contact.smallHeadImgUrl,
                })
                try { messageEvents.publish({type: 'contacts'}) } catch { /* ignore */ }
                await deliverRichCard(ctx, {
                    html: [
                        '<b>✅ 微信联系人同步完成</b>',
                        [
                            `昵称：<code>${FormatUtils.escapeHtml(contact.nickName)}</code>`,
                            `备注：<code>${FormatUtils.escapeHtml(contact.remark || '未设置')}</code>`,
                            ...(contact.alias ? [`微信号：<code>${FormatUtils.escapeHtml(contact.alias)}</code>`] : []),
                            `Telegram 群同步：<code>${tgSynced ? '已同步头像与群名' : '已更新本地绑定资料'}</code>`,
                        ].join('\n'),
                    ].join('\n\n'),
                }, editOpts)
            } catch (e: any) {
                const reason = e instanceof WechatSyncError ? e.message : String(e?.message || e)
                this.logger?.warn('同步微信资料失败:', safeErrorDetails(e))
                await deliverRichCard(ctx, {html: `<b>❌ 同步失败</b>\n\n${FormatUtils.escapeHtml(reason)}`}, editOpts)
            }
            return
        }

        // Private chat (or "/sync all"): full sync of personal contacts, all rooms, and all room members!
        if (this.syncAllInProgress) {
            await ctx.reply('⏳ 微信资料全量同步正在进行中，请稍候完成。', replyOpts)
            return
        }
        this.syncAllInProgress = true
        const progress = await deliverRichCard(ctx, {
            html: [
                '<b>⏳ 正在全量同步微信资料…</b>',
                '正在从微信接口同步：个人联系人、全部微信群以及群内所有成员信息，请稍候。',
            ].join('\n\n'),
        }, {threadId})
        const editOpts = {edit: Boolean(progress.messageId), messageId: progress.messageId, threadId}
        try {
            const allBindings = await this.bindGroupService.getAllBindings().catch(() => [] as BindGroup[])
            const extraRoomWxIds = allBindings.filter(b => b?.type === 1 && b.wxId?.endsWith('@chatroom')).map(b => b.wxId)
            const extraContactWxIds = allBindings.filter(b => b?.type === 0 && b.wxId).map(b => b.wxId)

            const summary = await syncAllWechatDirectory({extraContactWxIds, extraRoomWxIds})
            // Clear cached member lists so /at and /members immediately use fresh member data.
            this.directoryMembers = undefined

            // Best-effort refresh of bound Telegram groups & Forum Topics from freshly synced DB metadata.
            let tgGroupsSynced = 0
            try {
                const storedRooms = await WxRoomRepository.getInstance().getAll().catch(() => [])
                const roomMap = new Map(storedRooms.map(r => [r.chatroomId, r] as const))
                const storedContacts = await WxContactRepository.getInstance().getAll().catch(() => [])
                const contactMap = new Map(storedContacts.map(c => [c.userName, c] as const))
                for (const bindItem of allBindings) {
                    if (!bindItem?.wxId) continue
                    const isChatForumTopic = Boolean(bindItem.threadId && await ChatForumService.getInstance().isManagedForum(bindItem.chatId).catch(() => false))
                    if (!isChatForumTopic && (bindItem.threadId || await this.bindGroupService.isManagedForum(bindItem.chatId))) continue
                    if (bindItem.type === 1) {
                        const r = roomMap.get(bindItem.wxId)
                        if (r && await this.syncTelegramBindingMetadata(bindItem, {
                            name: r.nickName,
                            alias: r.remark,
                            avatarLink: r.smallHeadImgUrl,
                        })) tgGroupsSynced++
                    } else if (bindItem.type === 0) {
                        const c = contactMap.get(bindItem.wxId)
                        if (c && await this.syncTelegramBindingMetadata(bindItem, {
                            name: c.nickName,
                            alias: c.remark !== c.nickName ? c.remark : '',
                            avatarLink: c.bigHeadImgUrl || c.smallHeadImgUrl,
                        })) tgGroupsSynced++
                    }
                }
            } catch (syncErr) {
                this.logger?.warn('全量同步后刷新 Telegram 绑定群失败:', safeErrorDetails(syncErr))
            }

            try { messageEvents.publish({type: 'contacts'}) } catch { /* ignore */ }
            const seconds = (summary.durationMs / 1000).toFixed(1)
            await deliverRichCard(ctx, {
                html: [
                    '<b>✅ 微信资料全量同步完成</b>',
                    [
                        `个人联系人：<code>${summary.contactsSynced} / ${summary.contactsTotal}</code>${summary.contactsFailed ? `（失败 ${summary.contactsFailed}）` : ''}`,
                        `微信群聊：<code>${summary.roomsSynced} / ${summary.roomsTotal}</code>${summary.roomsFailed ? `（失败 ${summary.roomsFailed}）` : ''}`,
                        `群成员资料：<code>${summary.roomMembersSynced} / ${summary.roomMembersTotal}</code>${summary.roomMembersFailed ? `（失败 ${summary.roomMembersFailed}）` : ''}`,
                        `Telegram 绑定群更新：<code>${tgGroupsSynced} 个</code>`,
                        `耗时：<code>${seconds}s</code>`,
                    ].join('\n'),
                ].join('\n\n'),
            }, editOpts)
        } catch (e: any) {
            const reason = e instanceof WechatSyncError ? e.message : String(e?.message || e)
            this.logger?.warn('全量同步微信资料失败:', safeErrorDetails(e))
            await deliverRichCard(ctx, {html: `<b>❌ 全量同步失败</b>\n\n${FormatUtils.escapeHtml(reason)}`}, editOpts)
        } finally {
            this.syncAllInProgress = false
        }
    }

    private async updateGroupByChatId(chatId: number) {
        if (await this.bindGroupService.isManagedForum(chatId)) return
        const bindItem = await this.bindGroupService.getByChatId(chatId)
        if (bindItem) {
            const telegramGroupOperateService = new TelegramGroupOperateService(this.bindGroupService, TelegramBotClient.getSpyClient('userMTPClient').client)
            if (bindItem.type === 0) {
                const wxContact = await TelegramBotClient.getSpyClient('wxClient').client.Contact.find({id: bindItem.wxId})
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
                const wxRoom = await TelegramBotClient.getSpyClient('wxClient').client.Room.find({id: bindItem.wxId})
                if (wxRoom) {
                    await wxRoom.sync()
                    bindItem.name = wxRoom.room?.nickName || wxRoom.name
                    bindItem.alias = wxRoom.room?.remark ?? wxRoom.remark
                    const avatar = await wxRoom.avatar()
                    bindItem.avatarLink = avatar.url
                    await telegramGroupOperateService.updateGroup(bindItem)
                }
            }
        } else {
            this.messageSender.sendText(chatId, this.i18n.t('message.not_bound'))
        }
    }

    private renderReceiveStatusCard(isReceive: boolean) {
        const status = isReceive ? this.i18n.t('message.status_receiving') : this.i18n.t('message.status_blocking')
        const nextStatus = isReceive ? this.i18n.t('message.status_blocking') : this.i18n.t('message.status_receiving')
        const en = this.i18n.getLanguage() === 'en-US'
        const statusLabel = en ? 'Current' : '当前状态'
        const note = en
            ? (isReceive ? 'Disabling pauses WeChat messages from syncing into this group.' : 'Enabling resumes syncing new WeChat messages into this group.')
            : (isReceive ? '关闭后将暂停把此微信群的新消息同步到本群。' : '开启后将恢复把此微信群的新消息同步到本群。')
        const richHtml = buildRichStatusCardHtml({
            title: this.i18n.t('message.status_prompt'),
            statusLabel,
            statusValue: status,
            note,
        })
        return {
            html: [
                `<b>${FormatUtils.escapeHtml(this.i18n.t('message.status_prompt'))}</b>`,
                `${statusLabel}：<b>${FormatUtils.escapeHtml(status)}</b>`,
            ].join('\n'),
            richHtml,
            reply_markup: {
                inline_keyboard: [[{
                    text: en
                        ? `${isReceive ? '🔕' : '🔔'} Switch to ${nextStatus}`
                        : `${isReceive ? '🔕' : '🔔'} 切换为${nextStatus}`,
                    callback_data: 'message',
                    style: isReceive ? 'danger' : 'primary',
                }]]
            }
        }
    }

    private renderForwardStatusCard(isForwardOthers: boolean) {
        const status = isForwardOthers ? this.i18n.t('forward.status_on') : this.i18n.t('forward.status_off')
        const nextStatus = isForwardOthers ? this.i18n.t('forward.status_off') : this.i18n.t('forward.status_on')
        const en = this.i18n.getLanguage() === 'en-US'
        const statusLabel = en ? 'Current' : '当前状态'
        const note = en
            ? (isForwardOthers ? 'Messages from other Telegram members in this group are relayed to WeChat.' : 'Only your own messages in this group are relayed to WeChat.')
            : (isForwardOthers ? '当前会转发本群其他 Telegram 成员的消息到微信。' : '当前仅转发你自己的消息到微信。')
        const richHtml = buildRichStatusCardHtml({
            title: this.i18n.t('forward.status_prompt'),
            statusLabel,
            statusValue: status,
            note,
        })
        return {
            html: [
                `<b>${FormatUtils.escapeHtml(this.i18n.t('forward.status_prompt'))}</b>`,
                `${statusLabel}：<b>${FormatUtils.escapeHtml(status)}</b>`,
            ].join('\n'),
            richHtml,
            reply_markup: {
                inline_keyboard: [[{
                    text: en
                        ? `${isForwardOthers ? '🚫' : '➡️'} Switch to ${nextStatus}`
                        : `${isForwardOthers ? '🚫' : '➡️'} 切换为${nextStatus}`,
                    callback_data: 'forward',
                    style: isForwardOthers ? 'danger' : 'primary',
                }]]
            }
        }
    }

    private async renderSettingsCard() {
        const settings = await this.configurationService.getSetting()
        const config = await this.configurationService.getConfig()
        const entries = Array.from(settings.entries())
        const enabled = entries.filter(([, setting]) => Boolean(setting.value)).length
        const total = entries.length
        const title = this.i18n.t('settings.title').replace(/[：:]\s*$/, '')
        const summary = this.i18n.t('settings.summary', {enabled: String(enabled), total: String(total)})
        const currentLang = config.language || 'zh-CN'
        const cells: Array<{text: string; callback_data: string; style?: 'primary' | 'success' | 'danger'}> = entries.map(([key, setting]) => {
            const shortKey = `settings.short.${key}`
            const translated = this.i18n.t(shortKey)
            const shortLabel = translated && translated !== shortKey ? translated : setting.description
            const mark = setting.value ? '✓ ' : '○ '
            return {text: `${mark}${shortLabel}`, callback_data: `st:${key}`}
        })
        const langBtn = {
            text: `${this.i18n.t('settings.language')} · ${currentLang === 'zh-CN' ? '中文' : 'English'}`,
            callback_data: 'lang:switch',
        }
        const doneBtn = {text: this.i18n.t('settings.done'), callback_data: 'st:close', style: 'primary' as const}
        const inline_keyboard: Array<Array<{text: string; callback_data: string; style?: 'primary' | 'success' | 'danger'}>> = []
        if (cells.length % 2 === 0) {
            for (let i = 0; i < cells.length; i += 2) {
                inline_keyboard.push(cells.slice(i, i + 2))
            }
            inline_keyboard.push([langBtn, doneBtn])
        } else {
            cells.push(langBtn)
            for (let i = 0; i < cells.length; i += 2) {
                inline_keyboard.push(cells.slice(i, i + 2))
            }
            inline_keyboard.push([doneBtn])
        }
        return {
            html: `<b>${FormatUtils.escapeHtml(title)}</b>\n${FormatUtils.escapeHtml(summary)}`,
            richHtml: `<h4><b>${FormatUtils.escapeHtml(title)}</b></h4>\n<footer>${FormatUtils.escapeHtml(summary)}</footer>`,
            reply_markup: {inline_keyboard},
        }
    }

    private async getSettingButton() {
        return (await this.renderSettingsCard()).reply_markup
    }

    private async renderForumModeCard(progress?: MigrationProgress) {
        const forumSvc = ChatForumService.getInstance()
        const mode = await forumSvc.getMode()
        const envLocked = Boolean(config.FORUM_TOPICS_MODE)
        const [forums, topics, legacyGroups] = await Promise.all([
            forumSvc.listForums().catch(() => []),
            forumSvc.listTopics().catch(() => []),
            this.bindGroupService.getAll().catch(() => [] as BindGroup[]),
        ])
        const managedIds = await this.bindGroupService.getManagedForumChatIds().catch(() => new Set<number>())
        const eligibleLegacy = legacyGroups.filter(g => g?.chatId < 0 && !managedIds.has(g.chatId))
        const legacyCount = eligibleLegacy.length
        const standaloneCount = eligibleLegacy.filter(g => g.preferStandalone).length
        const readyForums = forums.filter(f => f.creationStatus === 'ready' && f.chatId)
        const readyTopics = topics.filter(t => t.status === 'ready' && t.threadId)
        const migratedTopics = readyTopics.filter(t => t.migrationStatus === 'done')
        const activeProgress = progress ?? ForumMigrationService.getInstance().getProgress()

        const modeLabel: Record<ForumTopicsMode, string> = {
            off: '关闭（独立群模式 · 默认）',
            official_only: '仅公众号/服务号话题（好友与群聊保持独立群）',
            categorized: '分类 3 大群（好友 / 群聊 / 公众号）',
            unified: '单一总群（全部收入 1 个群）',
        }
        const rows: RichTableRow[] = [
            {label: '当前模式', value: modeLabel[mode]},
            {label: '话题总群', value: `${readyForums.length} 个 · 已建 ${readyTopics.length} 个话题`},
            {label: '独立群组', value: `${legacyCount} 个（已迁移 ${migratedTopics.length} 个${standaloneCount > 0 ? ` · 共存独立群 ${standaloneCount} 个` : ''}）`},
        ]
        if (activeProgress.running) {
            const dirLabel = activeProgress.direction === 'topic_to_group'
                ? '话题→独立群'
                : activeProgress.direction === 'archive_only'
                    ? '归档旧群'
                    : '旧群→话题'
            rows.push({
                label: `${dirLabel}中`,
                value: `${activeProgress.completedGroups}/${activeProgress.totalGroups} 群 · 已复制 ${activeProgress.copiedMessages} 条${activeProgress.currentGroupName ? ` · ${activeProgress.currentGroupName}` : ''}`,
            })
        } else if (activeProgress.copiedMessages > 0 || activeProgress.completedGroups > 0 || activeProgress.cancelled || activeProgress.archivedLegacyGroups > 0) {
            rows.push({
                label: '上次迁移',
                value: `${activeProgress.cancelled ? '已暂停' : '已完成'} · ${activeProgress.completedGroups}/${activeProgress.totalGroups} 群 · 复制 ${activeProgress.copiedMessages} 条${activeProgress.skippedMessages ? ` · 跳过 ${activeProgress.skippedMessages} 条` : ''}${activeProgress.archivedLegacyGroups ? ` · 归档 ${activeProgress.archivedLegacyGroups} 群` : ''}`,
            })
        }

        const footer = envLocked
            ? '当前由环境变量 FORUM_TOPICS_MODE 锁定；为防 TG 群频控，批量推荐「仅归档旧群」，同步默认仅搬运最近 50 条并附带原发送时间。'
            : '为防 TG 群频控（~20条/分），批量推荐零复制「仅归档旧群」并保留直达链接；同步默认仅搬运最近 50 条并附带原发送时间。'
        const richHtml = buildRichTableCardHtml(rows, {
            title: '话题聚合模式（Forum Topics）',
            subtitle: mode === 'off' ? '未开启' : '运行中',
            footer,
        })
        const html = [
            '<b>话题聚合模式（Forum Topics）</b>',
            ...rows.map(r => `${FormatUtils.escapeHtml(r.label)}：${FormatUtils.escapeHtml(r.value)}`),
            FormatUtils.escapeHtml(footer),
        ].join('\n')

        const keyboard: Array<Array<{text: string; callback_data?: string; url?: string; style?: 'primary' | 'success' | 'danger'}>> = []
        if (!envLocked && !activeProgress.running) {
            keyboard.push([
                {text: `${mode === 'off' ? '✓ ' : ''}独立群`, callback_data: 'fm:mode:off'},
                {text: `${mode === 'official_only' ? '✓ ' : ''}仅公众号话题`, callback_data: 'fm:mode:official_only'},
            ])
            keyboard.push([
                {text: `${mode === 'categorized' ? '✓ ' : ''}分类 3 群`, callback_data: 'fm:mode:categorized'},
                {text: `${mode === 'unified' ? '✓ ' : ''}单一总群`, callback_data: 'fm:mode:unified'},
            ])
        }
        if (activeProgress.running) {
            keyboard.push([
                {text: '刷新进度', callback_data: 'fm:refresh'},
                {text: '暂停迁移', callback_data: 'fm:cancel', style: 'danger'},
            ])
        } else {
            if (mode !== 'off' && legacyCount > 0) {
                keyboard.push([
                    {text: '仅归档旧群（零风控推荐）', callback_data: 'fm:archive_only', style: 'primary'},
                ])
                keyboard.push([
                    {text: '同步最近50条 → 话题', callback_data: 'fm:migrate'},
                    {text: '同步50条并归档', callback_data: 'fm:migrate_archive'},
                ])
            }
            if (readyTopics.length > 0) {
                keyboard.push([
                    {
                        text: '同步最近50条 → 独立群',
                        callback_data: 'fm:migrate_t2g',
                        ...(mode === 'off' ? {style: 'primary' as const} : {}),
                    },
                ])
            }
            keyboard.push([
                {text: '刷新状态', callback_data: 'fm:refresh'},
                {text: '完成', callback_data: 'fm:close', ...(mode === 'off' && readyTopics.length === 0 ? {style: 'primary' as const} : {})},
            ])
        }

        return {html, richHtml, reply_markup: {inline_keyboard: keyboard}}
    }

    private async handleForumCommand(ctx: Context): Promise<void> {
        const chatId = Number(ctx.chat?.id || 0)
        const threadId = this.currentThread(ctx)
        if (ctx.chat && ctx.chat.type.includes('group')) {
            const isChatForum = await ChatForumService.getInstance().isManagedForum(chatId).catch(() => false)
            if (isChatForum && threadId && threadId > 1) {
                const card = await this.renderTopicSwitchCard(chatId, threadId)
                if (card) {
                    await deliverRichCard(ctx, card, {threadId})
                    return
                }
            } else if (!await this.bindGroupService.isManagedForum(chatId)) {
                const card = await this.renderStandaloneSwitchCard(chatId)
                if (card) {
                    await deliverRichCard(ctx, card)
                    return
                }
            }
        }
        const card = await this.renderForumModeCard()
        await deliverRichCard(ctx, card, {ephemeral: true})
    }

    private async handlePopOutCommand(ctx: Context): Promise<void> {
        const chatId = Number(ctx.chat?.id || 0)
        const threadId = this.currentThread(ctx)
        const isChatForum = await ChatForumService.getInstance().isManagedForum(chatId).catch(() => false)
        if (!isChatForum || !threadId || threadId <= 1) {
            await ctx.reply('请在话题群的具体话题内使用 /popout 将该会话提取为独立群；或在独立群内使用 /fold 收入话题。', threadId ? {message_thread_id: threadId} : undefined)
            return
        }
        const card = await this.renderTopicSwitchCard(chatId, threadId)
        if (!card) {
            await ctx.reply('当前话题尚未绑定微信会话。', {message_thread_id: threadId})
            return
        }
        await deliverRichCard(ctx, card, {threadId})
    }

    private async handleFoldCommand(ctx: Context): Promise<void> {
        const chatId = Number(ctx.chat?.id || 0)
        const threadId = this.currentThread(ctx)
        if (!ctx.chat || !ctx.chat.type.includes('group') || await this.bindGroupService.isManagedForum(chatId)) {
            await ctx.reply('请在已绑定的独立群内使用 /fold 将该群收进话题；或在话题内使用 /popout 提取为独立群。', threadId ? {message_thread_id: threadId} : undefined)
            return
        }
        const card = await this.renderStandaloneSwitchCard(chatId)
        if (!card) {
            await ctx.reply('当前群尚未绑定微信会话。')
            return
        }
        await deliverRichCard(ctx, card)
    }

    private async renderTopicSwitchCard(chatId: number, threadId: number) {
        const binding = await this.bindGroupService.resolveTelegram(chatId, threadId)
        if (!binding?.wxId) return undefined
        const topic = await ChatForumService.getInstance().getTopic(binding.wxId).catch(() => undefined)
        const legacy = await this.bindGroupService.getByWxId(binding.wxId).catch(() => undefined)
        const hasLegacy = Boolean(legacy && Number.isSafeInteger(legacy.chatId) && legacy.chatId < 0)
        const anchorMsgId = topic?.legacyAnchorMsgId || topic?.migratedLastMsgId || undefined
        const legacyLink = hasLegacy ? buildTelegramChatLink(legacy!.chatId, anchorMsgId) : undefined
        const displayName = String(binding.alias || binding.name || binding.wxId).trim()

        const rows: RichTableRow[] = [
            {label: '当前会话', value: displayName},
            {label: '当前形态', value: legacy?.preferStandalone ? '共存独立群（话题已切换）' : '话题模式'},
            {label: '原独立群', value: hasLegacy ? (legacyLink ? '已存在（可复用且支持直达）' : '已存在普通群（位于已归档列表，可复用）') : '未创建（提取时自动新建）'},
            {label: '同步水位', value: topic?.migratedLastMsgId ? `原群已同步至 #${topic.migratedLastMsgId}` : (hasLegacy ? '未复制旧群历史（免存两份）' : '新会话')},
        ]
        const footer = hasLegacy
            ? '提取为独立群会自动取消归档原群，同步默认仅搬运最近 50 条新增消息并附带原发送时间（防频控、零重复）；也可零复制直接切回。'
            : '提取为独立群会新建专属私人群组并同步本话题最近 50 条消息（附带原发送时间），与全局话题模式共存。'
        const richHtml = buildRichTableCardHtml(rows, {title: '话题 ↔ 独立群切换', subtitle: displayName, footer})
        const html = [
            '<b>话题 ↔ 独立群切换</b>',
            ...rows.map(r => `${FormatUtils.escapeHtml(r.label)}：${FormatUtils.escapeHtml(r.value)}`),
            FormatUtils.escapeHtml(footer),
        ].join('\n')

        const keyboard: Array<Array<{text: string; callback_data?: string; url?: string; style?: 'primary' | 'success' | 'danger'}>> = [
            [{text: '提取为独立群（同步最近50条·带时间）', callback_data: 'fm:pop:sync', style: 'primary'}],
        ]
        if (hasLegacy) {
            keyboard.push([
                {text: '仅切回原群（零复制）', callback_data: 'fm:pop:link'},
                {text: '拉取原群最近50条', callback_data: 'fm:pull:g2t'},
            ])
        }
        if (legacyLink) {
            keyboard.push([{text: '打开原归档群历史', url: legacyLink}])
        }
        keyboard.push([{text: '关闭', callback_data: 'fm:close'}])
        return {html, richHtml, reply_markup: {inline_keyboard: keyboard}}
    }

    private async renderStandaloneSwitchCard(chatId: number) {
        const group = await this.bindGroupService.getByChatId(chatId)
        if (!group?.wxId) return undefined
        const forumSvc = ChatForumService.getInstance()
        const mode = await forumSvc.getMode().catch(() => 'off' as const)
        const topic = await forumSvc.getTopic(group.wxId).catch(() => undefined)
        const hasTopic = Boolean(topic && topic.status === 'ready' && topic.threadId && topic.threadId > 1)
        const topicLink = hasTopic ? buildTelegramChatLink(topic!.chatId, topic!.threadId, topic!.threadId) : undefined
        const displayName = String(group.alias || group.name || group.wxId).trim()

        const modeText = mode === 'off'
            ? '未开启（请先私聊 /forum 开启）'
            : mode === 'official_only'
                ? '仅公众号/服务号话题'
                : mode === 'categorized'
                    ? '分类 3 大群'
                    : '单一总群'
        const canFold = mode !== 'off' && (await forumSvc.isEligibleForCurrentMode(group.wxId, group.type).catch(() => mode !== 'official_only'))
        const rows: RichTableRow[] = [
            {label: '当前会话', value: displayName},
            {label: '当前形态', value: group.preferStandalone ? '共存独立群（话题模式例外）' : '独立群模式'},
            {label: '全局话题模式', value: modeText},
            {label: '对应话题', value: hasTopic ? `已存在（#${topic!.threadId}）` : '尚未创建'},
        ]
        const footer = mode === 'off'
            ? '先在 Bot 私聊发送 /forum 开启话题聚合模式后，即可将本群收进话题。'
            : !canFold
                ? '当前为「仅公众号/服务号话题」模式，普通好友与群聊保持独立群；如需收进话题请先在私聊 /forum 切换为分类 3 群或单一总群。'
                : '推荐「零复制仅归档」（防频控、原群保留直达链接）；如需带上下文，可选「同步最近 50 条并附带原发送时间」。'
        const richHtml = buildRichTableCardHtml(rows, {title: '独立群 ↔ 话题切换', subtitle: displayName, footer})
        const html = [
            '<b>独立群 ↔ 话题切换</b>',
            ...rows.map(r => `${FormatUtils.escapeHtml(r.label)}：${FormatUtils.escapeHtml(r.value)}`),
            FormatUtils.escapeHtml(footer),
        ].join('\n')

        const keyboard: Array<Array<{text: string; callback_data?: string; url?: string; style?: 'primary' | 'success' | 'danger'}>> = []
        if (canFold) {
            keyboard.push([{text: '仅切入话题并归档（零复制推荐）', callback_data: 'fm:fold:link', style: 'primary'}])
            keyboard.push([{text: '收入话题并同步最近50条（带时间）', callback_data: 'fm:fold:sync'}])
        }
        if (topicLink) {
            keyboard.push([{text: '打开对应话题', url: topicLink}])
        }
        keyboard.push([{text: '关闭', callback_data: 'fm:close'}])
        return {html, richHtml, reply_markup: {inline_keyboard: keyboard}}
    }

    private async handleForumCallback(ctx: Context, data: string): Promise<void> {
        const cfg = await this.configurationService.getConfig()
        if (!ctx.from?.id || Number(cfg?.chatId) !== ctx.from.id) {
            await ctx.answerCbQuery('仅机器人主人可操作。', {show_alert: true}).catch(() => undefined)
            return
        }
        const action = data.slice(3)
        if (action === 'close') {
            await dismissRichCard(ctx)
            await ctx.answerCbQuery().catch(() => undefined)
            return
        }
        if (action === 'refresh') {
            const card = await this.renderForumModeCard()
            await deliverRichCard(ctx, card, {edit: true}).catch(() => undefined)
            await ctx.answerCbQuery('已刷新').catch(() => undefined)
            return
        }
        if (action === 'cancel') {
            ForumMigrationService.getInstance().cancel()
            const card = await this.renderForumModeCard()
            await deliverRichCard(ctx, card, {edit: true}).catch(() => undefined)
            await ctx.answerCbQuery('正在暂停迁移，已保留断点进度').catch(() => undefined)
            return
        }
        if (action.startsWith('mode:')) {
            const nextMode = action.slice(5)
            if (!isForumTopicsMode(nextMode)) {
                await ctx.answerCbQuery('无效模式').catch(() => undefined)
                return
            }
            if (config.FORUM_TOPICS_MODE) {
                await ctx.answerCbQuery('当前由环境变量 FORUM_TOPICS_MODE 锁定', {show_alert: true}).catch(() => undefined)
                return
            }
            cfg.forumTopicsMode = nextMode
            await this.configurationService.saveConfig(cfg)
            const card = await this.renderForumModeCard()
            await deliverRichCard(ctx, card, {edit: true}).catch(() => undefined)
            await ctx.answerCbQuery(`已切换为 ${nextMode}`).catch(() => undefined)
            return
        }
        if (action === 'migrate' || action === 'migrate_archive' || action === 'migrate_t2g' || action === 'archive_only') {
            const migration = ForumMigrationService.getInstance()
            if (migration.isRunning()) {
                await ctx.answerCbQuery('迁移正在进行中').catch(() => undefined)
                return
            }
            if ((action === 'migrate' || action === 'migrate_archive' || action === 'archive_only') && !await ChatForumService.getInstance().isEnabled()) {
                await ctx.answerCbQuery('请先选择「仅公众号话题」「分类 3 群」或「单一总群」', {show_alert: true}).catch(() => undefined)
                return
            }
            const toast = action === 'migrate_t2g'
                ? '开始后台将话题增量同步回独立群…'
                : action === 'archive_only'
                    ? '开始归档旧独立群（不复制历史）…'
                    : '开始后台迁移旧群记录…'
            await ctx.answerCbQuery(toast).catch(() => undefined)
            let lastEditAt = 0
            const updateCard = async (p: MigrationProgress, force = false) => {
                const now = Date.now()
                if (!force && now - lastEditAt < 2500) return
                lastEditAt = now
                const card = await this.renderForumModeCard(p)
                await deliverRichCard(ctx, card, {edit: true}).catch(() => undefined)
            }
            const task = action === 'migrate_t2g'
                ? migration.migrateAllTopicsToGroups({closeTopics: true, onProgress: p => updateCard(p, !p.running)})
                : action === 'archive_only'
                    ? migration.archiveLegacyGroupsOnly({onProgress: p => updateCard(p, !p.running)})
                    : migration.migrateAll({archiveLegacy: action === 'migrate_archive', onProgress: p => updateCard(p, !p.running)})
            void task.catch(async err => {
                this.logger?.warn('Forum history migration failed:', safeErrorDetails(err))
                const card = await this.renderForumModeCard()
                await deliverRichCard(ctx, card, {edit: true}).catch(() => undefined)
            })
            return
        }
        if (action === 'pop:sync' || action === 'pop:link' || action === 'pull:g2t') {
            const chatId = Number(ctx.chat?.id || 0)
            const threadId = this.currentThread(ctx)
            const binding = threadId ? await this.bindGroupService.resolveTelegram(chatId, threadId) : undefined
            if (!binding?.wxId || !threadId) {
                await ctx.answerCbQuery('未找到当前话题绑定', {show_alert: true}).catch(() => undefined)
                return
            }
            await ctx.answerCbQuery(action === 'pull:g2t' ? '正在拉取原群增量历史…' : '正在切换为独立群…').catch(() => undefined)
            try {
                if (action === 'pull:g2t') {
                    const res = await ForumMigrationService.getInstance().pullLegacyHistoryToTopic(binding.wxId)
                    const card = await this.renderTopicSwitchCard(chatId, threadId)
                    if (card) {
                        const note = `✅ 已同步原群增量消息 ${res.copiedMessages} 条${res.skippedMessages ? `（跳过 ${res.skippedMessages} 条）` : ''}\n\n`
                        await deliverRichCard(ctx, {...card, html: `${note}${card.html}`}, {edit: true, threadId})
                    }
                    return
                }
                const res = await ForumMigrationService.getInstance().popOutTopicToStandalone(binding.wxId, {
                    copyDelta: action === 'pop:sync',
                    closeTopic: true,
                    setPreferStandalone: true,
                })
                const lines = [
                    `<b>已提取为独立群</b> · ${FormatUtils.escapeHtml(res.name)}`,
                    res.reusedExisting
                        ? `• 已复用原独立群${res.unarchived ? '（已自动移出归档）' : ''}`
                        : '• 已新建专属独立群组',
                    action === 'pop:sync'
                        ? `• 已增量同步话题消息 ${res.copiedMessages} 条${res.skippedMessages ? `（跳过 ${res.skippedMessages} 条）` : ''}`
                        : '• 仅切换路由，未重复复制历史消息',
                    '• 后续新消息将直接进入该独立群（与全局话题模式共存），本话题已关闭',
                ]
                const kb: Array<Array<{text: string; callback_data?: string; url?: string}>> = []
                if (res.groupLink) kb.push([{text: '打开独立群', url: res.groupLink}])
                kb.push([{text: '关闭提示', callback_data: 'fm:close'}])
                await deliverRichCard(ctx, {html: lines.join('\n'), reply_markup: {inline_keyboard: kb}}, {edit: true, threadId})
            } catch (err: any) {
                await deliverRichCard(ctx, {
                    html: `❌ 操作失败：${FormatUtils.escapeHtml(String(err?.message || err))}`,
                    reply_markup: {inline_keyboard: [[{text: '关闭', callback_data: 'fm:close'}]]},
                }, {edit: true, threadId})
            }
            return
        }
        if (action === 'fold:sync' || action === 'fold:link') {
            const chatId = Number(ctx.chat?.id || 0)
            const group = await this.bindGroupService.getByChatId(chatId)
            if (!group?.wxId) {
                await ctx.answerCbQuery('未找到当前独立群绑定', {show_alert: true}).catch(() => undefined)
                return
            }
            await ctx.answerCbQuery(action === 'fold:sync' ? '正在同步增量并收入话题…' : '正在切入话题并归档…').catch(() => undefined)
            try {
                const res = await ForumMigrationService.getInstance().foldGroupToTopic(group.wxId, {
                    copyDelta: action === 'fold:sync',
                    archiveGroup: true,
                })
                const lines = [
                    `<b>已收入话题模式</b> · ${FormatUtils.escapeHtml(res.name)}`,
                    action === 'fold:sync'
                        ? `• 已增量同步本群消息 ${res.copiedMessages} 条${res.skippedMessages ? `（跳过 ${res.skippedMessages} 条）` : ''}`
                        : '• 未复制旧历史，已在话题保留本归档群的直达链接',
                    res.archivedGroup ? '• 本独立群已移入 Telegram 归档列表（历史完好保留）' : '• 后续新消息将进入对应话题',
                ]
                const kb: Array<Array<{text: string; callback_data?: string; url?: string}>> = []
                if (res.topicLink) kb.push([{text: '打开对应话题', url: res.topicLink}])
                kb.push([{text: '关闭提示', callback_data: 'fm:close'}])
                await deliverRichCard(ctx, {html: lines.join('\n'), reply_markup: {inline_keyboard: kb}}, {edit: true})
            } catch (err: any) {
                await deliverRichCard(ctx, {
                    html: `❌ 收入话题失败：${FormatUtils.escapeHtml(String(err?.message || err))}`,
                    reply_markup: {inline_keyboard: [[{text: '关闭', callback_data: 'fm:close'}]]},
                }, {edit: true})
            }
        }
    }

    private async handleAiCommand(ctx: Context) {
        if (await this.bindGroupService.isManagedForum(ctx.chat?.id)
            && !await this.bindGroupService.resolveTelegram(ctx.chat.id, this.currentThread(ctx))) {
            await ctx.reply('请在已绑定的话题中使用 /ai。', {message_thread_id: this.currentThread(ctx)})
            return
        }
        const text = ctx.text || ''
        const args = text.replace(/^\/ai(@\w+)?\s*/i, '').trim()
        const [action] = args.split(/\s+/).filter(Boolean)
        const aiOptions = this.parseAiCommandOptions(args)

        if (!args || action === 'help') {
            await deliverRichCard(ctx, {
                html: [
                    `<b>AI</b>`,
                    `<code>/ai status</code>`,
                    FormatUtils.escapeHtml(this.i18n.t('ai.help.generate')),
                    FormatUtils.escapeHtml(this.i18n.t('ai.help.context')),
                    FormatUtils.escapeHtml(this.i18n.t('ai.help.context_config')),
                    '',
                    `<i>${FormatUtils.escapeHtml(this.i18n.t('ai.help.config'))}</i>`
                ].join('\n'),
            })
            return
        }

        if (action === 'status') {
            const appConfig = await this.configurationService.getConfig()
            await deliverRichCard(ctx, {
                html: [
                    `<b>AI Status</b>`,
                    `API Key：<code>${FormatUtils.escapeHtml(config.AI_API_KEY ? this.i18n.t('ai.status.configured') : this.i18n.t('ai.status.not_configured'))}</code>`,
                    `API URL：<code>${FormatUtils.escapeHtml(config.AI_API_URL || this.i18n.t('ai.status.not_configured'))}</code>`,
                    `Model：<code>${FormatUtils.escapeHtml(config.AI_MODEL || 'gpt-4o-mini')}</code>`,
                    `Context：<code>${FormatUtils.escapeHtml(String(appConfig.aiContextLimit || config.AI_CONTEXT_LIMIT || 20))}</code>`
                ].join('\n'),
            })
            return
        }

        if (action === 'context') {
            await this.handleAiContextConfigCommand(ctx, args)
            return
        }

        if (!ctx.chat?.id) {
            await ctx.reply(this.i18n.t('ai.error.no_chat'))
            return
        }

        if (!config.AI_API_KEY || !config.AI_API_URL) {
            await ctx.reply(this.i18n.t('ai.error.not_configured'))
            return
        }

        const waitingMessage = await ctx.reply(this.i18n.t('ai.generating'))
        try {
            const appConfig = await this.configurationService.getConfig()
            const defaultContextLimit = appConfig.aiContextLimit || (config.AI_CONTEXT_LIMIT > 0 ? config.AI_CONTEXT_LIMIT : 20)
            const contextLimit = aiOptions.contextLimit || defaultContextLimit
            const recentMessages = await this.messageService.listRecentByChatId(ctx.chat.id, contextLimit * 3, this.currentThread(ctx))
            const wxClient = TelegramBotClient.getSpyClient('wxClient') as WeChatClient
            const selfWxId = wxClient?.wxInfo?.wxid || ''
            const suggestion = await AiReplyService.getInstance().generateReplySuggestion(recentMessages, aiOptions.instruction, contextLimit, this.i18n.getLanguage(), selfWxId)
            const formattedSuggestion = AiReplyService.getInstance().formatSuggestionsForTelegram(suggestion)
            await ctx.telegram.editMessageText(ctx.chat.id, waitingMessage.message_id, undefined, formattedSuggestion, {parse_mode: 'MarkdownV2'}).catch(async () => {
                await ctx.reply(formattedSuggestion, {parse_mode: 'MarkdownV2'})
            })
        } catch (error) {
            const errorMessage = this.i18n.t('ai.error.generate_failed', {
                error: error.message || String(error)
            })
            await ctx.telegram.editMessageText(ctx.chat.id, waitingMessage.message_id, undefined, errorMessage).catch(async () => {
                await ctx.reply(errorMessage)
            })
        }
    }

    private async handleAiContextConfigCommand(ctx: Context, args: string) {
        const tokens = args.split(/\s+/).filter(Boolean)
        const parsed = parseInt(tokens[1] || '', 10)
        if (Number.isNaN(parsed) || parsed <= 0) {
            await ctx.reply(this.i18n.t('ai.error.invalid_context_limit'))
            return
        }

        const appConfig = await this.configurationService.getConfig()
        appConfig.aiContextLimit = parsed
        await this.configurationService.saveConfig(appConfig)
        await ctx.reply(this.i18n.t('ai.context_saved', {
            count: String(parsed)
        }))
    }

    private parseAiCommandOptions(args: string): {contextLimit?: number, instruction: string} {
        const tokens = args.split(/\s+/).filter(Boolean)
        const instructionTokens: string[] = []
        let contextLimit: number | undefined

        for (let i = 0; i < tokens.length; i++) {
            const token = tokens[i]
            if (token === '-n' || token === '--context') {
                const parsed = parseInt(tokens[i + 1] || '', 10)
                if (!Number.isNaN(parsed) && parsed > 0) {
                    contextLimit = parsed
                    i++
                    continue
                }
            }

            if (token.startsWith('--context=')) {
                const parsed = parseInt(token.replace('--context=', ''), 10)
                if (!Number.isNaN(parsed) && parsed > 0) {
                    contextLimit = parsed
                    continue
                }
            }

            instructionTokens.push(token)
        }

        return {
            contextLimit,
            instruction: instructionTokens.join(' ')
        }
    }

    private loginWechatClient() {
        if (!TelegramBotClient.getSpyClient('wxClient')) {
            const clientFactory = new ClientFactory()
            TelegramBotClient.addSpyClient({
                interfaceId: 'wxClient',
                client: clientFactory.create('wxClient')
            })
        }
        if (!TelegramBotClient.getSpyClient('wxClient').hasLogin) {
            TelegramBotClient.getSpyClient('wxClient').login()
        }
    }

    private loginMTPClient() {
        if (!TelegramBotClient.getSpyClient('botMTPClient')) {
            const clientFactory = new ClientFactory()
            TelegramBotClient.addSpyClient({
                interfaceId: 'botMTPClient',
                client: clientFactory.create('botMTPClient')
            })
        }
        if (!TelegramBotClient.getSpyClient('botMTPClient').hasLogin) {
            TelegramBotClient.getSpyClient('botMTPClient').login()
        }
    }

    private emojiProbe?:TelegramEmojiProbe
    private emojiGroupExceptions = new Map<string,{at:number;allowed:boolean}>()

    private async prepareTelegramEmoji(chatId:number|string):Promise<boolean> {
        if(!this.hasLogin || !this.chatId)return false
        this.emojiProbe ||= new TelegramEmojiProbe(telegramDisplay.emoji,Date.now,15000,'storage/telegram-emoji-probe.json')
        let status = this.emojiProbe.status(this.chatId)
        if(status.state === 'unknown' && ((!status.retryAfter && !status.lastProbeFailed) || status.probing)){
            await this.probeTelegramCustomEmoji()
            status = this.emojiProbe.status(this.chatId)
        }
        if(status.state === 'supported')return true
        // A boosted supergroup's own emoji pack is an independent entitlement.
        if(status.state === 'unsupported' && Number(chatId) < 0){
            const key = `${telegramDisplay.emoji.generation}:${chatId}`,cached = this.emojiGroupExceptions.get(key)
            if(cached && Date.now() - cached.at < 60000)return cached.allowed
            const chat = await this.client.telegram.getChat(chatId)
            const allowed = chat.type === 'supergroup' && Boolean((chat as {custom_emoji_sticker_set_name?:string}).custom_emoji_sticker_set_name)
            if(this.emojiGroupExceptions.size >= 100)this.emojiGroupExceptions.delete(this.emojiGroupExceptions.keys().next().value)
            this.emojiGroupExceptions.set(key,{at:Date.now(),allowed})
            return allowed
        }
        return false
    }

    public async getTelegramDisplayStatus() {
        const settings = await this.configurationService.getConfig()
        const available = Boolean(this.hasLogin && this.client.botInfo?.id && settings?.chatId > 0)
        if(available)telegramDisplay.configure(this.client.botInfo.id,settings.chatId)
        this.emojiProbe ||= new TelegramEmojiProbe(telegramDisplay.emoji,Date.now,15000,'storage/telegram-emoji-probe.json')
        return {...this.emojiProbe.status(settings?.chatId),available,enabled:config.WECHAT_CUSTOM_EMOJI_ENABLED,
            mode:telegramDisplay.mode(settings?.chatId),
            effective:available && config.WECHAT_CUSTOM_EMOJI_ENABLED && telegramDisplay.allows('customEmoji',settings.chatId)}
    }

    public async probeTelegramCustomEmoji() {
        const settings = await this.configurationService.getConfig()
        if(!this.hasLogin || !this.client.botInfo?.id || !Number.isSafeInteger(settings?.chatId) || settings.chatId <= 0)
            throw Object.assign(new Error('telegramOffline'),{code:'telegramOffline',status:503})
        telegramDisplay.configure(this.client.botInfo.id,settings.chatId)
        const botId = this.client.botInfo.id,telegram = this.client.telegram
        this.emojiProbe ||= new TelegramEmojiProbe(telegramDisplay.emoji,Date.now,15000,'storage/telegram-emoji-probe.json')
        await this.emojiProbe.run(settings.chatId,async(iconId,signal)=>{
            const reply_markup = {inline_keyboard:[[{text:'原生表情检测',icon_custom_emoji_id:iconId,copy_text:{text:`原生表情检测 ${Date.now()}`}}]]}
            const id = this.emojiProbe.messageId(botId,settings.chatId)
            if(id){
                try {return await telegram.callApi('editMessageReplyMarkup',{chat_id:settings.chatId,message_id:id,reply_markup},{signal})}
                catch(error){
                    if(error?.response?.error_code !== 400 || !/message (?:to edit not found|can't be edited)/i.test(error.response.description || ''))throw error
                }
            }
            const message = await telegram.callApi('sendMessage',{
                chat_id:settings.chatId,text:'Telegram 原生表情能力检测\n此消息用于自动选择微信表情的展示方式。',disable_notification:true,reply_markup,
            },{signal})
            this.emojiProbe.remember(botId,settings.chatId,message.message_id)
            return message
        })
        return this.getTelegramDisplayStatus()
    }

    private refreshDisplayMembership():void {
        // Reuse the already-authorized user account; never log in another account
        // or treat getMe on the Bot API as evidence about the human owner.
        const user = TelegramBotClient.getSpyClient('userMTPClient')
        if(typeof user?.client?.getMe !== 'function')return
        void user.client.getMe().then(me=>{
            const id = Number(me?.id?.toString())
            if(Number.isSafeInteger(id))telegramDisplay.observeOwner({id,is_bot:me.bot === true,is_premium:me.premium === true})
        }).catch(()=>{this.logger.debug('Telegram 主人会员状态暂不可用，保留兼容展示')})
    }

    public loginUserClient(): Promise<void> {
        // Startup, polling reconnect and /login must share one pending auth flow.
        if (this.userLoginTask) return this.userLoginTask
        this.userLoginTask = Promise.resolve().then(() => this.runUserClientLogin())
            .catch(error => {this.logger.error('Telegram 用户登录失败:', safeErrorDetails(error))})
            .finally(() => {
                this.waitInputCommand = undefined
                this.phoneNumber = undefined
                this.password = undefined
                this.phoneCode = ''
                this.userLoginTask = undefined
            })
        return this.userLoginTask
    }

    private async runUserClientLogin(): Promise<void> {
        if (!TelegramBotClient.getSpyClient('userMTPClient')) {
            const clientFactory = new ClientFactory()
            TelegramBotClient.addSpyClient({
                interfaceId: 'userMTPClient',
                client: clientFactory.create('userMTPClient')
            })
        }
        const userClient = TelegramBotClient.getSpyClient('userMTPClient')
        if (userClient.hasLogin) {
            this.refreshDisplayMembership()
            return
        }
        let promptUnavailable = false
        const sendPrompt: typeof this.client.telegram.sendMessage = (...args) =>
            this.client.telegram.sendMessage(...args).catch(error => {
                promptUnavailable = true
                throw error
            })
        const loginPromptTimeoutMs = 5 * 60 * 1000
        let interactiveLogin = false
        const authParams: UserAuthParams = {
            onError: async (err: Error): Promise<boolean> => {
                // If the Bot cannot deliver a prompt, do not spin in GramJS's flow.
                if (promptUnavailable) return true
                this.logger.error('认证错误:', err)
                return false
            },
            phoneNumber: async () => {
                interactiveLogin = true
                return new Promise((resolve, reject) => {
                    sendPrompt(this.chatId, this.i18n.t('auth.phone_number')).then(res => {
                        this.waitInputCommand = 'phoneNumber'
                        const started = Date.now()
                        const intervalId = setInterval(() => {
                            if (this.phoneNumber) {
                                const phoneNumber = this.phoneNumber
                                this.phoneNumber = undefined
                                clearInterval(intervalId)
                                void this.client.telegram.deleteMessage(this.chatId, res.message_id).catch(() => undefined)
                                resolve(phoneNumber)
                            } else if (Date.now() - started > loginPromptTimeoutMs) {
                                clearInterval(intervalId)
                                if (this.waitInputCommand === 'phoneNumber') this.waitInputCommand = undefined
                                void this.client.telegram.deleteMessage(this.chatId, res.message_id).catch(() => undefined)
                                reject(new Error('Phone number input timed out'))
                            }
                        }, 1000)
                        intervalId.unref?.()
                    }, reject)
                })
            },
            password: async () => {
                interactiveLogin = true
                return new Promise((resolve, reject) => {
                    sendPrompt(this.chatId, this.i18n.t('auth.password')).then(res => {
                        this.waitInputCommand = 'password'
                        const started = Date.now()
                        const intervalId = setInterval(() => {
                            if (this.password) {
                                const password = this.password
                                this.password = undefined
                                clearInterval(intervalId)
                                void this.client.telegram.deleteMessage(this.chatId, res.message_id).catch(() => undefined)
                                resolve(password)
                            } else if (Date.now() - started > loginPromptTimeoutMs) {
                                clearInterval(intervalId)
                                if (this.waitInputCommand === 'password') this.waitInputCommand = undefined
                                void this.client.telegram.deleteMessage(this.chatId, res.message_id).catch(() => undefined)
                                reject(new Error('Password input timed out'))
                            }
                        }, 1000)
                        intervalId.unref?.()
                    }, reject)
                })
            },
            phoneCode: async () => {
                interactiveLogin = true
                return new Promise((resolve, reject) => {
                    sendPrompt(this.chatId, `<b>${FormatUtils.escapeHtml(this.i18n.t('auth.verification_code_2'))}</b>\n\n<code>______</code>`, {
                        parse_mode: 'HTML',
                        reply_markup: {
                            inline_keyboard: [
                                [
                                    {text: '1', callback_data: 'num-1'},
                                    {text: '2', callback_data: 'num-2'},
                                    {text: '3', callback_data: 'num-3'}
                                ],
                                [
                                    {text: '4', callback_data: 'num-4'},
                                    {text: '5', callback_data: 'num-5'},
                                    {text: '6', callback_data: 'num-6'}
                                ],
                                [
                                    {text: '7', callback_data: 'num-7'},
                                    {text: '8', callback_data: 'num-8'},
                                    {text: '9', callback_data: 'num-9'}
                                ],
                                [
                                    {text: '⌫ 删除', callback_data: 'num-100', style: 'danger'},
                                    {text: '0', callback_data: 'num-0'},
                                    {text: '✅ 提交', callback_data: 'num-#', style: 'primary'},
                                ]
                            ]
                        }
                    }).then(res => {
                        const started = Date.now()
                        const intervalId = setInterval(() => {
                            if (this.phoneCode && this.phoneCode.endsWith('#')) {
                                const phoneCode = this.phoneCode
                                this.phoneCode = ''
                                clearInterval(intervalId)
                                void this.client.telegram.deleteMessage(this.chatId, res.message_id).catch(() => undefined)
                                resolve(phoneCode.substring(0, phoneCode.length - 1))
                            } else if (Date.now() - started > loginPromptTimeoutMs) {
                                clearInterval(intervalId)
                                this.phoneCode = ''
                                void this.client.telegram.deleteMessage(this.chatId, res.message_id).catch(() => undefined)
                                reject(new Error('Verification code input timed out'))
                            }
                        }, 1000)
                        intervalId.unref?.()
                    }, reject)
                })
            },
        }
        if (await userClient.login(authParams)) {
            this.refreshDisplayMembership()
            if (interactiveLogin) {
                void this.client.telegram.sendMessage(this.chatId, this.i18n.t('login.success')).catch(() => undefined)
            }
            this.loginWechatClient()
        }
    }

    private pollingHealth?: ReturnType<typeof installTelegramPollingHealth>

    getPollingHealth() {return this.pollingHealth?.snapshot()}

    private async botLaunch(bot: Telegraf) {
        this.pollingHealth ??= installTelegramPollingHealth(bot.telegram, {
            logger: this.logger, onChange: () => messageEvents?.publish({type: 'status'}),
        })
        let retryCount = 0

        // bot.launch 会在 long polling 运行期间一直等待；运行中的短暂网络错误
        // 由 Telegraf 自身持续重试。这里负责覆盖首次启动时网络尚未恢复，
        // 以及 polling 意外退出的场景，不能因为有限次数重试耗尽而永久假活。
        // eslint-disable-next-line no-constant-condition
        while (true) {
            this.pollingHealth.start()
            try {
                this.logger.info(`正在连接 Telegram Bot API（第 ${retryCount + 1} 次）；WebUI 已启动不代表 Bot 已上线`)
                await bot.launch({allowedUpdates:[...STICKER_COLLECTION_UPDATES]},() => {
                    this.isConnected = true
                    retryCount = 0
                    this.logger.info('Telegram API 连接成功，正在启动消息监听')
                    void ensureDefaultBotAvatar(bot.telegram,bot.botInfo.id).catch(()=>{
                        this.logger.warn('默认 Bot 头像初始化未完成（可能是 API 不支持或网络错误）；不会覆盖已有头像，不影响启动')
                    })

                    // 保存 botID
                    void this.configurationService.getConfig().then(async config => {
                        if (!config.botId || config.botId == 0) {
                            const botId = this.client.botInfo.id
                            config.botId = botId
                            await this.configurationService.saveConfig(config)
                        }
                        telegramDisplay.configure(this.client.botInfo.id,config.chatId)
                        this.hasLogin = true
                        if (config.chatId > 0) {
                            void this.configureMiniAppMenu(config.chatId)
                            this.loginUserClient()
                            // 登录 botMTP 客户端
                            this.loginMTPClient()
                        }
                    }).catch(err => this.logger.error('保存 botId 或初始化客户端失败:', safeErrorDetails(err)))
                })
                this.logger.warn('Telegram Bot polling 已停止，准备重新启动')
            } catch (error) {
                this.logger.error(`Telegram Bot 启动或监听失败 (第 ${retryCount + 1} 次):`, safeErrorDetails(error))
            } finally {
                this.pollingHealth.stop()
            }

            this.isConnected = false
            this.hasLogin = false
            retryCount++

            const delay = Math.min(
                this.RECONNECT_BASE_DELAY * Math.pow(2, retryCount - 1),
                300000 // 最大 5 分钟，之后持续重试
            )
            this.logger.info(`${delay}ms 后重新启动 Telegram Bot（不会放弃重试）...`)
            await new Promise(resolve => setTimeout(resolve, delay))
        }
    }

    private async dealWithCommand(ctx: Context, text: string) {
        // A pending custom-solitaire entry consumes the next plain text from the owner.
        const ownerId = ctx.from?.id
        if (ownerId && typeof text === 'string' && text.trim() && !text.trimStart().startsWith('/')) {
            const target = solitaireJoins.takePending(ownerId, ctx.chat?.id, this.currentThread(ctx))
            if (target) {
                await this.submitSolitaireContent(ctx, target, text)
                return true
            }
        }
        if (this.waitInputCommand === 'phoneNumber' && ctx.chat?.id === this.chatId) {
            this.waitInputCommand = undefined
            // 等待输入手机号
            this.phoneNumber = text
            await ctx.deleteMessage().catch(() => undefined)
            return true
        }

        if (this.waitInputCommand === 'password' && ctx.chat?.id === this.chatId) {
            this.waitInputCommand = undefined
            // 等待输入密码
            this.password = text
            await ctx.deleteMessage().catch(() => undefined)
            return true
        }
        return false
    }

    /**
     * 检查错误是否是超时类型错误
     * 超时错误时消息可能已经发送成功，不应该重试
     */
    private isTimeoutError(error: any): boolean {
        return error.code === 'ETIMEDOUT' ||
               error.code === 'ECONNRESET' ||
               error.code === 'ESOCKETTIMEDOUT' ||
               (error.message && error.message.includes('timeout'))
    }

    // 新增：同步发送文本消息，确保严格顺序
    private async sendTextMsgSynchronously(message: BaseMessage): Promise<boolean> {
        // 先验证 chatId 和格式化内容，确认可以发送后再保存数据库
        // 优先使用 message.chatId（已经在 WechatClient.onMessage 中设置好了）
        // 只有在 chatId 无效时才通过 wxId 查询数据库
        let targetChatId = message.chatId
        if (!targetChatId) {
            const bindGroup = await this.bindGroupService.resolveWechat(message.wxId, message.sender)
            if (!bindGroup) {
                this.logger.error(`文本消息发送失败: 未找到绑定群组 - wxId=${message.wxId}, msgId=${message.id}`)
                return false
            }
            targetChatId = bindGroup.chatId
            message.threadId = bindGroup.threadId
            message.conversationWxId = bindGroup.wxId
        }

        if (!targetChatId) {
            this.logger.error(`文本消息发送失败: chatId 无效 - wxId=${message.wxId}, msgId=${message.id}`)
            return false
        }

        message.chatId = targetChatId
        if ((!message.threadId || message.threadId === 1) && await this.bindGroupService.isManagedForum(targetChatId)) return false

        // 在这里进行格式化，如果格式化失败会抛出异常，在保存数据库之前被捕获
        const isEditingNotice = Boolean(message.param?.telegramUploadNoticeMessageId)
        const formatTextChunks = (suppress: boolean): string[] => {
            const displaySender = suppress ? '' : message.sender
            const formatted = FormatUtils.transformIdentityBodyStr(config.MESSAGE_DISPLAY, displaySender, message.content, message.memberName)
            const html = renderWechatCustomEmojiHtml(formatted, config.WECHAT_CUSTOM_EMOJI_ENABLED, undefined, targetChatId)
            const next = splitTelegramHtml(html, 4096)
            return next.length ? next : [html]
        }
        let suppressSender = !isEditingNotice && this.shouldCollapseSender(message)
        let chunks: string[]
        try {
            chunks = formatTextChunks(suppressSender)
        } catch (error) {
            this.logger.error(`文本消息格式化失败: ${message.id}`, error)
            return false
        }

        const attempt = this.telegramSendAttempt?.getStore()
        const progress = attempt?.outboxId ? await this.messageBufferService.textProgress(attempt.outboxId,chunks,message) : undefined
        if(progress){chunks = progress.chunks;attempt.checkpointed = true}

        // 所有验证通过后，才保存到数据库
        const messageEntity = this.createMessageEntity(message)
        await this.messageService.createOrUpdate(messageEntity)
        this.logger.debug(`开始发送文本消息: wxMsgId=${message.id}, chatId=${targetChatId}`)

        const option: Option = {
            message_thread_id: message.threadId,
            parse_mode: 'HTML'
        }
        if (message.param?.reply_id) {
            option.reply_id = message.param.reply_id
        }
        if (message.param?.inline_keyboard) {
            option.inline_keyboard = message.param.inline_keyboard
        }
        if (message.param?.nestedChatHistories?.length || message.param?.chatHistoryAttachments?.length) {
            const downloadableAttachments = this.getDownloadableChatHistoryAttachments(message.param?.chatHistoryAttachments || [])
            option.inline_keyboard = [
                ...this.buildNestedChatHistoryKeyboardByWxMsgId(message.id, message.param.nestedChatHistories || []),
                ...this.buildChatHistoryAttachmentKeyboardByWxMsgId(message.id, 'root', downloadableAttachments)
            ].flat()
        }

        let newMsg:{message_id:string|number}|undefined = progress?.ids.length ? {message_id:progress.ids[0]} : undefined
        let success = true

        // Persist each confirmed fragment. Known pre-connect failures resume at
        // the first unacknowledged fragment, never replaying the earlier prefix.
        if (chunks.length > 1) this.logger.debug(`长文本消息将分 ${chunks.length} 片发送: ${message.id}`)
        for (let i = progress?.ids.length || 0; i < chunks.length; i++) {
            const chunkStartedAt = Date.now()
            try {
                const noticeId = i === 0 && message.param?.telegramUploadNoticeMessageId
                const sent = await runWithRawWechatContent(() => this.sendTelegramRequest(targetChatId, async () => {
                    if(noticeId){
                        try {
                            const preview = resolveSenderLinkPreview(chunks[i])
                            await this.client.telegram.editMessageText(targetChatId,noticeId,undefined,chunks[i],{
                                parse_mode:'HTML',...(preview ? {link_preview_options: preview} : {}),reply_markup:{inline_keyboard:[option.inline_keyboard || []]},
                            })
                            return {message_id:noticeId}
                        } catch(error){
                            const reason = String(error?.response?.description || '')
                            if(error?.response?.error_code === 400 && /message is not modified/i.test(reason))return {message_id:noticeId}
                            if(error?.response?.error_code !== 400 || !/message to edit not found/i.test(reason))throw error
                        }
                    }
                    if (i === 0 && !progress?.ids.length && !isEditingNotice) {
                        const suppressNow = this.shouldCollapseSender(message)
                        if (suppressNow !== suppressSender) {
                            suppressSender = suppressNow
                            chunks = formatTextChunks(suppressNow)
                            if (progress) progress.chunks = chunks
                        }
                    }
                    const sentRes = await this.messageSender.sendText(targetChatId,chunks[i],option)
                    if (i === 0 && !isEditingNotice) {
                        this.recordDeliveredSender(message)
                    }
                    return sentRes
                }))
                if (i === 0) newMsg = sent
                if(progress){
                    try {
                        const id = Number(sent.message_id)
                        if(!Number.isSafeInteger(id) || id <= 0)throw new Error('Missing Telegram receipt')
                        progress.ids.push(id)
                        await this.messageBufferService.checkpoint(attempt.outboxId,progress)
                    } catch(error){this.currentDeliveryUncertain = true;throw error}
                }
            } catch (e) {
                if (attempt?.outboxId && this.currentDeliveryUncertain) {
                    const verified = await this.verifyRecentTelegramTextDelivery(targetChatId, chunks[i], chunkStartedAt, message.threadId)
                    if (verified.status === 'delivered') {
                        this.logger.info(`文本消息超时后回查确认已送达: wxMsgId=${message.id}, tgMsgId=${verified.messageId}`)
                        this.currentDeliveryUncertain = false
                        if (i === 0) newMsg = {message_id: verified.messageId}
                        if (progress) {
                            progress.ids.push(verified.messageId)
                            try {
                                await this.messageBufferService.checkpoint(attempt.outboxId, progress)
                            } catch {
                                this.currentDeliveryUncertain = true
                                success = false
                                break
                            }
                        }
                        continue
                    }
                    if (verified.status === 'missing') {
                        this.logger.warn(`文本消息超时后回查确认未送达，转为自动重试: wxMsgId=${message.id}, chatId=${targetChatId}`)
                        this.currentDeliveryUncertain = false
                        attempt.retryable = true
                    }
                }
                this.logger.error(`文本消息发送失败 (分片${i + 1}/${chunks.length}): ${message.id}`,safeErrorDetails(e))
                await this.dealException(e, message)
                success = false
                break
            }
        }

        if(newMsg && !success && !progress)this.currentDeliveryUncertain = true
        // 更新chatId
        if (newMsg && success) {
            messageEntity.tgBotMsgId = parseInt(newMsg.message_id + '')
            await this.messageService.createOrUpdate(messageEntity)
            if (!isEditingNotice) {
                this.recordDeliveredSender(message)
            }
            if (message.param?.nestedChatHistories?.length || message.param?.chatHistoryAttachments?.length) {
                try {
                    await this.attachChatHistoryButtons(
                        targetChatId,
                        messageEntity.tgBotMsgId,
                        message.param.nestedChatHistories || [],
                        message.param.chatHistoryAttachments || []
                    )
                } catch (e) {
                    this.logger.warn(`聊天记录按钮添加失败: wxMsgId=${message.id}, tgBotMsgId=${messageEntity.tgBotMsgId}`)
                }
            }
            this.logger.debug(`文本消息发送成功: wxMsgId=${message.id}, tgBotMsgId=${messageEntity.tgBotMsgId}`)
        } else if (!success) {
            this.logger.warn(`消息保存到数据库但 tgBotMsgId=0: wxMsgId=${message.id}, chatId=${targetChatId}`)
        }

        return success
    }

    private async attachChatHistoryButtons(chatId: number, tgBotMsgId: number, nestedChatHistories: {id: string, title: string}[], attachments: ChatHistoryAttachment[] = []) {
        const client = TelegramBotClient.getSpyClient('botClient').client as Telegraf
        const inlineKeyboard = this.buildNestedChatHistoryKeyboard(tgBotMsgId, nestedChatHistories)
        const downloadableAttachments = this.getDownloadableChatHistoryAttachments(attachments)
        inlineKeyboard.push(...this.buildChatHistoryAttachmentKeyboard(tgBotMsgId, 'root', downloadableAttachments))
        await this.sendTelegramRequest(chatId, () => client.telegram.editMessageReplyMarkup(chatId, tgBotMsgId, undefined, {
            inline_keyboard: inlineKeyboard
        }))
    }

    private buildNestedChatHistoryKeyboard(tgBotMsgId: string | number, nestedChatHistories: {id: string, title: string}[]) {
        return nestedChatHistories.map((record, index) => [{
            text: nestedChatHistories.length === 1 ? '📂 展开聊天记录' : `📂 展开聊天记录 ${index + 1}`,
            callback_data: `chr:${tgBotMsgId}:${record.id}`
        }])
    }

    private buildNestedChatHistoryKeyboardByWxMsgId(wxMsgId: string, nestedChatHistories: {id: string, title: string}[]) {
        return nestedChatHistories.map((record, index) => ({
            text: nestedChatHistories.length === 1 ? '📂 展开聊天记录' : `📂 展开聊天记录 ${index + 1}`,
            callback_data: `chrw:${wxMsgId}:${record.id}`
        }))
    }

    private buildChatHistoryAttachmentKeyboard(tgBotMsgId: string | number, nestedId: string, attachments: ChatHistoryAttachment[]) {
        return attachments.map((attachment, index) => [{
            text: attachments.length === 1 ? this.getAttachmentButtonText(attachment) : `${this.getAttachmentButtonText(attachment)} ${index + 1}`,
            callback_data: `chrf:${tgBotMsgId}:${nestedId}:${attachment.id}`,
            style: 'primary' as const,
        }])
    }

    private buildChatHistoryAttachmentKeyboardByWxMsgId(wxMsgId: string, nestedId: string, attachments: ChatHistoryAttachment[]) {
        return attachments.map((attachment, index) => ({
            text: attachments.length === 1 ? this.getAttachmentButtonText(attachment) : `${this.getAttachmentButtonText(attachment)} ${index + 1}`,
            callback_data: `chrfw:${wxMsgId}:${nestedId}:${attachment.id}`,
            style: 'primary' as const,
        }))
    }

    private getDownloadableChatHistoryAttachments(attachments: ChatHistoryAttachment[]) {
        return attachments
    }

    private getAttachmentButtonText(attachment: ChatHistoryAttachment) {
        if (attachment.type === 'image') return '📥 下载图片'
        if (attachment.type === 'video') return '📥 下载视频'
        if (attachment.type === 'emoji') return '📥 下载表情'
        return '📥 下载文件'
    }

    private async sendRichRecord(stored:Message,path:string,layout:RecordLayout,attachments:ChatHistoryAttachment[],children:NestedChatHistory[],replyId?:number,wrap = (html:string)=>html):Promise<{message_id:number}|undefined> {
        if(!layout || !telegramDisplay.canAttempt('richMessage',stored.chatId))return
        const account = this.currentVoiceAccount()
        const prepared = await prepareRecordMessage(layout,attachments,a=>loadRecordPreview(a,account),wrap)
        if(!prepared)return
        const buttons = [...this.buildNestedChatHistoryKeyboardByWxMsgId(stored.wxMsgId,children),...this.buildChatHistoryAttachmentKeyboardByWxMsgId(stored.wxMsgId,path,prepared.remaining)]
        const reply = {message_id:replyId}
        const send = (payload:typeof prepared.payload)=>this.sendTelegramRequest<{message_id:number}>(stored.chatId,()=>this.client.telegram.callApi('sendRichMessage',{
            ...payload,chat_id:stored.chatId,message_thread_id:stored.threadId,
            ...(replyId ? {reply_parameters:prepared.multipart ? JSON.stringify(reply) : reply} : {}),
            ...(buttons.length ? {reply_markup:{inline_keyboard:buttons.map(b=>[b])}} : {}),
        }))
        try {
            let sent:{message_id:number}
            try {sent = await send(prepared.payload)} catch(error){
                const response = error?.response
                if(!prepared.unstyled || this.currentDeliveryUncertain || response?.error_code !== 400 ||
                    !/unsupported (?:start tag|attribute)|can't parse entities|invalid .*html|(?:tg-button|button[_ ](?:type|style)|style|css|attribute).*(?:unsupported|invalid|not allowed)/i.test(response.description || ''))throw error
                sent = await send(prepared.unstyled)
            }
            if(!Number.isSafeInteger(sent?.message_id) || sent.message_id <= 0){this.currentDeliveryUncertain = true;throw new Error('Missing rich record receipt')}
            return sent
        }catch(error){
            if(articleMessageRejected(error) && !this.currentDeliveryUncertain){
                if(error?.response?.error_code === 404 || /not supported|unsupported/i.test(error?.response?.description || ''))telegramDisplay.reject('richMessage',stored.chatId)
                return undefined
            }
            throw error
        }
    }

    private async loadStoredChatHistory(storedMessage: Message) {
        const msgJson = WxMessage.getXmlToJson(storedMessage.source_text)
        const recordJson = WxMessage.getXmlToJson(msgJson.msg.appmsg.recorditem)
        const wxId = storedMessage.conversationWxId || storedMessage.toWxid
        const binding = wxId
            ? (typeof this.bindGroupService.getBindingByWxId === 'function'
                ? await this.bindGroupService.getBindingByWxId(wxId)
                : await this.bindGroupService.getByWxId(wxId))
            : undefined
        const official = binding?.forumCategory === 'official'
            ? true
            : binding?.forumCategory && binding.forumCategory !== 'unified'
                ? false
                : wxId && !wxId.endsWith('@chatroom')
                    ? ((await WechatAccountClassificationService.getInstance().isOfficialAccount(wxId)) || (!binding?.forumCategory && Boolean(storedMessage.threadId)))
                    : false
        const kind = wxId ? messageIdentityKind(wxId, official, storedMessage.threadId, binding?.forumCategory) : 'room'
        return getChatHistory(recordJson, {type: () => storedMessage.source_type, text: () => storedMessage.source_text}, WxMessage.Type, WxMessage.getXmlToJson, '', {kind,topic:binding?.name || ''})
    }

    private async replyNestedChatHistory(ctx: Context, storedMessage: Message | undefined, replyToMessageId: number, nestedId: string) {
        if (!this.belongsToContext(storedMessage, ctx) || !storedMessage?.source_text) {
            await ctx.answerCbQuery('聊天记录已过期')
            return
        }

        const chatHistory = await this.loadStoredChatHistory(storedMessage)
        const nestedRecord = this.findNestedChatHistory(chatHistory.nestedRecords, nestedId)
        if (!nestedRecord) {
            await ctx.answerCbQuery('没有找到内层聊天记录')
            return
        }

        const acknowledged = nestedRecord.layout && telegramDisplay.canAttempt('richMessage',storedMessage.chatId)
        if(acknowledged){
            await ctx.answerCbQuery('正在展开').catch(()=>undefined)
            if(await this.sendRichRecord(storedMessage,nestedId,nestedRecord.layout,nestedRecord.attachments,nestedRecord.nestedRecords,replyToMessageId || storedMessage.tgBotMsgId))return
        }
        const replyOptions: any = {
            message_thread_id: storedMessage.threadId,
            parse_mode: 'HTML',
            reply_parameters: {
                message_id: replyToMessageId || storedMessage.tgBotMsgId
            }
        }
        const downloadableAttachments = this.getDownloadableChatHistoryAttachments(nestedRecord.attachments)
        if (nestedRecord.nestedRecords.length > 0 || downloadableAttachments.length > 0) {
            replyOptions.reply_markup = {
                inline_keyboard: [
                    ...this.buildNestedChatHistoryKeyboardByWxMsgId(storedMessage.wxMsgId, nestedRecord.nestedRecords).map(button => [button]),
                    ...this.buildChatHistoryAttachmentKeyboardByWxMsgId(storedMessage.wxMsgId, nestedId, downloadableAttachments).map(button => [button])
                ]
            }
        }

        const html = renderWechatCustomEmojiHtml(nestedRecord.content, config.WECHAT_CUSTOM_EMOJI_ENABLED, undefined, ctx.chat?.id)
        for (const chunk of splitTelegramHtml(html, 4096)) {
            await sendTelegramHtml(ctx.chat.id,chunk,config.WECHAT_CUSTOM_EMOJI_ENABLED,4096,text=>ctx.reply(text,replyOptions),()=>true,'botApi',
                (sent,text)=>ctx.telegram.editMessageText(ctx.chat.id,sent.message_id,undefined,text,replyOptions))
        }
        if(!acknowledged)await ctx.answerCbQuery('已展开')
    }

    private async findChatHistoryAttachment(storedMessage: Message, nestedId: string, attachmentId: string): Promise<ChatHistoryAttachment | undefined> {
        const chatHistory = await this.loadStoredChatHistory(storedMessage)
        if (nestedId === 'root') {
            return chatHistory.attachments.find(attachment => attachment.id === attachmentId)
        }
        const nestedRecord = this.findNestedChatHistory(chatHistory.nestedRecords, nestedId)
        return nestedRecord?.attachments.find(attachment => attachment.id === attachmentId)
    }

    private findNestedChatHistory(nestedRecords: NestedChatHistory[], nestedId: string): NestedChatHistory | undefined {
        for (const record of nestedRecords) {
            if (record.id === nestedId) {
                return record
            }

            const childRecord = this.findNestedChatHistory(record.nestedRecords || [], nestedId)
            if (childRecord) {
                return childRecord
            }
        }

        return undefined
    }

    public async downloadChatHistoryAttachment(
        attachment: ChatHistoryAttachment,
        storedMessage: Message,
        onProgress?: (downloaded: number, total: number) => void,
    ): Promise<Buffer> {
        const result = await this.downloadChatHistoryAttachmentSource(attachment, storedMessage, onProgress)
        try {
            if (Buffer.isBuffer(result.source)) return result.source
            return await fs.promises.readFile(result.source.filePath)
        } finally {
            await result.cleanup?.().catch(() => undefined)
        }
    }

    private async downloadChatHistoryAttachmentSource(
        attachment: ChatHistoryAttachment,
        storedMessage: Message,
        onProgress?: (downloaded: number, total: number) => void,
        options?: WechatMediaDownloadOptions,
    ): Promise<{ source: Buffer | { filePath: string; size: number }; cleanup?: () => Promise<void> }> {
        if (attachment.type === 'emoji') {
            const downloaded = await downloadRecordEmojiBuffer(attachment.payload, {onProgress})
            const ext = downloaded.ext || 'gif'
            if (!attachment.fileName.toLowerCase().endsWith(`.${ext}`)) {
                attachment.fileName = attachment.fileName.replace(/\.[^.]+$/, '') + `.${ext}`
            }
            return {source: downloaded.buffer}
        }

        const wxConfig = await wxConfigService.get()
        const wxid = wxConfig?.wxid || ''
        const expectedSize = Number(attachment.payload.dataLen || 0)

        const tryStreamRecordItem = async (body: Record<string, unknown>, md5?: string, strictLargeFile = false) => {
            if (!config.BASE_API || expectedSize <= 0) return undefined
            try {
                const streamed = await streamCdnRecordItem(config.BASE_API, body, {
                    size: expectedSize,
                    md5,
                    onProgress,
                    streamToDir: options?.streamToDir,
                    streamThresholdBytes: options?.streamThresholdBytes,
                })
                if (streamed.filePath) {
                    return {source: {filePath: streamed.filePath, size: streamed.size}, cleanup: streamed.cleanup}
                }
                if (streamed.buffer) {
                    return {source: streamed.buffer}
                }
            } catch (error) {
                const msg = (error as any)?.message || String(error)
                this.logger.warn(`聊天记录附件快速流式下载失败: type=${attachment.type}, size=${expectedSize}, reason=${msg}`)
                if (msg.includes('通道忙') || (strictLargeFile && expectedSize > 20 * 1024 * 1024)) {
                    throw error
                }
            }
            return undefined
        }

        if (attachment.type === 'video') {
            const body = {
                Wxid: wxid,
                CdnDataKey: attachment.payload.rawCdnDataKey,
                CdnDataUrl: attachment.payload.cdnDataUrl,
                DataId: attachment.payload.dataId || attachment.id,
                DataSize: expectedSize,
                DataType: 4,
                IsThumb: 0,
                FullMd5: attachment.payload.fullMd5 || '',
                Diagnostic: false
            }
            const streamed = await tryStreamRecordItem(body, attachment.payload.fullMd5)
            if (streamed) {
                const header = Buffer.isBuffer(streamed.source)
                    ? streamed.source.subarray(0, 12)
                    : await (async () => {
                        const fh = await fs.promises.open((streamed.source as {filePath: string}).filePath, 'r')
                        try {
                            const buf = Buffer.alloc(12)
                            await fh.read(buf, 0, 12, 0)
                            return buf
                        } finally {
                            await fh.close()
                        }
                    })()
                if (header.length >= 12 && header.subarray(4, 8).toString() === 'ftyp') {
                    return streamed
                }
                await streamed.cleanup?.().catch(() => undefined)
                throw new Error('聊天记录视频返回格式不是 MP4')
            }
            // Forwarded records have CDN credentials, not the ordinary video's
            // 32-bit MsgId. Download the full video with the server's type-4 path.
            const response = await toolsApi.CdnDownloadRecordItem(body)
            if (response.data?.Success !== true || Number(response.data?.Code) !== 0) {
                throw new Error('聊天记录视频下载失败')
            }
            const buffer = this.extractImageDownloadBuffer(response.data)
            if (buffer.length < 12 || buffer.subarray(4, 8).toString() !== 'ftyp') {
                throw new Error('聊天记录视频返回格式不是 MP4')
            }
            onProgress?.(buffer.length, expectedSize || buffer.length)
            return {source: buffer}
        }
        if (attachment.type === 'image') {
            const recordItemAesKey = attachment.payload.rawFileAesKey || attachment.payload.fileAesKey
            this.logger.info(`下载聊天记录图片附件(recorditem): dataSize=${expectedSize}`)
            const body = {
                CdnDataKey: recordItemAesKey,
                CdnDataUrl: attachment.payload.fileNo,
                DataId: attachment.id,
                DataSize: expectedSize,
                FullMd5: attachment.payload.fullMd5 || '',
                IsThumb: 0,
                Wxid: wxid
            }
            const streamed = await tryStreamRecordItem(body, attachment.payload.fullMd5)
            if (streamed) return streamed
            const response = await toolsApi.CdnDownloadRecordItem(body)
            this.logger.info(`下载聊天记录图片附件(recorditem): message=${response.data?.Message}, success=${response.data?.Success}, dataKeys=${Object.keys(response.data?.Data || {}).join(',')}`)
            if (response.data?.Message === '成功' || response.data?.Success === true) {
                try {
                    const buffer = this.extractImageDownloadBuffer(response.data)
                    onProgress?.(buffer.length, expectedSize || buffer.length)
                    return {source: buffer}
                } catch (e) {
                    this.logger.warn('聊天记录图片 recorditem CDN 返回成功但解析失败，尝试分片下载')
                }
            }

            const buffer = await this.downloadImageAttachmentChunks(attachment, wxid, storedMessage, onProgress)
            return {source: buffer}
        }

        if (attachment.type === 'file') {
            const recordItemKey = attachment.payload.rawCdnDataKey || attachment.payload.cdnDataKey
            this.logger.info(`下载聊天记录文件附件(recorditem): dataSize=${expectedSize}`)
            const body = {
                CdnDataKey: recordItemKey,
                CdnDataUrl: attachment.payload.cdnDataUrl,
                DataId: attachment.id,
                DataSize: expectedSize,
                DataType: 8,
                FullMd5: attachment.payload.fullMd5 || '',
                IsThumb: 0,
                Wxid: wxid
            }
            const streamed = await tryStreamRecordItem(body, attachment.payload.fullMd5, true)
            if (streamed) return streamed
            const buffer = await this.downloadRecordItemFileAttachment(attachment, wxid)
            onProgress?.(buffer.length, expectedSize || buffer.length)
            return {source: buffer}
        }

        const buffer = await this.downloadFileAttachmentChunks(attachment, wxid)
        onProgress?.(buffer.length, expectedSize || buffer.length)
        return {source: buffer}
    }

    private extractImageDownloadBuffer(responseData: any): Buffer {
        const bufferSource = responseData?.Data?.Image?.Image ||
            responseData?.Data?.Image ||
            responseData?.Image?.Image ||
            responseData?.Image ||
            this.findDownloadBufferSource(responseData, ['Base64', 'base64', 'Buffer', 'buffer', 'Image', 'image'])
        const buffer = this.decodeDownloadBuffer(bufferSource)
        if (!buffer.length) {
            throw new Error(`Decoded image buffer is empty, sourceType=${typeof bufferSource}`)
        }
        this.logger.info(`聊天记录图片附件解析完成: size=${this.formatBytes(buffer.length)}`)
        return buffer
    }

    private async downloadRecordItemFileAttachment(attachment: ChatHistoryAttachment, wxid: string): Promise<Buffer> {
        const recordItemKey = attachment.payload.rawCdnDataKey || attachment.payload.cdnDataKey
        this.logger.info(`下载聊天记录文件附件(recorditem): dataSize=${attachment.payload.dataLen}`)
        try {
            const response = await toolsApi.CdnDownloadRecordItem({
                CdnDataKey: recordItemKey,
                CdnDataUrl: attachment.payload.cdnDataUrl,
                DataId: attachment.id,
                DataSize: attachment.payload.dataLen || 0,
                DataType: 8,
                FullMd5: attachment.payload.fullMd5 || '',
                IsThumb: 0,
                Wxid: wxid
            })
            if (response.data?.Success === true && Number(response.data?.Code) === 0) {
                const buffer = this.extractImageDownloadBuffer(response.data)
                const expected = Number(attachment.payload.dataLen || 0)
                if (expected > 0 && buffer.length !== expected) throw new Error('聊天记录文件长度不一致')
                return buffer
            }
        } catch {
            // Do not log Axios request details: they contain CDN credentials.
        }
        this.logger.warn('聊天记录文件 CDN 下载未完成，尝试文件分片下载')
        return await this.downloadFileAttachmentChunks(attachment, wxid)
    }

    private async downloadFileAttachmentChunks(attachment: ChatHistoryAttachment, wxid: string): Promise<Buffer> {
        const totalSize = Number(attachment.payload.dataLen || 0)
        if (!Number.isSafeInteger(totalSize) || totalSize <= 0 || totalSize > 0xffffffff || !attachment.payload.attachId) {
            throw new Error('Invalid file attachment size or identifier')
        }
        this.logger.info(`下载聊天记录文件附件: size=${totalSize}`)
        return await toolsApi.DownloadFileBuffer({
            AppID: attachment.payload.appId,
            AttachId: attachment.payload.attachId,
            DataLen: totalSize,
            UserName: attachment.payload.userName,
            Wxid: wxid
        })
    }

    private async downloadImageAttachmentChunks(
        attachment: ChatHistoryAttachment,
        wxid: string,
        storedMessage: Message,
        onProgress?: (downloaded: number, total: number) => void,
    ): Promise<Buffer> {
        const totalSize = Number(attachment.payload.dataLen || 0)
        const msgId = storedMessage.msgId
        const toWxidCandidates = [
            storedMessage.toWxid,
            storedMessage.wxSenderId,
            attachment.payload.toWxid,
            attachment.payload.userName
        ].filter(Boolean)
        const toWxidList = Array.from(new Set(toWxidCandidates))
        if (totalSize <= 0 || !msgId || toWxidList.length === 0) {
            throw new Error(`Invalid image download params: size=${totalSize}, msgId=${msgId}, toWxid=${toWxidList.join('|')}`)
        }

        const firstChunk = FileChunkHelper.getChunk(totalSize, 0)
        if (!firstChunk) {
            throw new Error('Invalid first image chunk')
        }

        let firstResp: any
        let selectedToWxid = ''
        let lastError: any
        for (const toWxid of toWxidList) {
            try {
                this.logger.info(`下载聊天记录图片分片: size=${totalSize}, msgId=${msgId}, toWxid=${toWxid}`)
                firstResp = await this.retryDownload(() => toolsApi.DownloadImg({
                    CompressType: 0,
                    DataLen: totalSize,
                    MsgId: Number(msgId),
                    Section: firstChunk,
                    ToWxid: toWxid,
                    Wxid: wxid
                }))
                selectedToWxid = toWxid
                break
            } catch (error) {
                lastError = error
            }
        }

        if (!firstResp) {
            throw lastError || new Error('Image download failed')
        }

        const firstChunkData = this.extractChunkDownloadBuffer(firstResp.data)
        const downloadedLength = firstChunkData.length || firstChunkData.buffer.length
        const chunks = FileChunkHelper.calculateChunks(totalSize, downloadedLength)
        let completeBuffer = firstChunkData.buffer
        onProgress?.(completeBuffer.length, totalSize)

        for (let i = 1; i < chunks.length; i++) {
            const chunk = chunks[i]
            const response = await this.retryDownload(() => toolsApi.DownloadImg({
                CompressType: 0,
                DataLen: totalSize,
                MsgId: Number(msgId),
                Section: chunk,
                ToWxid: selectedToWxid,
                Wxid: wxid
            }))
            const chunkData = this.extractChunkDownloadBuffer(response.data)
            completeBuffer = Buffer.concat([completeBuffer, chunkData.buffer])
            onProgress?.(completeBuffer.length, totalSize)
        }

        return completeBuffer
    }

    private extractChunkDownloadBuffer(responseData: any): {buffer: Buffer, length: number} {
        const data = responseData?.Data ?? responseData?.data ?? responseData
        const bufferNode = data?.data ?? data
        const bufferSource = bufferNode?.buffer ?? bufferNode?.Buffer ?? data?.buffer ?? data?.Buffer
        const length = Number(bufferNode?.iLen ?? bufferNode?.ILen ?? data?.iLen ?? data?.ILen ?? 0)
        return {
            buffer: this.decodeDownloadBuffer(bufferSource),
            length
        }
    }

    private async retryDownload(downloadFn: () => any): Promise<any> {
        let lastError: any
        for (let i = 0; i < 3; i++) {
            try {
                const response = await downloadFn()
                if (response?.data?.Data?.BaseResponse?.ret === 0) {
                    return response
                }
                lastError = new Error(`Download failed with ret code: ${response?.data?.Data?.BaseResponse?.ret}, message=${this.getDownloadErrorMessage(response?.data)}`)
            } catch (error) {
                lastError = error
            }
            if (i < 2) {
                await new Promise(resolve => setTimeout(resolve, 1000))
            }
        }
        throw new Error(`Download failed after 3 attempts. Last error: ${lastError?.message}`)
    }

    private getDownloadErrorMessage(responseData: any): string {
        const errMsg = responseData?.Data?.BaseResponse?.errMsg?.string ||
            responseData?.Data?.BaseResponse?.errMsg ||
            responseData?.Message ||
            responseData?.message ||
            ''
        if (typeof errMsg === 'string') {
            return errMsg
        }
        try {
            return JSON.stringify(errMsg)
        } catch {
            return String(errMsg)
        }
    }

    private decodeDownloadBuffer(bufferSource: any): Buffer {
        if (Buffer.isBuffer(bufferSource)) {
            return bufferSource
        }

        if (Array.isArray(bufferSource)) {
            return Buffer.from(bufferSource)
        }

        if (typeof bufferSource === 'string') {
            const base64 = bufferSource.replace(/^data:[^;]+;base64,/, '')
            return Buffer.from(base64, 'base64')
        }

        throw new Error('Unsupported download response format')
    }

    private findDownloadBufferSource(value: any, preferredKeys: string[] = []): any {
        if (!value) {
            return undefined
        }

        if (Buffer.isBuffer(value) || Array.isArray(value) || typeof value === 'string') {
            return value
        }

        if (typeof value !== 'object') {
            return undefined
        }

        const fallbackKeys = ['Image', 'image', 'Buffer', 'buffer', 'FileData', 'fileData', 'Base64', 'base64']
        for (const key of [...preferredKeys, ...fallbackKeys]) {
            if (value[key]) {
                const candidate = this.findDownloadBufferSource(value[key])
                if (candidate) {
                    return candidate
                }
            }
        }

        for (const key of Object.keys(value)) {
            const candidate = this.findDownloadBufferSource(value[key])
            if (candidate) {
                return candidate
            }
        }

        return undefined
    }

    private async handleChatHistoryAttachmentAction(
        ctx: Context,
        mode: 'wx' | 'bot',
        id: string,
        nestedId: string,
        attachmentId: string,
    ): Promise<void> {
        const storedMessage = mode === 'wx'
            ? await this.messageService.getByWxMsgId(id)
            : await this.messageService.getByBotMsgId(ctx.chat.id, Number(id), this.currentThread(ctx))
        if (!this.belongsToContext(storedMessage, ctx) || !storedMessage?.source_text) {
            await ctx.reply('原始聊天记录已过期，无法下载附件')
            return
        }

        const attachment = await this.findChatHistoryAttachment(storedMessage, nestedId, attachmentId)
        if (!attachment) {
            await ctx.reply('没有找到这个附件')
            return
        }

        const replyToMessageId = mode === 'wx'
            ? Number(ctx.callbackQuery?.message?.['message_id'] || storedMessage.tgBotMsgId || 0)
            : Number(id)
        const declaredSize = Number(attachment.payload?.dataLen || 0)
        const displayName = attachment.fileName || attachment.title || '合并消息附件'
        const prefix = declaredSize > 0 ? `${displayName} (${this.formatBytes(declaredSize)})` : displayName
        const initialText = buildTransferProgressText({
            prefix,
            stageLabel: '正在从微信下载…',
            percent: 0,
            transferredBytes: 0,
            totalBytes: declaredSize > 0 ? declaredSize : undefined,
        })
        const statusReplyOptions: any = {
            ...(storedMessage.threadId ? {message_thread_id: storedMessage.threadId} : {}),
            ...(replyToMessageId ? {reply_parameters: {message_id: replyToMessageId}} : {}),
        }
        const statusMessage = await ctx.reply(initialText, Object.keys(statusReplyOptions).length ? statusReplyOptions : undefined)
        const statusMessageId = Number(statusMessage?.message_id || 0)
        const progress = new TransferProgressTracker({
            chatId: ctx.chat.id,
            existingMessageId: statusMessageId || undefined,
            editMessage: async (msgId, text) => {
                await ctx.telegram.editMessageText(ctx.chat.id, msgId, undefined, text).catch(err => {
                    if (!String((err as any)?.message || err).includes('message is not modified')) throw err
                })
            },
            deleteMessage: async msgId => {
                await ctx.telegram.deleteMessage(ctx.chat.id, msgId)
            },
            onError: (stage, error) => {
                this.logger.warn(`合并消息附件进度消息 ${stage} 失败: id=${id}, error=${(error as any)?.message || error}`)
            }
        })
        let cleanup: (() => Promise<void>) | undefined
        try {
            const onDownloadProgress = (downloaded: number, total: number) => {
                const effectiveTotal = total || declaredSize
                const pct = effectiveTotal > 0 ? Math.round((downloaded / effectiveTotal) * 100) : 0
                progress.update('wx-download', pct, buildTransferProgressText({
                    prefix,
                    stageLabel: '正在从微信下载…',
                    percent: pct,
                    transferredBytes: downloaded,
                    totalBytes: effectiveTotal > 0 ? effectiveTotal : undefined,
                }))
            }
            const hasCustomDownloadOverride = Object.prototype.hasOwnProperty.call(this, 'downloadChatHistoryAttachment')
            let fileSource: Buffer | { filePath: string; size: number }
            if (hasCustomDownloadOverride) {
                fileSource = await this.downloadChatHistoryAttachment(attachment, storedMessage, onDownloadProgress)
            } else {
                const downloaded = await this.downloadChatHistoryAttachmentSource(
                    attachment,
                    storedMessage,
                    onDownloadProgress,
                    {streamToDir: path.join('save-files', 'wx-dl-tmp')},
                )
                fileSource = downloaded.source
                cleanup = downloaded.cleanup
            }

            const totalUploadBytes = Buffer.isBuffer(fileSource) ? fileSource.length : fileSource.size
            progress.update('tg-upload', 0, buildTransferProgressText({
                prefix,
                stageLabel: '正在上传到 Telegram…',
                percent: 0,
                transferredBytes: 0,
                totalBytes: totalUploadBytes,
            }))
            const sent = await this.sendChatHistoryAttachment(
                ctx.chat.id,
                fileSource,
                attachment,
                replyToMessageId,
                storedMessage.threadId,
                {
                    noticeMessageId: statusMessageId || undefined,
                    onUploadProgress: (uploaded, total) => {
                        const effectiveTotal = total || totalUploadBytes
                        const pct = effectiveTotal > 0 ? Math.round((uploaded / effectiveTotal) * 100) : 0
                        progress.update('tg-upload', pct, buildTransferProgressText({
                            prefix,
                            stageLabel: '正在上传到 Telegram…',
                            percent: pct,
                            transferredBytes: uploaded,
                            totalBytes: effectiveTotal,
                        }))
                    },
                },
            )
            if (!sent?.editedInPlace) {
                await progress.finishSuccess()
            }
        } catch (e) {
            await progress.finishFailure(`${prefix}\n下载失败: ${(e as any)?.message || e}`)
            throw e
        } finally {
            await cleanup?.().catch(() => undefined)
        }
    }

    private async sendChatHistoryAttachment(
        chatId: number,
        fileSource: Buffer | { filePath: string; size: number },
        attachment: ChatHistoryAttachment,
        replyToMessageId: number,
        threadId?: number,
        progressOptions?: {
            editMessageId?: number
            noticeMessageId?: number
            beforeFinalCommit?: () => Promise<void>
            onUploadProgress?: (uploaded: number, total: number) => void
        },
    ) {
        let fileType: 'animation' | 'document' | 'photo' | 'video' =
            attachment.type === 'image' ? 'photo' : attachment.type === 'video' ? 'video' : 'document'
        if (attachment.type === 'emoji') {
            const sniffed = Buffer.isBuffer(fileSource) ? sniffRecordEmojiImage(fileSource) : undefined
            fileType = sniffed?.ext === 'gif' ? 'animation' : 'photo'
        }
        const hideCaption = attachment.type === 'image' || attachment.type === 'emoji'
        return await this.sendWechatRetryFile(chatId, fileSource, {
            threadId,
            fileName: attachment.fileName,
            fileType,
            caption: hideCaption ? undefined : String(attachment.title ?? '').replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;'),
            replyToMessageId,
            editMessageId: progressOptions?.editMessageId,
            noticeMessageId: progressOptions?.noticeMessageId,
            beforeFinalCommit: progressOptions?.beforeFinalCommit,
            onUploadProgress: progressOptions?.onUploadProgress,
            useDedicatedUploadNotice: !progressOptions?.editMessageId,
        })
    }

    private async handleWechatChannelsResolveAction(ctx: Context, wxMsgId: string): Promise<void> {
        const storedMessage = await this.messageService.getByWxMsgId(wxMsgId)
        const callbackMessage = ctx.callbackQuery?.message as any
        const cardMessageId = Number(callbackMessage?.message_id || 0)
        if (!this.belongsToContext(storedMessage, ctx) || !storedMessage?.source_text) {
            await ctx.reply('原始视频号消息已过期，无法解析')
            return
        }

        const parsed = parseFinderFeedXml(storedMessage.source_text)
        if (!parsed) {
            await ctx.reply('无法解析该视频号消息')
            return
        }

        const isPhotoCard = Array.isArray(callbackMessage?.photo) && callbackMessage.photo.length > 0
        const firstMedia = parsed.mediaList[0]
        const baseCaption = formatChannelsCaption(storedMessage.sender || '', {
            nickname: parsed.nickname,
            desc: parsed.desc,
            durationSec: firstMedia?.videoPlayDuration || 0,
            isLive: parsed.isLive,
            isVideo: true,
            isFallback: true,
        })
        const retryMarkup = {inline_keyboard: [[{text: '🔄 重试解析视频', callback_data: `wch:${wxMsgId}`, style: 'primary' as const}]]}
        const editCard = async (html: string, replyMarkup?: { inline_keyboard: Array<Array<{ text: string; callback_data: string; style?: 'primary' | 'success' | 'danger' }>> }) => {
            if (!cardMessageId) return
            const markup = replyMarkup ?? {inline_keyboard: []}
            if (isPhotoCard) {
                await ctx.telegram.editMessageCaption(storedMessage.chatId, cardMessageId, undefined, html, {
                    parse_mode: 'HTML',
                    show_caption_above_media: true,
                    reply_markup: markup,
                } as any).catch(err => {
                    if (!String((err as any)?.message || err).includes('message is not modified')) throw err
                })
            } else {
                await ctx.telegram.editMessageText(storedMessage.chatId, cardMessageId, undefined, html, {
                    parse_mode: 'HTML',
                    reply_markup: markup,
                } as any).catch(err => {
                    if (!String((err as any)?.message || err).includes('message is not modified')) throw err
                })
            }
        }

        const progress = new TransferProgressTracker({
            chatId: storedMessage.chatId,
            existingMessageId: cardMessageId || undefined,
            editMessage: async (_msgId, text) => {
                await editCard(text)
            },
            deleteMessage: async msgId => {
                await ctx.telegram.deleteMessage(storedMessage.chatId, msgId)
            },
            onError: (stage, error) => {
                this.logger.warn(`视频号解析进度更新 ${stage} 失败: wxMsgId=${wxMsgId}, error=${(error as any)?.message || error}`)
            },
        })

        progress.update('channels-meta', 0, formatChannelsProgressCaption(baseCaption, {
            stageLabel: '正在获取视频号链接…',
            percent: 0,
        }), true)

        let tempFilePath: string | undefined
        try {
            const wx = TelegramBotClient.getSpyClient('wxClient') as WeChatClient
            const wxid = wx?.wxInfo?.wxid || (await wxConfigService.get())?.wxid || ''
            const resolved = await resolveWechatChannelsMessage(
                storedMessage.source_text,
                wxid,
                storedMessage.sender || '',
                {
                    strictVideo: true,
                    onProgress: (downloaded, total) => {
                        const pct = total > 0 ? Math.round((downloaded / total) * 100) : 0
                        progress.update('wx-download', pct, formatChannelsProgressCaption(baseCaption, {
                            stageLabel: '正在下载并解密视频…',
                            percent: pct,
                            transferredBytes: downloaded,
                            totalBytes: total > 0 ? total : undefined,
                        }))
                    },
                },
            )
            if (!resolved || resolved.kind !== 'video') {
                throw new Error('未获取到可播放的视频号视频')
            }

            tempFilePath = resolved.filePath
            const fileSource: Buffer | { filePath: string; size: number } = resolved.filePath
                ? {filePath: resolved.filePath, size: resolved.fileSize}
                : resolved.file
            const totalUploadBytes = resolved.fileSize

            progress.update('tg-upload', 0, formatChannelsProgressCaption(baseCaption, {
                stageLabel: '正在上传到 Telegram…',
                percent: 0,
                transferredBytes: 0,
                totalBytes: totalUploadBytes,
            }))

            const sent = await this.sendWechatRetryFile(storedMessage.chatId, fileSource, {
                retryWxMsgId: wxMsgId,
                noticeMessageId: cardMessageId || undefined,
                editMessageId: isPhotoCard && cardMessageId ? cardMessageId : undefined,
                editTargetIsMedia: isPhotoCard,
                beforeFinalCommit: isPhotoCard ? () => progress.stopWithoutDelete() : undefined,
                threadId: storedMessage.threadId,
                conversationWxId: storedMessage.conversationWxId,
                fileName: resolved.fileName,
                fileType: 'video',
                caption: resolved.caption,
                width: resolved.width,
                height: resolved.height,
                duration: resolved.duration,
                thumbnail: resolved.thumbnail,
                supportsStreaming: true,
                replyToMessageId: cardMessageId || undefined,
                onUploadProgress: (uploaded, total) => {
                    const effectiveTotal = total || totalUploadBytes
                    const pct = effectiveTotal > 0 ? Math.round((uploaded / effectiveTotal) * 100) : 0
                    progress.update('tg-upload', pct, formatChannelsProgressCaption(baseCaption, {
                        stageLabel: '正在上传到 Telegram…',
                        percent: pct,
                        transferredBytes: uploaded,
                        totalBytes: effectiveTotal,
                    }))
                },
            })

            await this.messageService.createOrUpdate(Object.assign(storedMessage, {type: 1, tgBotMsgId: Number(sent.message_id)}))
                .catch(() => this.logger.warn(`视频号视频已送达，但回执保存失败: wxMsgId=${wxMsgId}`))
            if (!sent.editedInPlace) {
                await progress.stopWithoutDelete()
                await editCard(baseCaption).catch(() => undefined)
            }
        } catch (e) {
            if (e instanceof TelegramUploadResultUnknownError) throw e
            const errMsg = FormatUtils.escapeHtml(String((e as any)?.message || e || '解析失败'))
            await progress.finishFailure('', async () => {
                await editCard(`${baseCaption}\n\n解析失败: ${errMsg}`, retryMarkup).catch(() => undefined)
            })
            throw e
        } finally {
            if (tempFilePath) {
                await fs.promises.unlink(tempFilePath).catch(() => undefined)
            }
        }
    }

    private async retryWechatMediaDownload(ctx: Context, wxMsgId: string, fileCard = false) {
        const storedMessage = await this.messageService.getByWxMsgId(wxMsgId)
        const callbackMessage = ctx.callbackQuery?.message
        const replyToMessageId = callbackMessage?.['message_id']
        if (!this.belongsToContext(storedMessage, ctx) || !storedMessage.source_text || !storedMessage.source_type) {
            await ctx.reply('原始消息记录不存在，无法重试下载')
            return
        }

        if(fileCard && (!replyToMessageId || storedMessage.tgBotMsgId !== replyToMessageId || storedMessage.source_type !== 'file' || storedMessage.type !== 0))return
        const fallbackBase = this.buildWechatRetryFallbackTitle(storedMessage)
        const baseText = fileCard
            ? String(callbackMessage?.['text'] || fallbackBase).split(/\n(?:⏳ |下载失败:|✅ )/)[0] || fallbackBase
            : fallbackBase
        const retryMarkup = {inline_keyboard:[[{text:'🔄 重试下载',callback_data:`${fileCard ? 'wfd' : 'wmr'}:${wxMsgId}`,style:'primary' as const}]]}
        const progress = new TransferProgressTracker({
            chatId: storedMessage.chatId,
            existingMessageId: replyToMessageId,
            editMessage: async (_msgId, text) => {
                await this.editWechatMediaRetryMessage(ctx, text, false)
            },
            deleteMessage: async msgId => {
                await ctx.telegram.deleteMessage(storedMessage.chatId, msgId)
            },
            onError: (stage, error) => {
                this.logger.warn(`微信文件下载进度消息 ${stage} 失败: wxMsgId=${wxMsgId}, error=${(error as any)?.message || error}`)
            }
        })
        progress.update('wx-download', 0, buildTransferProgressText({
            prefix: baseText,
            stageLabel: '正在从微信下载…',
            percent: 0,
        }), true)
        let filebox: any
        try {
            const wxMessage = this.buildWechatRetryMessage(storedMessage)
            const wx = TelegramBotClient.getSpyClient('wxClient') as WeChatClient
            const account = wx?.wxInfo?.wxid
            const talker = storedFileTalker(account,storedMessage.conversationWxId,storedMessage.wxSenderId,storedMessage.toWxid)
            filebox = await downloadWechatMedia(wxMessage,account,talker,config.BASE_API,(downloaded,total)=>{
                const pct = total > 0 ? Math.round((downloaded / total) * 100) : 0
                progress.update('wx-download', pct, buildTransferProgressText({
                    prefix: baseText,
                    stageLabel: '正在从微信下载…',
                    percent: pct,
                    transferredBytes: downloaded,
                    totalBytes: total,
                }))
            },{streamToDir: path.join('save-files', 'wx-dl-tmp')})
            if (!filebox) {
                throw new Error('下载结果为空')
            }

            const fileSource: Buffer | { filePath: string; size: number } = filebox.filePath && filebox.size
                ? {filePath: filebox.filePath, size: filebox.size}
                : await filebox.toBuffer()
            const totalUploadBytes = Buffer.isBuffer(fileSource) ? fileSource.length : fileSource.size
            progress.update('tg-upload', 0, buildTransferProgressText({
                prefix: baseText,
                stageLabel: '正在上传到 Telegram…',
                percent: 0,
                transferredBytes: 0,
                totalBytes: totalUploadBytes,
            }))
            const retryMsg = ctx.callbackQuery?.message as any
            const retryTargetIsMedia = Boolean(retryMsg?.photo || retryMsg?.video || retryMsg?.document || retryMsg?.animation)
            const sent = await this.sendWechatRetryFile(storedMessage.chatId, fileSource, {
                retryWxMsgId:wxMsgId,
                noticeMessageId:replyToMessageId,
                editMessageId:retryTargetIsMedia ? replyToMessageId : undefined,
                editTargetIsMedia:retryTargetIsMedia,
                beforeFinalCommit: retryTargetIsMedia ? () => progress.stopWithoutDelete() : undefined,
                threadId: storedMessage.threadId,
                conversationWxId: storedMessage.conversationWxId,
                fileName: filebox.name,
                fileType: this.wxTypeToTgFileType(wxMessage.type()),
                caption: storedMessage.sender,
                replyToMessageId: fileCard ? undefined : replyToMessageId,
                onUploadProgress: (uploaded, total) => {
                    const effectiveTotal = total || totalUploadBytes
                    const pct = effectiveTotal > 0 ? Math.round((uploaded / effectiveTotal) * 100) : 0
                    progress.update('tg-upload', pct, buildTransferProgressText({
                        prefix: baseText,
                        stageLabel: '正在上传到 Telegram…',
                        percent: pct,
                        transferredBytes: uploaded,
                        totalBytes: effectiveTotal,
                    }))
                }
            })
            // Once Telegram has acknowledged delivery, a bookkeeping/edit error
            // must never turn it back into a retryable file send.
            await this.messageService.createOrUpdate(Object.assign(storedMessage,{type:1,tgBotMsgId:Number(sent.message_id)}))
                .catch(()=>this.logger.warn(`重试文件已送达，但回执保存失败: wxMsgId=${wxMsgId}`))
            if (!sent.editedInPlace) {
                const deleted = await progress.finishSuccess()
                if (!deleted && replyToMessageId) {
                    await this.editWechatMediaRetryMessage(ctx, `${baseText}\n✅ 文件已发送`, false).catch(() => undefined)
                }
            }
        } catch (e) {
            if(e instanceof TelegramUploadResultUnknownError)throw e
            await progress.finishFailure('', async () => {
                await this.editWechatMediaRetryMessage(ctx, `${baseText}\n下载失败: ${e?.message || e}`, true, retryMarkup).catch(() => undefined)
            })
            throw e
        } finally {
            await filebox?.cleanup?.().catch(() => undefined)
        }
    }

    private buildWechatRetryMessage(storedMessage: Message): WxMessage {
        // Stored SDK types are names (e.g. "file"), while Message expects the
        // native MsgType. Numeric types from older saved messages remain valid.
        const mediaTypes: Record<string, number> = {
            [WxMessage.Type.File]: 49,
            [WxMessage.Type.Image]: 3,
            [WxMessage.Type.Video]: 43,
            [WxMessage.Type.Voice]: 34,
            [WxMessage.Type.Emoji]: 47
        }
        const storedType = String(storedMessage.source_type || '').trim()
        const nativeType = /^\d+$/.test(storedType) ? Number(storedType) : mediaTypes[storedType]
        if (!Number.isSafeInteger(nativeType) || nativeType <= 0) {
            throw new Error('原始消息类型不支持下载')
        }
        return new WxMessage({
            MsgId: Number(storedMessage.msgId || 0),
            FromUserName: storedMessage.wxSenderId || storedMessage.toWxid || '',
            ToUserName: storedMessage.toWxid || '',
            MsgType: nativeType,
            Content: storedMessage.source_text,
            CreateTime: storedMessage.createTime || Math.floor(Date.now() / 1000),
            NewMsgId: storedMessage.wxMsgId,
            xml: storedMessage.source_text
        } as any)
    }

    private async sendWechatRetryFile(chatId: number, fileSource: Buffer | { filePath: string; size: number }, options: {
        fileName: string
        threadId?: number
        conversationWxId?: string
        fileType: 'animation' | 'document' | 'audio' | 'photo' | 'video' | 'voice'
        caption?: string
        width?: number
        height?: number
        duration?: number
        thumbnail?: Buffer
        cover?: Buffer
        supportsStreaming?: boolean
        replyToMessageId?: number
        noticeMessageId?: number
        editMessageId?: number
        editTargetIsMedia?: boolean
        beforeFinalCommit?: () => Promise<void>
        useDedicatedUploadNotice?: boolean
        retryWxMsgId?: string
        onUploadProgress?: (uploaded: number, total: number) => void
    }): Promise<{ message_id: string | number, editedInPlace?: boolean }> {
        const isBuffer = Buffer.isBuffer(fileSource)
        const fileSize = isBuffer ? fileSource.length : fileSource.size
        if (['document', 'video', 'audio'].includes(options.fileType) && fileSize > TELEGRAM_BOT_API_UPLOAD_LIMIT) {
            const noticeId = !options.useDedicatedUploadNotice
                ? (options.noticeMessageId ?? options.replyToMessageId)
                : undefined
            return this.sendLargeDocumentViaTelegramApi({
                id: options.retryWxMsgId || `retry-${Date.now()}`,
                senderId: '',
                wxId: '',
                sender: options.caption || '',
                chatId,
                threadId: options.threadId,
                conversationWxId: options.conversationWxId,
                content: '',
                type: 1,
                file: {
                    fileName: options.fileName,
                    file: isBuffer ? fileSource : Buffer.alloc(0),
                    filePath: isBuffer ? undefined : fileSource.filePath,
                    fileSize,
                    sendType: options.fileType,
                    caption: options.caption,
                    width: options.width,
                    height: options.height,
                    duration: options.duration,
                    thumbnail: options.thumbnail,
                    cover: options.cover,
                    supportsStreaming: options.supportsStreaming,
                    onUploadProgress: options.onUploadProgress,
                },
                param: {
                    reply_id: options.replyToMessageId,
                    telegramUploadNoticeMessageId: noticeId,
                    editMessageId: options.editMessageId,
                    editTargetIsMedia: options.editTargetIsMedia,
                    beforeFinalCommit: options.beforeFinalCommit,
                }
            })
        }

        const fileBuffer = isBuffer ? fileSource : await fs.promises.readFile(fileSource.filePath)

        const client = TelegramBotClient.getSpyClient('botClient').client as Telegraf
        const sendOptions: any = {
            message_thread_id: options.threadId,
            parse_mode: 'HTML'
        }
        if (options.replyToMessageId) {
            sendOptions.reply_parameters = {
                message_id: options.replyToMessageId
            }
        }

        if(options.fileType === 'voice'){
            const button = wechatVoiceButton(this.currentVoiceAccount(),options.conversationWxId,options.retryWxMsgId)
            if(button)sendOptions.reply_markup = {inline_keyboard:[[button]]}
        }
        const prepared = await prepareTelegramMedia({buff:fileBuffer,filename:options.fileName,fileType:options.fileType})
        if (prepared.fileType === 'photo' && prepared.buff.length > 5 * 1024 * 1024) {
            prepared.fileType = 'document'
        }
        const captionAbove = ['photo', 'video', 'animation'].includes(prepared.fileType)
        const coverAssets = prepared.fileType === 'video'
            ? await prepareVideoCoverAssets(options.cover ?? options.thumbnail)
            : {}
        const videoDimensions = prepared.fileType === 'video' ? {
            ...(options.width ? {width: Math.round(options.width)} : {}),
            ...(options.height ? {height: Math.round(options.height)} : {}),
            ...(options.duration ? {duration: Math.round(options.duration)} : {}),
            ...(options.supportsStreaming ? {supports_streaming: true} : {}),
        } : {}
        const videoMeta = prepared.fileType === 'video' ? {
            ...videoDimensions,
            ...(coverAssets.thumbnail?.length ? {thumbnail: {source: coverAssets.thumbnail, filename: 'thumb.jpg'}} : {}),
            ...(coverAssets.cover?.length ? {cover: {source: coverAssets.cover, filename: 'cover.jpg'}} : {}),
        } : {}
        // This direct retry path also uploads multipart through pinned Telegraf.
        if(sendOptions.reply_parameters)sendOptions.reply_parameters = JSON.stringify(sendOptions.reply_parameters)
        const send = async (caption?:string):Promise<{message_id:number, editedInPlace?: boolean}> => {
            const file = {source:prepared.buff,filename:prepared.filename}
            if (options.editMessageId && prepared.fileType !== 'voice') {
                await options.beforeFinalCommit?.()
                try {
                    const edited = await this.sendTelegramRequest<any>(chatId, () => client.telegram.callApi('editMessageMedia' as any, {
                        chat_id: chatId,
                        message_id: options.editMessageId,
                        media: {
                            type: prepared.fileType,
                            media: file,
                            ...(caption !== undefined ? {caption, parse_mode: 'HTML'} : {}),
                            ...(captionAbove && caption ? {show_caption_above_media: true} : {}),
                            ...videoDimensions,
                            ...(coverAssets.thumbnail?.length ? {thumbnail: 'attach://video_thumb'} : {}),
                            ...(coverAssets.cover?.length ? {cover: 'attach://video_cover'} : {}),
                        },
                        ...(coverAssets.thumbnail?.length ? {video_thumb: {source: coverAssets.thumbnail, filename: 'thumb.jpg'}} : {}),
                        ...(coverAssets.cover?.length ? {video_cover: {source: coverAssets.cover, filename: 'cover.jpg'}} : {}),
                        reply_markup: {inline_keyboard: []},
                    } as any))
                    return {message_id: Number(edited?.message_id) || options.editMessageId, editedInPlace: true}
                } catch (editErr) {
                    this.logger.warn(`Bot API 原地替换媒体消息失败，降级为发送新消息: fileName=${prepared.filename}, messageId=${options.editMessageId}, error=${(editErr as any)?.message || editErr}`)
                }
            }
            const extra = {...sendOptions,caption,...(captionAbove && caption ? {show_caption_above_media: true} : {}),...videoMeta}
            return this.sendTelegramRequest<{message_id: number}>(chatId, (): Promise<{message_id: number}> => {
                if(prepared.fileType === 'photo')return client.telegram.sendPhoto(chatId,file,extra)
                if(prepared.fileType === 'video')return client.telegram.sendVideo(chatId,file,extra)
                if(prepared.fileType === 'voice')return client.telegram.sendVoice(chatId,file,extra)
                if(prepared.fileType === 'animation')return client.telegram.sendAnimation(chatId,file,extra)
                return client.telegram.sendDocument(chatId,file,extra)
            })
        }
        if(options.caption === undefined)return send()
        return sendTelegramHtml(chatId,options.caption,config.WECHAT_CUSTOM_EMOJI_ENABLED,1024,send,()=>true,'botApi',
            (sent,caption)=>this.sendTelegramRequest(chatId, () => client.telegram.editMessageCaption(chatId,sent.message_id,undefined,caption,{
                parse_mode:'HTML',
                ...(captionAbove ? {show_caption_above_media: true} : {}),
                reply_markup: (sent as any)?.editedInPlace ? {inline_keyboard: []} : sendOptions.reply_markup
            } as any)))
    }

    private async editWechatMediaRetryMessage(
        ctx: Context,
        text: string,
        keepRetryButton = true,
        fallbackMarkup?: { inline_keyboard: Array<Array<{ text: string, callback_data: string, style?: 'primary' | 'success' | 'danger' }>> }
    ) {
        const callbackMessage = ctx.callbackQuery?.message
        const messageId = callbackMessage?.['message_id']
        if (!messageId) {
            return
        }

        const extra: any = keepRetryButton ? {
            reply_markup: callbackMessage?.['reply_markup'] || fallbackMarkup
        } : {
            reply_markup: { inline_keyboard: [] }
        }
        await ctx.telegram.editMessageText(ctx.chat.id, messageId, undefined, text, extra).catch(e => {
            if (!String(e?.message || e).includes('message is not modified')) {
                throw e
            }
        })
    }

    private buildWechatRetryFallbackTitle(storedMessage: Message): string {
        if (storedMessage.source_type === 'file' || storedMessage.source_type === '49') {
            const {title, size} = parseWechatFileMeta(storedMessage.source_text || '')
            if (title && title !== '未知文件') {
                return size && size !== '未知' ? `[文件]\n${title}\n大小: ${size}` : `[文件]\n${title}`
            }
            return '[文件]'
        }
        const typeName = MessageTypeUtils?.getTypeName?.(storedMessage.source_type || '') || '文件'
        return `[${typeName}]`
    }

    private wxTypeToTgFileType(wxType: string): 'animation' | 'document' | 'audio' | 'photo' | 'video' | 'voice' {
        if (wxType === WxMessage.Type.Image.toString()) {
            return 'photo'
        }
        if (wxType === WxMessage.Type.Video.toString()) {
            return 'video'
        }
        if (wxType === WxMessage.Type.Voice.toString()) {
            return 'voice'
        }
        if (wxType === WxMessage.Type.Emoji.toString()) {
            return 'animation'
        }
        return 'document'
    }

    private createLargeFileProgressEditor(ctx: Context, fileName: string, totalSize?: number): LargeFileProgressEditor {
        const chatId = ctx.chat.id
        const messageId = ctx.message['message_id']
        const minEditInterval = 2500
        let lastText = ''
        let lastEditTime = 0
        let userbotDisabled = false
        let fallbackMessageId: number | undefined

        const editWithUserbot = async (text: string) => {
            const userClient = TelegramBotClient.getSpyClient('userMTPClient')
            if (!userClient?.hasLogin || !userClient?.client) {
                throw new Error('userbot not logged in')
            }

            const inputChat = await userClient.client.getInputEntity(chatId)
            await this.sendTelegramRequest(chatId, () => userClient.client.editMessage(inputChat, {
                message: messageId,
                text
            }))
        }

        const editFallbackMessage = async (text: string, inlineKeyboard?: Array<{ text: string, callback_data: string }>) => {
            const bot = TelegramBotClient.getSpyClient('botClient').client as Telegraf
            if (fallbackMessageId) {
                await this.sendTelegramRequest(chatId, () => bot.telegram.editMessageText(chatId, fallbackMessageId, undefined, text, inlineKeyboard ? {
                    reply_markup: {
                        inline_keyboard: [inlineKeyboard]
                    }
                } : undefined)).catch(async e => {
                    if (!String(e?.message || e).includes('message is not modified')) {
                        throw e
                    }
                })
                return
            }

            const sent = await this.sendTelegramRequest(chatId, () => bot.telegram.sendMessage(chatId, text, {
                message_thread_id: this.currentThread(ctx),
                ...(inlineKeyboard ? {
                    reply_markup: {
                        inline_keyboard: [inlineKeyboard]
                    }
                } : {}),
                reply_parameters: {
                    message_id: messageId
                }
            }))
            fallbackMessageId = sent.message_id
        }

        return {
            update: async (text: string, force = false, inlineKeyboard) => {
                const now = Date.now()
                if (!force && text === lastText) {
                    return
                }
                if (!force && now - lastEditTime < minEditInterval) {
                    return
                }

                lastText = text
                lastEditTime = now

                if (!userbotDisabled) {
                    try {
                        await editWithUserbot(text)
                        return
                    } catch (e) {
                        userbotDisabled = true
                        this.logger.warn(`userbot 编辑大文件进度失败，降级为 bot 回复: messageId=${messageId}, fileName=${fileName}, totalSize=${totalSize ? this.formatBytes(totalSize) : 'unknown'}, error=${e?.message || e}`)
                    }
                }

                try {
                    await editFallbackMessage(text, inlineKeyboard)
                } catch (e) {
                    this.logger.warn(`bot 更新大文件进度失败: messageId=${messageId}, fileName=${fileName}, error=${e?.message || e}`)
                }
            }
        }
    }

    private getTelegramLargeFileCachePath(chatId: number, messageId: number, fileName: string): string {
        const cacheDir = path.join('save-files', 'tg-large-cache')
        if (!fs.existsSync(cacheDir)) {
            fs.mkdirSync(cacheDir, {recursive: true})
        }

        const safeFileName = path.basename(fileName || 'telegram-large-file').replace(/[^\w.\-()[\]\u4e00-\u9fa5]/g, '_')
        return path.join(cacheDir, `${chatId}_${messageId}_${safeFileName}`)
    }

    private async statTelegramLargeFileCache(cachePath: string, expectedSize?: number): Promise<number | undefined> {
        try {
            const stat = await fs.promises.stat(cachePath)
            if (!stat.isFile() || stat.size <= 0) return undefined
            if (expectedSize && stat.size !== expectedSize) {
                this.logger.warn(`Telegram 大文件缓存大小不匹配，删除旧缓存: cachePath=${cachePath}, cacheSize=${stat.size}, expectedSize=${expectedSize}`)
                await fs.promises.unlink(cachePath).catch(() => undefined)
                return undefined
            }
            this.logger.info(`命中 Telegram 大文件磁盘缓存: cachePath=${cachePath}, size=${this.formatBytes(stat.size)}`)
            return stat.size
        } catch {
            return undefined
        }
    }

    private async readTelegramLargeFileCache(cachePath: string, expectedSize?: number): Promise<Buffer | undefined> {
        try {
            const stat = await fs.promises.stat(cachePath)
            if (expectedSize && stat.size !== expectedSize) {
                this.logger.warn(`Telegram 大文件缓存大小不匹配，删除旧缓存: cachePath=${cachePath}, cacheSize=${stat.size}, expectedSize=${expectedSize}`)
                await fs.promises.unlink(cachePath).catch(() => undefined)
                return undefined
            }
            this.logger.info(`命中 Telegram 大文件缓存: cachePath=${cachePath}, size=${this.formatBytes(stat.size)}`)
            return await fs.promises.readFile(cachePath)
        } catch {
            return undefined
        }
    }

    private async writeTelegramLargeFileCache(cachePath: string, buffer: Buffer): Promise<void> {
        const tempPath = `${cachePath}.${process.pid}.${Date.now()}.tmp`
        try {
            await fs.promises.writeFile(tempPath, buffer)
            await fs.promises.rename(tempPath, cachePath)
            this.logger.info(`Telegram 大文件已写入缓存: cachePath=${cachePath}, size=${this.formatBytes(buffer.length)}`)
            await this.pruneTelegramLargeFileCache(path.dirname(cachePath), path.basename(cachePath))
        } finally {
            await fs.promises.unlink(tempPath).catch(() => undefined)
        }
    }

    private async pruneTelegramLargeFileCache(cacheDir: string, keepFile: string): Promise<void> {
        try {
            const names = await fs.promises.readdir(cacheDir)
            const now = Date.now()
            const entries = await Promise.all(names.map(async name => {
                const full = path.join(cacheDir, name)
                const stat = await fs.promises.stat(full).catch(() => null)
                return stat?.isFile() ? {name, full, mtimeMs: stat.mtimeMs} : null
            }))
            const valid = entries.filter((e): e is {name: string; full: string; mtimeMs: number} => Boolean(e))
            valid.sort((a, b) => b.mtimeMs - a.mtimeMs)
            const toDelete = valid.filter((item, index) => item.name !== keepFile && (index >= 20 || now - item.mtimeMs > 24 * 60 * 60 * 1000))
            await Promise.all(toDelete.map(item => fs.promises.unlink(item.full).catch(() => undefined)))
        } catch { /* Best-effort cache pruning. */ }
    }

    private async deleteTelegramLargeFileCache(cachePath: string): Promise<void> {
        try {
            await fs.promises.unlink(cachePath)
            this.logger.info(`Telegram 大文件缓存已删除: cachePath=${cachePath}`)
        } catch { /* Already deleted or absent. */ }
    }

    private formatBytes(bytes: number): string {
        if (!bytes) {
            return '0B'
        }

        const units = ['B', 'KB', 'MB', 'GB']
        const index = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1)
        return `${(bytes / Math.pow(1024, index)).toFixed(2)}${units[index]}`
    }
}