import os from 'node:os'
import {TelegramClient as GramClient} from 'telegram/client/TelegramClient'
import {StoreSession} from 'telegram/sessions'
import * as authMethods from 'telegram/client/auth'
import {config} from '../config'
import {AbstractClient} from '../base/BaseClient'
import BaseMessage from '../base/BaseMessage'
import {ClientFactory} from './factory/ClientFactory'
import {Api} from 'telegram'
import {ConfigurationService} from '../service/ConfigurationService'
import {MessageService} from '../service/MessageService'
import {WeChatClient} from './WechatClient'
import {DeletedMessage} from 'telegram/events/DeletedMessage'
import {BindGroupService} from '../service/BindGroupService'
import {NewMessage, Raw} from 'telegram/events'
import {returnBigInt} from 'telegram/Helpers'
import sharp from 'sharp'
import fs from 'node:fs'
import {ConverterHelper} from '../util/FfmpegUtils'
import crypto from 'crypto'
import path from 'node:path'
import {hasWechatPackFallback,inspectTelegramTextForWechat} from '../util/TelegramTextUtils'
import {getTelegramThreadId} from '../util/TelegramTopicUtils'
import {TelegramChatFolderService} from '../service/TelegramChatFolderService'
import {TelegramAutoArchiveService} from '../service/TelegramAutoArchiveService'
import {telegramLocationFields} from '../util/WechatLocation'
import {TelegramMessageMapService} from '../service/TelegramMessageMapService'

export class UserMTProtoClient extends AbstractClient {
    private handlersAttached = false

    private attachEventHandlers() {
        if (this.handlersAttached) return
        this.handlersAttached = true
        this.client?.addEventHandler(async (update: any) => {
            const kind = update?.className
            if (kind !== 'UpdateNewMessage' && kind !== 'UpdateNewChannelMessage') return
            const m = update.message
            const from = m?.fromId
            const fromId = from?.className === 'PeerUser'
                ? String(from.userId)
                : from?.className === 'PeerChat'
                    ? `chat:${from.chatId}`
                    : from?.className === 'PeerChannel'
                        ? `channel:${from.channelId}`
                        : ''
            const chatId = Number(String(m?.chatId ?? ''))
            if (!Number.isSafeInteger(chatId)) return
            TelegramMessageMapService.getInstance().recordUserMessage({
                chatId,
                fromId,
                date: Number(m?.date) || 0,
                text: String(m?.message ?? ''),
                userMsgId: Number(m?.id),
            })
        }, new Raw({types: [Api.UpdateNewMessage, Api.UpdateNewChannelMessage]}))
        this.client?.addEventHandler(async event => {
            // Telegram omits the peer for delete updates in private chats and basic
            // groups (UpdateDeleteMessages); supergroups/channels include it. For the
            // peerless case resolve stored outgoing receipts by message ID alone.
            const rawChatId = Number(event.chatId?.toString())
            const chatId = Number.isSafeInteger(rawChatId) && rawChatId ? rawChatId : undefined
            const wxClient: WeChatClient = UserMTProtoClient.getSpyClient('wxClient') as WeChatClient
            if (!wxClient?.wxInfo?.wxid) return

            for (const deletedId of event.deletedIds) {
                const byUser = await MessageService.getInstance().getAllByUserMsgId(deletedId)
                const byBot = chatId
                    ? [await MessageService.getInstance().getByBotMsgId(chatId, deletedId)]
                    : await MessageService.getInstance().getAllByBotMsgId(deletedId)
                const candidates = [...byUser]
                for (const row of byBot) {
                    if (row && !candidates.some(candidate => candidate.id === row.id)) candidates.push(row)
                }
                for (const msg of candidates) {
                    if (!msg) continue
                    if (chatId && msg.chatId !== chatId) continue
                    if (!chatId && String(msg.chatId).startsWith('-100')) continue
                    if (wxClient.wxInfo.wxid !== msg.wxSenderId) continue

                    try {
                        await wxClient.revokeMessage(msg)
                    } catch (error: any) {
                        console.warn(`Telegram 删除消息同步微信失败: chatId=${msg.chatId}, tgMsgId=${deletedId}: ${error?.message || error}`)
                    }
                }
            }
        }, new DeletedMessage({}))

        void Promise.resolve(this.listenMessage()).catch(err => {
            console.error('UserMTProtoClient listenMessage failed:', err)
        })
        if (this.client) {
            TelegramAutoArchiveService.forClient(this.client).start()
        }
    }

    async login(authParams: authMethods.UserAuthParams | authMethods.BotAuthParams): Promise<boolean> {
        if (!UserMTProtoClient.getSpyClient('userMTPClient')) {
            const clientFactory = new ClientFactory()
            UserMTProtoClient.addSpyClient({
                interfaceId: 'userMTPClient',
                client: clientFactory.create('userMTPClient')
            })
        }

        if (!await this.client?.checkAuthorization()) {
            try {
                await this.client?.start(authParams)
                this.hasLogin = true
                void this.createFolder()
                this.attachEventHandlers()
                return true
            } catch (e) {
                console.error('Login failed:', e)
                throw e
            }
        } else {
            this.hasLogin = true
            this.attachEventHandlers()
            return true
        }
    }

    public async listenMessage() {
        const me = await this.client?.getMe()
        if (!me) return
        const mineId = me.id
        this.client.addEventHandler(async event => {
            const msg = event.message
            if (msg.fromId instanceof Api.PeerUser && msg.fromId.userId.eq(mineId)) {
                // 我发送的消息
                return
            }
            const currentConfig = await ConfigurationService.getInstance().getConfig()
            const botId = returnBigInt(currentConfig.botId)
            const msgChatId = msg.chatId?.toJSNumber()
            const threadId = getTelegramThreadId(msg)
            const exist = await BindGroupService.getInstance().resolveTelegram(msgChatId, threadId)
            if (!exist) {
                // 未绑定消息直接返回
                return
            }
            if (msg.fromId instanceof Api.PeerUser && !msg.fromId.userId.eq(mineId)
                && !msg.fromId.userId.eq(botId) && exist.isForwardOthers) {
                const media = msg.media
                if(media instanceof Api.MessageMediaGeo || media instanceof Api.MessageMediaGeoLive || media instanceof Api.MessageMediaVenue){
                    if(!(media.geo instanceof Api.GeoPoint))return
                    const venue = media instanceof Api.MessageMediaVenue ? media : undefined
                    const fields = telegramLocationFields(media.geo.lat,media.geo.long,venue?.title,venue?.address)
                    if(fields)await UserMTProtoClient.getSpyClient('wxClient').sendMessage({
                        id: String(msg.id), chatId: msgChatId, threadId, conversationWxId: exist.wxId,
                        senderId: '', wxId: '', sender: '{me}', ...fields,
                    })
                    return
                }
                let telegramSenderName = '{me}'
                if (config.TELEGRAM_SENDER_NAME_PREFIX) {
                    const senderEntity: any = await msg.getSender().catch(() => msg.sender)
                    telegramSenderName = senderEntity
                        ? ([senderEntity.firstName, senderEntity.lastName].filter(Boolean).join(' ').trim() || senderEntity.username || '{me}')
                        : '{me}'
                }
                const replyToRaw: any = (msg as any).replyTo?.replyToMsgId
                const repliedMsgId = replyToRaw && typeof replyToRaw === 'object' && typeof replyToRaw.toJSNumber === 'function' ? replyToRaw.toJSNumber() : (typeof replyToRaw === 'number' ? replyToRaw : undefined)
                const replyStored = repliedMsgId && repliedMsgId !== threadId
                    ? await MessageService.getInstance().getByBotMsgId(msgChatId, repliedMsgId, threadId).catch(() => undefined)
                    : undefined
                const replyParam = replyStored && replyStored.chatId === msgChatId && (replyStored.threadId ?? undefined) === threadId ? {replyMessageId: repliedMsgId} : undefined
                const doSend = () => {
                    if (msg.message) {
                        if (msg.message.startsWith('/')) {
                            return
                        }
                        const emoji = inspectTelegramTextForWechat(msg.message,msg.entities)
                        if(emoji.custom || hasWechatPackFallback(msg.message)){
                            this.logger?.debug(`Telegram → 微信表情: transport=userMtproto, custom=${emoji.custom}, known=${emoji.known}, restored=${emoji.restored}`)
                        }
                        const textMessage: BaseMessage = {
                            id: msg.id + '',
                            senderId: '',
                            wxId: '',
                            sender: telegramSenderName,
                            chatId: msgChatId,
                            threadId,
                            conversationWxId: exist.wxId,
                            content: emoji.text,
                            type: 0,
                            param: replyParam
                        }
                        UserMTProtoClient.getSpyClient('wxClient').sendMessage(textMessage)
                    }
                    if (msg.media) {
                        const fileName = UserMTProtoClient.getFileName(msg)
                        if (!fileName) return
                        const baseMessage: BaseMessage = {
                            id: msg.id + '',
                            senderId: '',
                            wxId: '',
                            sender: telegramSenderName,
                            chatId: msgChatId,
                            threadId,
                            conversationWxId: exist.wxId,
                            content: '',
                            type: 1
                        }
                        msg.downloadMedia().then(async (rawBuff) => {
                            if (!rawBuff) return
                            const buff = Buffer.isBuffer(rawBuff) ? rawBuff : Buffer.from(rawBuff)
                            if (Buffer.byteLength(buff) < 100 * 1024 && (fileName.endsWith('jpg') || fileName.endsWith('jpeg') || fileName.endsWith('png'))) {
                                // 构造包含无用信息的 EXIF 元数据
                                const exifData = {
                                    IFD0: {
                                        // 添加一个长字符串作为无用信息
                                        ImageDescription: '0'.repeat(110_000 - Buffer.byteLength(buff))
                                    }
                                }
                                // 保存带有新元数据的图片
                                const buffer = await sharp(buff)
                                    .toFormat('png')
                                    .withExif(exifData)
                                    .toBuffer()
                                baseMessage.file = {
                                    fileName: fileName,
                                    file: buffer,
                                }
                                UserMTProtoClient.getSpyClient('wxClient').sendMessage(baseMessage)
                                return
                            }
                            if (fileName.endsWith('.tgs') || fileName.endsWith('.webm') || fileName.endsWith('.webp')) {
                                const hash = crypto.createHash('md5')
                                hash.update(buff)
                                const md5 = hash.digest('hex')
                                const saveFile = `save-files/${md5}${fileName.slice(fileName.lastIndexOf('.'))}`
                                const gifFile = `save-files/${md5}.gif`
                                const lottie_config = {
                                    width: 128,
                                    height: 128
                                }
                                // 微信不能发超过1Mb的gif文件
                                if (saveFile.endsWith('.tgs')) {
                                    lottie_config.width = 512
                                    lottie_config.height = 512
                                }
                                await fs.promises.mkdir('save-files', {recursive: true})
                                if (!fs.existsSync(gifFile)) {
                                    await fs.promises.writeFile(saveFile, buff)
                                    if (fileName.endsWith('.tgs')) {
                                        await new ConverterHelper().tgsToGif(saveFile, gifFile, lottie_config)
                                    } else if (fileName.endsWith('.webm')) {
                                        await new ConverterHelper().webmToGif(saveFile, gifFile)
                                    } else if (fileName.endsWith('.webp')) {
                                        await new ConverterHelper().webpToGif(saveFile, gifFile)
                                    }
                                }
                                const buffer = await fs.promises.readFile(gifFile)
                                // 提取文件名
                                const newFileName = path.basename(gifFile)
                                baseMessage.content = newFileName
                                baseMessage.file = {
                                    fileName: newFileName,
                                    file: buffer,
                                }
                                UserMTProtoClient.getSpyClient('wxClient').sendMessage(baseMessage)
                            } else {
                                baseMessage.file = {
                                    fileName: fileName,
                                    file: buff,
                                }
                                UserMTProtoClient.getSpyClient('wxClient').sendMessage(baseMessage)
                            }
                        }).catch(err => {
                            console.error('UserMTProtoClient media forward failed:', err)
                        })
                    }
                }
                doSend()
            }
        }, new NewMessage({func: (event) => event.isGroup}))
    }

    logout(): Promise<boolean> {
        throw new Error('Method not implemented.')
    }

    onMessage(): Promise<BaseMessage> {
        throw new Error('Method not implemented.')
    }

    sendMessage(message: BaseMessage): Promise<boolean> {
        // AbstractClient requires these arguments; this session has no send hook.
        void message
        throw new Error('Method not implemented.')
    }

    handlerMessage(event: Event, message: BaseMessage): Promise<unknown> {
        void event
        void message
        throw new Error('Method not implemented.')
    }

    private static instance = undefined

    static getInstance(): UserMTProtoClient {
        if (!UserMTProtoClient.instance) {
            UserMTProtoClient.instance = new UserMTProtoClient()
        }
        return UserMTProtoClient.instance
    }

    private constructor() {
        super()
        //
        this.client = new GramClient(new StoreSession('storage/tg-user-session'), parseInt(config.API_ID), config.API_HASH, {
            connectionRetries: 1000000,
            deviceModel: `wx2tg-pad User On ${os.hostname()}`,
            appVersion: 'rainbowcat',
            proxy: config.HOST ? {
                ip: config.HOST,
                port: parseInt(config.PORT),
                socksType: 5,
                password: config.PASSWORD,
                username: config.USERNAME,
            } : undefined,
            autoReconnect: true,
            maxConcurrentDownloads: 3,
        })
        this.hasReady = true
    }

    async createFolder(): Promise<void> {
        if (!this.client) return
        try {
            const configuration = await ConfigurationService.getInstance().getConfig()
            if (!Number.isSafeInteger(configuration?.botId) || configuration.botId <= 0) return
            const result = await TelegramChatFolderService.forClient(this.client).ensurePrimaryFolder(configuration.botId)
            if (result.status === 'skipped') {
                console.info(`[UserMTProtoClient] 初始文件夹整理已跳过（${result.reason}），不影响登录和建群`)
            }
        } catch {
            // This bootstrap is intentionally detached from login, so consume all failures.
            console.warn('[UserMTProtoClient] 初始文件夹整理未完成，不影响登录和建群')
        }
    }

    private static getFileName(msg: Api.Message) {
        let fileName = undefined
        switch (msg.media.className) {
            case 'MessageMediaDocument':
                // eslint-disable-next-line @typescript-eslint/ban-ts-comment
                // @ts-ignore
                fileName = msg.document?.attributes?.find(attr => attr instanceof Api.DocumentAttributeFilename)?.fileName
                if (!fileName && msg.document.mimeType) {
                    if (msg.document.mimeType.includes('ogg')) {
                        const nowShangHaiZh = new Date().toLocaleString('zh', {
                            timeZone: 'Asia/ShangHai'
                        }).toString().replaceAll('/', '')
                        fileName = `语音-${nowShangHaiZh.toLocaleLowerCase()}.mp3`
                    } else {
                        fileName = 'file.' + msg.document.mimeType.split('/')[1]
                    }
                }
                break
            case 'MessageMediaPhoto':
                fileName = 'photo.png'
                break
        }
        return fileName
    }

}