import {config} from '../config'
import {TelegramClient as GramClient} from 'telegram'
import os from 'node:os'
import {AbstractClient} from '../base/BaseClient'
import {StoreSession} from 'telegram/sessions'
import BaseMessage from '../base/BaseMessage'
import {ClientFactory} from './factory/ClientFactory'
import {DeletedMessage} from 'telegram/events/DeletedMessage'
import {MessageService} from '../service/MessageService'
import {WeChatClient} from './WechatClient'

export class BotMTProtoClient extends AbstractClient {
    logout(): Promise<boolean> {
        throw new Error('Method not implemented.')
    }

    onMessage(msg: any): void {
        throw new Error('Method not implemented.')
    }

    sendMessage(message: BaseMessage): Promise<boolean> {
        throw new Error('Method not implemented.')
    }

    handlerMessage(event: Event, message: BaseMessage): Promise<unknown> {
        throw new Error('Method not implemented.')
    }

    private static instance: BotMTProtoClient
    private handlersAttached = false

    protected readonly apiId: number | undefined
    protected readonly apiHash: string | undefined
    protected storeSession = new StoreSession('storage/tg-session')

    static getInstance(): BotMTProtoClient {
        if (!BotMTProtoClient.instance) {
            BotMTProtoClient.instance = new BotMTProtoClient()
        }
        return BotMTProtoClient.instance
    }

    protected constructor() {
        super()
        this.apiId = parseInt(config.API_ID)
        this.apiHash = config.API_HASH
        this.client = new GramClient(this.storeSession, this.apiId, this.apiHash, {
            connectionRetries: 1000000,
            deviceModel: `wx2tg Bot On ${os.hostname()}`,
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
    }

    async login(param?: any) {
        if (!BotMTProtoClient.getSpyClient('botMTPClient')) {
            const clientFactory = new ClientFactory()
            BotMTProtoClient.addSpyClient({
                interfaceId: 'botMTPClient',
                client: clientFactory.create('botMTPClient')
            })
        }
        try {
            await this.client.start({
                botAuthToken: config.BOT_TOKEN,
            })
            this.hasLogin = true
            if (!this.handlersAttached) {
                this.handlersAttached = true
                this.client?.addEventHandler(async event => {
                    // Telegram omits the peer for some delete events. IDs alone are not globally unique.
                    const chatId = Number(event.chatId?.toString())
                    if (!Number.isSafeInteger(chatId) || !chatId) return
                    for (const deletedId of event.deletedIds) {
                        const msg = await MessageService.getInstance().getByBotMsgId(chatId, deletedId)
                        if (!msg || msg.chatId !== chatId) continue
                        const wxClient: WeChatClient = BotMTProtoClient.getSpyClient('wxClient') as WeChatClient
                        if (!wxClient?.wxInfo?.wxid || wxClient.wxInfo.wxid !== msg.wxSenderId) continue
                        await wxClient.revokeMessage(msg)
                    }
                }, new DeletedMessage({}))
            }
            return true
        } catch (error) {
            this.hasLogin = false
            console.error('BotMTProtoClient login failed:', error)
            return false
        }
    }
}