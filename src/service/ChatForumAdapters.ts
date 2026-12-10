import {Api, TelegramClient, utils} from 'telegram'
import {returnBigInt} from 'telegram/Helpers'
import type {DataSource} from 'typeorm'
import {AppDataSource} from '../data-sourse'
import {AbstractClient} from '../base/BaseClient'
import {ChatForum, type ForumCategory} from '../entity/ChatForum'
import {ChatTopic, type TopicMigrationStatus} from '../entity/ChatTopic'
import {ConfigurationService} from './ConfigurationService'
import {TelegramChatFolderService} from './TelegramChatFolderService'

export interface ChatForumTopicUpdates {
    name?: string
    alias?: string | null
    avatarLink?: string | null
    type?: number
    isReceive?: boolean
    isForwardOthers?: boolean
    migratedFromChatId?: number | null
    migratedLastMsgId?: number
    topicLastSyncedMsgId?: number
    legacyAnchorMsgId?: number | null
    migrationStatus?: TopicMigrationStatus
}

export interface ChatForumStorage {
    getForum(category: ForumCategory): Promise<ChatForum | undefined>
    listForums(): Promise<ChatForum[]>
    insertForum(forum: ChatForum): Promise<boolean>
    saveForum(forum: ChatForum): Promise<void>
    deleteForumByChatId?(chatId: number): Promise<void>
    getTopic(wxId: string): Promise<ChatTopic | undefined>
    getTopicByThread(chatId: number, threadId: number): Promise<ChatTopic | undefined>
    listTopics(): Promise<ChatTopic[]>
    insertTopic(topic: ChatTopic): Promise<void>
    finishTopic(wxId: string, threadId: number): Promise<void>
    updateTopicByWxId(wxId: string, updates: ChatForumTopicUpdates): Promise<void>
    updateTopicByThread(chatId: number, threadId: number, updates: ChatForumTopicUpdates): Promise<void>
    deleteTopicByThread(chatId: number, threadId: number): Promise<void>
    deleteTopicByWxId(wxId: string): Promise<void>
    deleteTopicsByChatId?(chatId: number): Promise<void>
}

export interface TelegramHistoryEntry {
    id: number
    /** Original Unix send timestamp in seconds (0 if unknown). */
    date: number
}

export interface ChatForumTelegram {
    checkReady(): Promise<void>
    createForum(title: string, about: string): Promise<number>
    ensureForumReady(chatId: number): Promise<void>
    createTopic(chatId: number, name: string, randomId: string): Promise<number>
    editTopicTitle(chatId: number, threadId: number, name: string): Promise<boolean>
    deleteOrCloseTopic(chatId: number, threadId: number): Promise<boolean>
    closeTopic?(chatId: number, threadId: number): Promise<boolean>
    reopenTopic(chatId: number, threadId: number): Promise<boolean>
    archiveChat(chatId: number): Promise<boolean>
    unarchiveChat?(chatId: number): Promise<boolean>
    listMessages?(chatId: number, options?: {afterMsgId?: number; threadId?: number; maxMessages?: number}): Promise<TelegramHistoryEntry[] | undefined>
    listMessageIds?(chatId: number, options?: {afterMsgId?: number; threadId?: number; maxMessages?: number}): Promise<number[] | undefined>
    getLatestMessageId?(chatId: number, threadId?: number): Promise<number | undefined>
}

export class TypeOrmChatForumStorage implements ChatForumStorage {
    constructor(private readonly getDataSource: () => DataSource = () => AppDataSource) {}

    private forums() {return this.getDataSource().getRepository(ChatForum)}
    private topics() {return this.getDataSource().getRepository(ChatTopic)}

    async getForum(category: ForumCategory): Promise<ChatForum | undefined> {
        return await this.forums().findOneBy({category}) ?? undefined
    }

    async listForums(): Promise<ChatForum[]> {
        return await this.forums().find()
    }

    async insertForum(forum: ChatForum): Promise<boolean> {
        const result = await this.forums().createQueryBuilder().insert().into(ChatForum)
            .values(forum).orIgnore().execute()
        return Boolean(result.identifiers?.length || result.raw?.affectedRows || result.raw?.changes)
    }

    async saveForum(forum: ChatForum): Promise<void> {
        const result = await this.forums().createQueryBuilder().update(ChatForum)
            .set({chatId: forum.chatId, title: forum.title, creationStatus: forum.creationStatus})
            .where('category = :category AND ("chatId" IS NULL OR "chatId" = :chatId)', {
                category: forum.category,
                chatId: forum.chatId,
            }).execute()
        if (result.affected === 0) {
            throw new Error(`Forum ${forum.category} already owns a different Telegram chatId; refusing to overwrite`)
        }
    }

    async deleteForumByChatId(chatId: number): Promise<void> {
        await this.forums().delete({chatId})
    }

    async getTopic(wxId: string): Promise<ChatTopic | undefined> {
        return await this.topics().findOneBy({wxId}) ?? undefined
    }

    async getTopicByThread(chatId: number, threadId: number): Promise<ChatTopic | undefined> {
        return await this.topics().findOneBy({chatId, threadId}) ?? undefined
    }

    async listTopics(): Promise<ChatTopic[]> {
        return await this.topics().find()
    }

    async insertTopic(topic: ChatTopic): Promise<void> {
        await this.topics().createQueryBuilder().insert().into(ChatTopic).values(topic).orIgnore().execute()
    }

    async finishTopic(wxId: string, threadId: number): Promise<void> {
        const result = await this.topics().createQueryBuilder().update(ChatTopic)
            .set({threadId, status: 'ready'})
            .where('"wxId" = :wxId AND ("threadId" IS NULL OR "threadId" = :threadId)', {wxId, threadId}).execute()
        if (result.affected === 0) {
            throw new Error(`Topic ${wxId} already owns a different threadId; refusing to overwrite`)
        }
    }

    async updateTopicByWxId(wxId: string, updates: ChatForumTopicUpdates): Promise<void> {
        const patch = Object.fromEntries(Object.entries(updates).filter(([, value]) => value !== undefined))
        if (!Object.keys(patch).length) return
        await this.topics().update({wxId}, patch)
    }

    async updateTopicByThread(chatId: number, threadId: number, updates: ChatForumTopicUpdates): Promise<void> {
        const patch = Object.fromEntries(Object.entries(updates).filter(([, value]) => value !== undefined))
        if (!Object.keys(patch).length) return
        await this.topics().update({chatId, threadId}, patch)
    }

    async deleteTopicByThread(chatId: number, threadId: number): Promise<void> {
        await this.topics().delete({chatId, threadId})
    }

    async deleteTopicsByChatId(chatId: number): Promise<void> {
        await this.topics().delete({chatId})
    }

    async deleteTopicByWxId(wxId: string): Promise<void> {
        await this.topics().delete({wxId})
    }
}

export class GramJsChatForumTelegram implements ChatForumTelegram {
    private async clients() {
        const user = AbstractClient.getSpyClient('userMTPClient')?.client as TelegramClient | undefined
        const bot = AbstractClient.getSpyClient('botClient')?.client?.telegram
        const cfg = await ConfigurationService.getInstance().getConfig()
        if (!user || !bot || !Number.isSafeInteger(cfg?.botId) || cfg.botId <= 0
            || !Number.isSafeInteger(cfg?.chatId) || cfg.chatId <= 0) {
            throw new Error('Forum Topics mode requires a logged-in Telegram user, configured bot and positive owner config.chatId')
        }
        return {user, bot, config: cfg}
    }

    async checkReady(): Promise<void> {
        const {user, bot, config: cfg} = await this.clients()
        if (!await user.checkAuthorization()) throw new Error('Telegram user is not logged in')
        const me = await bot.getMe()
        if (me.id !== cfg.botId) throw new Error('Configured botId does not match the logged-in bot')
    }

    async createForum(title: string, about: string): Promise<number> {
        const {user} = await this.clients()
        const result = await user.invoke(new Api.channels.CreateChannel({
            title: title.slice(0, 128),
            about: about.slice(0, 255),
            megagroup: true,
            forum: true,
        }))
        const channel = ('chats' in result ? result.chats : [])
            .find(chat => chat instanceof Api.Channel && chat.megagroup)
        if (!channel) throw new Error('CreateChannel returned no identifiable supergroup')
        return Number(utils.getPeerId(channel))
    }

    private async channel(user: TelegramClient, chatId: number): Promise<Api.Channel> {
        let entity: unknown
        try {
            entity = await user.getEntity(returnBigInt(chatId))
        } catch {
            for await (const dialog of user.iterDialogs({})) {
                if (dialog.id?.toString() === String(chatId)) {
                    entity = dialog.entity
                    break
                }
            }
        }
        if (!(entity instanceof Api.Channel) || !entity.megagroup || !entity.forum
            || entity.username || entity.usernames?.some(username => username.active)) {
            throw new Error(`Chat ${chatId} must be an accessible private Telegram supergroup with forum enabled`)
        }
        return entity
    }

    private async ensureMember(user: TelegramClient, channel: Api.Channel, id: number, username?: string): Promise<void> {
        const participant = username ? `@${username}` : returnBigInt(id)
        try {
            await user.invoke(new Api.channels.GetParticipant({channel, participant}))
            return
        } catch (error: any) {
            if (error?.errorMessage !== 'USER_NOT_PARTICIPANT') throw error
        }
        await user.invoke(new Api.channels.InviteToChannel({channel, users: [participant]}))
        await user.invoke(new Api.channels.GetParticipant({channel, participant}))
    }

    async ensureForumReady(chatId: number): Promise<void> {
        await this.checkReady()
        const {user, bot, config: cfg} = await this.clients()
        const channel = await this.channel(user, chatId)
        const botInfo = await bot.getMe()
        await this.ensureMember(user, channel, cfg.botId, botInfo.username)
        await this.ensureMember(user, channel, cfg.chatId)
        await user.invoke(new Api.channels.EditAdmin({
            channel,
            userId: botInfo.username ? `@${botInfo.username}` : returnBigInt(cfg.botId),
            adminRights: new Api.ChatAdminRights({manageTopics: true, inviteUsers: true, deleteMessages: true}),
            rank: 'WeChat Bridge',
        }))
        const chat = await bot.getChat(chatId) as any
        const member = await bot.getChatMember(chatId, cfg.botId) as any
        if (chat.type !== 'supergroup' || !chat.is_forum || chat.username
            || member.status !== 'administrator' || !member.can_manage_topics
            || !member.can_invite_users || !member.can_delete_messages) {
            throw new Error(`Forum ${chatId} is not ready: verify forum mode and bot manage_topics/invite_users/delete_messages rights`)
        }
        try {
            void TelegramChatFolderService.forClient(user).addChat(chatId).catch(() => undefined)
        } catch {
            // Optional folder organization must never block forum provisioning.
        }
    }

    async createTopic(chatId: number, name: string, randomId: string): Promise<number> {
        const {user} = await this.clients()
        const channel = await this.channel(user, chatId)
        const title = name.trim().slice(0, 128) || 'WeChat'
        const result = await user.invoke(new Api.channels.CreateForumTopic({
            channel,
            title,
            randomId: returnBigInt(randomId),
        }))
        const updates = 'updates' in result ? result.updates : []
        const mapping = updates.find(update => update instanceof Api.UpdateMessageID
            && update.randomId?.toString() === randomId) as Api.UpdateMessageID | undefined
        const service = updates.find(update => (update instanceof Api.UpdateNewChannelMessage || update instanceof Api.UpdateNewMessage)
            && update.message instanceof Api.MessageService
            && update.message.action instanceof Api.MessageActionTopicCreate
            && utils.getPeerId(update.message.peerId) === String(chatId)
            && (!mapping || update.message.id === mapping.id)) as Api.UpdateNewChannelMessage | undefined
        if (service) return service.message.id
        if (mapping) return mapping.id
        throw new Error('CreateForumTopic returned no topic service-message ID')
    }

    async editTopicTitle(chatId: number, threadId: number, name: string): Promise<boolean> {
        const title = name.trim().slice(0, 128)
        if (!title || !Number.isSafeInteger(threadId) || threadId <= 1) return false
        const bot = AbstractClient.getSpyClient('botClient')?.client?.telegram
        if (bot && typeof bot.callApi === 'function') {
            try {
                await (bot.callApi as (m: string, p: Record<string, unknown>) => Promise<unknown>)('editForumTopic', {
                    chat_id: chatId,
                    message_thread_id: threadId,
                    name: title,
                })
                return true
            } catch (error: any) {
                const desc = String(error?.response?.description || error?.description || error?.message || '')
                if (/TOPIC_NOT_MODIFIED/i.test(desc)) return true
            }
        }
        try {
            const user = AbstractClient.getSpyClient('userMTPClient')?.client as TelegramClient | undefined
            if (!user) return false
            const channel = await this.channel(user, chatId)
            await user.invoke(new Api.channels.EditForumTopic({
                channel,
                topicId: threadId,
                title,
            }))
            return true
        } catch (error: any) {
            if (/TOPIC_NOT_MODIFIED/i.test(String(error?.errorMessage || error?.message || ''))) return true
            return false
        }
    }

    async deleteOrCloseTopic(chatId: number, threadId: number): Promise<boolean> {
        if (!Number.isSafeInteger(threadId) || threadId <= 1) return false
        const bot = AbstractClient.getSpyClient('botClient')?.client?.telegram
        if (bot && typeof bot.callApi === 'function') {
            const callApi = bot.callApi as (m: string, p: Record<string, unknown>) => Promise<unknown>
            try {
                await callApi.call(bot, 'deleteForumTopic', {chat_id: chatId, message_thread_id: threadId})
                return true
            } catch {
                try {
                    await callApi.call(bot, 'closeForumTopic', {chat_id: chatId, message_thread_id: threadId})
                    return true
                } catch {
                    // Fall through to MTProto.
                }
            }
        }
        try {
            const user = AbstractClient.getSpyClient('userMTPClient')?.client as TelegramClient | undefined
            if (!user) return false
            const channel = await this.channel(user, chatId)
            await user.invoke(new Api.channels.EditForumTopic({channel, topicId: threadId, closed: true}))
            return true
        } catch {
            return false
        }
    }

    async reopenTopic(chatId: number, threadId: number): Promise<boolean> {
        if (!Number.isSafeInteger(threadId) || threadId <= 1) return false
        const bot = AbstractClient.getSpyClient('botClient')?.client?.telegram
        if (bot && typeof bot.callApi === 'function') {
            try {
                await (bot.callApi as (m: string, p: Record<string, unknown>) => Promise<unknown>)('reopenForumTopic', {
                    chat_id: chatId,
                    message_thread_id: threadId,
                })
                return true
            } catch (error: any) {
                if (/TOPIC_NOT_MODIFIED/i.test(String(error?.response?.description || ''))) return true
            }
        }
        return false
    }

    async archiveChat(chatId: number): Promise<boolean> {
        try {
            const user = AbstractClient.getSpyClient('userMTPClient')?.client as TelegramClient | undefined
            if (!user) return false
            const peer = await user.getInputEntity(returnBigInt(chatId))
            await user.invoke(new Api.folders.EditPeerFolders({
                folderPeers: [new Api.InputFolderPeer({peer, folderId: 1})],
            }))
            return true
        } catch {
            return false
        }
    }

    async unarchiveChat(chatId: number): Promise<boolean> {
        try {
            const user = AbstractClient.getSpyClient('userMTPClient')?.client as TelegramClient | undefined
            if (!user) return false
            const peer = await user.getInputEntity(returnBigInt(chatId))
            await user.invoke(new Api.folders.EditPeerFolders({
                folderPeers: [new Api.InputFolderPeer({peer, folderId: 0})],
            }))
            return true
        } catch {
            return false
        }
    }

    async closeTopic(chatId: number, threadId: number): Promise<boolean> {
        if (!Number.isSafeInteger(threadId) || threadId <= 1) return false
        const bot = AbstractClient.getSpyClient('botClient')?.client?.telegram
        if (bot && typeof bot.callApi === 'function') {
            try {
                await (bot.callApi as (m: string, p: Record<string, unknown>) => Promise<unknown>)('closeForumTopic', {
                    chat_id: chatId,
                    message_thread_id: threadId,
                })
                return true
            } catch (error: any) {
                if (/TOPIC_NOT_MODIFIED/i.test(String(error?.response?.description || ''))) return true
            }
        }
        try {
            const user = AbstractClient.getSpyClient('userMTPClient')?.client as TelegramClient | undefined
            if (!user) return false
            const channel = await this.channel(user, chatId)
            await user.invoke(new Api.channels.EditForumTopic({channel, topicId: threadId, closed: true}))
            return true
        } catch (error: any) {
            if (/TOPIC_NOT_MODIFIED/i.test(String(error?.errorMessage || error?.message || ''))) return true
            return false
        }
    }

    async listMessages(
        chatId: number,
        options: {afterMsgId?: number; threadId?: number; maxMessages?: number} = {},
    ): Promise<TelegramHistoryEntry[] | undefined> {
        const userWrapper = AbstractClient.getSpyClient('userMTPClient')
        const user = userWrapper?.hasLogin ? (userWrapper.client as TelegramClient | undefined) : undefined
        if (!user) return undefined
        const afterMsgId = Math.max(0, Number(options.afterMsgId || 0))
        const threadId = typeof options.threadId === 'number' && Number.isSafeInteger(options.threadId) && options.threadId > 1
            ? options.threadId
            : undefined
        const maxMessages = Math.max(1, Math.min(2000, Number(options.maxMessages || 200)))
        try {
            const peer = await user.getInputEntity(returnBigInt(chatId))
            const collected: TelegramHistoryEntry[] = []
            const seen = new Set<number>()
            let offsetId = 0
            while (collected.length < maxMessages) {
                const batchLimit = Math.min(100, Math.max(20, maxMessages - collected.length + 10))
                const batch: any[] = await user.getMessages(peer, {
                    limit: batchLimit,
                    ...(offsetId > 0 ? {offsetId} : {}),
                    ...(afterMsgId > 0 ? {minId: afterMsgId} : {}),
                    ...(threadId ? {replyTo: threadId} : {}),
                })
                if (!Array.isArray(batch) || batch.length === 0) break
                let minInBatch = Infinity
                for (const msg of batch) {
                    const id = Number(msg?.id || 0)
                    if (!Number.isSafeInteger(id) || id <= 0) continue
                    if (id < minInBatch) minInBatch = id
                    if (id <= afterMsgId) continue
                    if (threadId && id === threadId) continue
                    if (msg instanceof Api.MessageService || msg?.className === 'MessageService' || msg?.action) continue
                    if (!seen.has(id)) {
                        seen.add(id)
                        const rawDate = Number(msg?.date || 0)
                        collected.push({
                            id,
                            date: Number.isFinite(rawDate) && rawDate > 0 ? rawDate : 0,
                        })
                        if (collected.length >= maxMessages) break
                    }
                }
                if (!Number.isFinite(minInBatch) || minInBatch <= afterMsgId + 1 || batch.length < batchLimit) break
                if (offsetId > 0 && minInBatch >= offsetId) break
                offsetId = minInBatch
            }
            collected.sort((a, b) => a.id - b.id)
            return collected
        } catch {
            return undefined
        }
    }

    async listMessageIds(
        chatId: number,
        options: {afterMsgId?: number; threadId?: number; maxMessages?: number} = {},
    ): Promise<number[] | undefined> {
        const entries = await this.listMessages(chatId, options)
        return entries ? entries.map(e => e.id) : undefined
    }

    async getLatestMessageId(chatId: number, threadId?: number): Promise<number | undefined> {
        const userWrapper = AbstractClient.getSpyClient('userMTPClient')
        const user = userWrapper?.hasLogin ? (userWrapper.client as TelegramClient | undefined) : undefined
        if (!user) return undefined
        const safeThread = typeof threadId === 'number' && Number.isSafeInteger(threadId) && threadId > 1 ? threadId : undefined
        try {
            const peer = await user.getInputEntity(returnBigInt(chatId))
            const batch: any[] = await user.getMessages(peer, {
                limit: 10,
                ...(safeThread ? {replyTo: safeThread} : {}),
            })
            if (!Array.isArray(batch)) return undefined
            for (const msg of batch) {
                const id = Number(msg?.id || 0)
                if (!Number.isSafeInteger(id) || id <= 0) continue
                if (safeThread && id === safeThread) continue
                if (msg instanceof Api.MessageService || msg?.className === 'MessageService' || msg?.action) continue
                return id
            }
            const firstId = Number(batch[0]?.id || 0)
            return Number.isSafeInteger(firstId) && firstId > 0 ? firstId : undefined
        } catch {
            return undefined
        }
    }
}
