import {randomBytes} from 'node:crypto'
import {config} from '../config'
import {ChatForum, type ForumCategory} from '../entity/ChatForum'
import {ChatTopic, type TopicMigrationStatus} from '../entity/ChatTopic'
import {ConfigurationService} from './ConfigurationService'
import {OfficialAccountForumService} from './OfficialAccountForumService'
import {
    type ChatForumStorage,
    type ChatForumTelegram,
    type ChatForumTopicUpdates,
    type TelegramHistoryEntry,
    GramJsChatForumTelegram,
    TypeOrmChatForumStorage,
} from './ChatForumAdapters'

export type ForumTopicsMode = 'off' | 'official_only' | 'categorized' | 'unified'

export function isForumTopicsMode(value: unknown): value is ForumTopicsMode {
    return value === 'off' || value === 'official_only' || value === 'categorized' || value === 'unified'
}

export interface ChatForumDestination {
    wxId: string
    chatId: number
    threadId: number
    name: string
    alias?: string
    avatarLink?: string
    type: number
    isReceive: boolean
    isForwardOthers: boolean
    forumCategory: ForumCategory
}

export type ChatForumRoute =
    | {kind: 'legacy'}
    | {kind: 'blocked'; reason: string}
    | {kind: 'topic'; binding: ChatForumDestination}

export interface ProvisionTopicOptions {
    type: number
    official?: boolean
    alias?: string
    avatarLink?: string
    isReceive?: boolean
    isForwardOthers?: boolean
    autoCreate?: boolean
    migratedFromChatId?: number | null
}

const FORUM_META: Record<ForumCategory, {title: string; about: string}> = {
    contact: {title: 'WeChat Contacts', about: 'WeChat personal contact topics'},
    room: {title: 'WeChat Groups', about: 'WeChat group chat topics'},
    official: {title: 'WeChat Official Accounts', about: 'WeChat official-account topics'},
    unified: {title: 'WeChat', about: 'All WeChat conversations as Telegram topics'},
}

export function isDeletedForumError(error: unknown): boolean {
    if (!error || typeof error !== 'object') return false
    const err = error as Record<string, any>
    const code = Number(err?.response?.error_code || err?.code || 0)
    const desc = String(err?.response?.description || err?.errorMessage || err?.message || '')
    if (/message thread not found|TOPIC_DELETED|TOPIC_CLOSED/i.test(desc)) return false
    if (code === 400 || code === 403 || !code) {
        return /chat not found|group chat was deactivated|supergroup.*deactivated|bot was kicked|bot is not a member|channel_invalid|channel_private|chat_id_invalid|peer_id_invalid|must be an accessible private Telegram supergroup/i.test(desc)
    }
    return false
}

export class ChatForumService {
    private static instance: ChatForumService
    private readonly forumPromises = new Map<ForumCategory, Promise<number>>()
    private readonly topicPromises = new Map<string, Promise<ChatForumDestination>>()
    private readonly forumRecoveryPromises = new Map<number, Promise<{category: ForumCategory; newChatId: number} | undefined>>()

    static getInstance(): ChatForumService {
        if (!this.instance) {
            this.instance = new ChatForumService(
                new TypeOrmChatForumStorage(),
                new GramJsChatForumTelegram(),
                async () => {
                    if (config.FORUM_TOPICS_MODE && isForumTopicsMode(config.FORUM_TOPICS_MODE)) {
                        return config.FORUM_TOPICS_MODE
                    }
                    try {
                        const cfg = await ConfigurationService.getInstance().getConfig()
                        if (isForumTopicsMode(cfg?.forumTopicsMode) && cfg.forumTopicsMode !== 'off') {
                            return cfg.forumTopicsMode
                        }
                    } catch {
                        // Fall through to env fallback or off before DataSource init.
                    }
                    if (config.OFFICIAL_ACCOUNT_TOPICS_ENABLED) {
                        return 'official_only'
                    }
                    return 'off'
                },
                async () => OfficialAccountForumService.getInstance().getForumChatId().catch(() => undefined),
                async wxId => (await import('./WechatAccountClassificationService')).WechatAccountClassificationService.getInstance().isOfficialAccount(wxId),
            )
        }
        return this.instance
    }

    constructor(
        private readonly storage: ChatForumStorage,
        private readonly telegram: ChatForumTelegram,
        private readonly readMode: () => Promise<ForumTopicsMode>,
        private readonly readOfficialForumChatId: () => Promise<number | undefined> = async () => undefined,
        private readonly classifyOfficial: (wxId: string) => Promise<boolean | undefined> = async () => undefined,
    ) {}

    async getMode(): Promise<ForumTopicsMode> {
        const mode = await this.readMode()
        return isForumTopicsMode(mode) ? mode : 'off'
    }

    async isEnabled(): Promise<boolean> {
        return (await this.getMode()) !== 'off'
    }

    async isEligibleForCurrentMode(wxId: string, type: number, official?: boolean): Promise<boolean> {
        const mode = await this.getMode()
        if (mode === 'off') return false
        let isOfficial = official
        if (mode === 'official_only' && isOfficial === undefined && type !== 1 && !wxId.endsWith('@chatroom') && !wxId.endsWith('@openim') && wxId !== 'app') {
            isOfficial = await this.classifyOfficial(wxId).catch(() => undefined)
        }
        return Boolean(this.resolveCategory(mode, wxId, type, isOfficial))
    }

    resolveCategory(mode: ForumTopicsMode, wxId: string, type: number, official?: boolean): ForumCategory | undefined {
        if (mode === 'off') return undefined
        if (mode === 'unified') return 'unified'
        if (mode === 'official_only') {
            if (type === 1 || wxId.endsWith('@chatroom') || wxId.endsWith('@openim')) return undefined
            if (wxId === 'app' || official === true) return 'official'
            return undefined
        }
        if (type === 1 || wxId.endsWith('@chatroom')) return 'room'
        if (wxId === 'app' || official === true) return 'official'
        return 'contact'
    }

    async getManagedForumChatIds(): Promise<number[]> {
        const forums = await this.storage.listForums()
        const ids = new Set<number>()
        for (const f of forums) {
            if (typeof f.chatId === 'number' && Number.isSafeInteger(f.chatId) && f.chatId < 0) {
                ids.add(f.chatId)
            }
        }
        return [...ids]
    }

    async isManagedForum(chatId: number): Promise<boolean> {
        if (!Number.isSafeInteger(chatId) || chatId >= 0) return false
        const forums = await this.storage.listForums()
        return forums.some(f => f.chatId === chatId)
    }

    async listForums(): Promise<ChatForum[]> {
        return this.storage.listForums()
    }

    async listTopics(): Promise<ChatTopic[]> {
        return this.storage.listTopics()
    }

    async getTopic(wxId: string): Promise<ChatTopic | undefined> {
        return this.storage.getTopic(wxId)
    }

    async getBindingByWxId(wxId: string): Promise<ChatForumDestination | undefined> {
        const topic = await this.storage.getTopic(wxId)
        if (!topic || topic.status !== 'ready' || !topic.threadId) return undefined
        return this.toDestination(topic)
    }

    async getAllBindings(): Promise<ChatForumDestination[]> {
        const topics = await this.storage.listTopics()
        return topics
            .filter(t => t.status === 'ready' && typeof t.threadId === 'number' && t.threadId > 1)
            .map(t => this.toDestination(t))
    }

    async forTelegram(chatId: number, threadId?: number): Promise<ChatForumRoute> {
        if (!Number.isSafeInteger(chatId) || chatId >= 0) return {kind: 'legacy'}
        const forums = await this.storage.listForums()
        const forum = forums.find(f => f.chatId === chatId)
        if (!forum) return {kind: 'legacy'}
        if (!threadId || threadId === 1) {
            return {kind: 'blocked', reason: 'General or missing topic'}
        }
        if (forum.creationStatus !== 'ready') {
            return {kind: 'blocked', reason: 'Forum provisioning is incomplete'}
        }
        const topic = await this.storage.getTopicByThread(chatId, threadId)
        if (!topic || topic.status !== 'ready') {
            return {kind: 'blocked', reason: 'Unknown forum topic'}
        }
        return {kind: 'topic', binding: this.toDestination(topic)}
    }

    async forWechat(
        wxId: string,
        name: string,
        options: ProvisionTopicOptions,
    ): Promise<ChatForumDestination | undefined> {
        if (!wxId) return undefined
        const mode = await this.getMode()
        if (mode === 'off') return undefined

        let isOfficial = options.official
        if ((mode === 'categorized' || mode === 'official_only') && isOfficial === undefined && options.type !== 1 && !wxId.endsWith('@chatroom') && !wxId.endsWith('@openim') && wxId !== 'app') {
            isOfficial = await this.classifyOfficial(wxId).catch(() => undefined)
        }
        const category = this.resolveCategory(mode, wxId, options.type, isOfficial)
        if (!category) return undefined

        const existing = await this.storage.getTopic(wxId)
        if (existing?.status === 'ready' && existing.threadId) {
            if (mode !== 'official_only' || existing.category === 'official') {
                return this.toDestination(existing)
            }
        }
        if (options.autoCreate === false) return undefined

        const pending = this.topicPromises.get(wxId)
        if (pending) return pending
        const work = this.provisionTopic(category, wxId, name?.trim() || wxId, options)
        this.topicPromises.set(wxId, work)
        try {
            return await work
        } finally {
            this.topicPromises.delete(wxId)
        }
    }

    async ensureForum(category: ForumCategory): Promise<number> {
        const existing = await this.storage.getForum(category)
        if (existing?.creationStatus === 'ready' && existing.chatId) {
            return existing.chatId
        }
        const pending = this.forumPromises.get(category)
        if (pending) return pending
        const work = this.provisionForum(category)
        this.forumPromises.set(category, work)
        try {
            return await work
        } finally {
            this.forumPromises.delete(category)
        }
    }

    async updateTopicMetadata(
        chatId: number,
        threadId: number,
        updates: ChatForumTopicUpdates & {syncTelegramTitle?: string},
    ): Promise<boolean> {
        const topic = await this.storage.getTopicByThread(chatId, threadId)
        if (!topic) return false
        const {syncTelegramTitle, ...dbUpdates} = updates
        await this.storage.updateTopicByThread(chatId, threadId, dbUpdates)
        if (syncTelegramTitle && syncTelegramTitle.trim()) {
            await this.telegram.editTopicTitle(chatId, threadId, syncTelegramTitle.trim()).catch(() => false)
        }
        return true
    }

    async updateTopicTitleByWxId(wxId: string, newTitle: string, updates: ChatForumTopicUpdates = {}): Promise<boolean> {
        const topic = await this.storage.getTopic(wxId)
        if (!topic || topic.status !== 'ready' || !topic.threadId) return false
        await this.storage.updateTopicByWxId(wxId, {...updates, name: updates.name ?? newTitle})
        if (newTitle.trim()) {
            await this.telegram.editTopicTitle(topic.chatId, topic.threadId, newTitle.trim()).catch(() => false)
        }
        return true
    }

    async unbindTopic(chatId: number, threadId: number): Promise<boolean> {
        const existing = await this.storage.getTopicByThread(chatId, threadId)
        if (!existing) return false
        await this.storage.deleteTopicByThread(chatId, threadId)
        return true
    }

    async deleteAndUnbindTopic(chatId: number, threadId: number): Promise<boolean> {
        const existing = await this.storage.getTopicByThread(chatId, threadId)
        if (!existing) return false
        await this.telegram.deleteOrCloseTopic(chatId, threadId).catch(() => false)
        await this.storage.deleteTopicByThread(chatId, threadId)
        return true
    }

    async rebindTopic(
        chatId: number,
        threadId: number,
        target: {wxId: string; name: string; alias?: string; avatarLink?: string; type: number},
    ): Promise<ChatForumDestination | undefined> {
        const forums = await this.storage.listForums()
        const forum = forums.find(f => f.chatId === chatId && f.creationStatus === 'ready')
        if (!forum || !Number.isSafeInteger(threadId) || threadId <= 1) return undefined

        const prevAtThread = await this.storage.getTopicByThread(chatId, threadId)
        const prevForWx = await this.storage.getTopic(target.wxId)
        const isReceive = prevAtThread?.isReceive ?? prevForWx?.isReceive ?? true
        const isForwardOthers = prevAtThread?.isForwardOthers ?? prevForWx?.isForwardOthers ?? false

        if (prevAtThread && prevAtThread.wxId !== target.wxId) {
            await this.storage.deleteTopicByThread(chatId, threadId)
        }
        if (prevForWx) {
            await this.storage.deleteTopicByWxId(target.wxId)
        }

        const fresh = Object.assign(new ChatTopic(), {
            wxId: target.wxId,
            category: forum.category,
            chatId,
            threadId,
            type: target.type,
            name: target.name,
            alias: target.alias ?? null,
            avatarLink: target.avatarLink ?? null,
            status: 'ready' as const,
            randomId: this.nextRandomId(),
            isReceive,
            isForwardOthers,
            migratedFromChatId: null,
            migratedLastMsgId: 0,
            migrationStatus: 'none' as TopicMigrationStatus,
        })
        await this.storage.insertTopic(fresh)
        await this.telegram.editTopicTitle(chatId, threadId, target.name).catch(() => false)
        return this.toDestination(fresh)
    }

    async recoverMissingThread(chatId: number, threadId: number): Promise<boolean> {
        return this.unbindTopic(chatId, threadId)
    }

    /**
     * When a managed forum supergroup is manually deleted or the bot is kicked in Telegram,
     * purge the dead chat_forum + orphaned chat_topic rows and automatically provision a fresh forum.
     */
    async recoverDeletedForum(deadChatId: number): Promise<{category: ForumCategory; newChatId: number} | undefined> {
        if (!Number.isSafeInteger(deadChatId) || deadChatId >= 0) return undefined
        const pending = this.forumRecoveryPromises.get(deadChatId)
        if (pending) return pending
        const work = (async () => {
            const forums = await this.storage.listForums()
            const target = forums.find(f => f.chatId === deadChatId)
            if (!target) return undefined
            const category = target.category
            if (typeof this.storage.deleteTopicsByChatId === 'function') {
                await this.storage.deleteTopicsByChatId(deadChatId)
            } else {
                const topics = await this.storage.listTopics()
                for (const t of topics) {
                    if (t.chatId === deadChatId) {
                        await this.storage.deleteTopicByWxId(t.wxId)
                    }
                }
            }
            if (typeof this.storage.deleteForumByChatId === 'function') {
                await this.storage.deleteForumByChatId(deadChatId)
            }
            const newChatId = await this.ensureForum(category)
            return {category, newChatId}
        })()
        this.forumRecoveryPromises.set(deadChatId, work)
        try {
            return await work
        } finally {
            this.forumRecoveryPromises.delete(deadChatId)
        }
    }

    async reopenClosedTopic(chatId: number, threadId: number): Promise<boolean> {
        return this.telegram.reopenTopic(chatId, threadId)
    }

    async closeTopic(chatId: number, threadId: number): Promise<boolean> {
        if (typeof this.telegram.closeTopic === 'function') {
            return this.telegram.closeTopic(chatId, threadId)
        }
        return false
    }

    async updateMigrationCheckpoint(
        wxId: string,
        patch: {
            migratedFromChatId?: number | null
            migratedLastMsgId?: number
            topicLastSyncedMsgId?: number
            legacyAnchorMsgId?: number | null
            migrationStatus?: TopicMigrationStatus
        },
    ): Promise<void> {
        await this.storage.updateTopicByWxId(wxId, patch)
    }

    async archiveLegacyChat(chatId: number): Promise<boolean> {
        return this.telegram.archiveChat(chatId)
    }

    async unarchiveLegacyChat(chatId: number): Promise<boolean> {
        if (typeof this.telegram.unarchiveChat === 'function') {
            return this.telegram.unarchiveChat(chatId)
        }
        return false
    }

    async listTelegramMessages(
        chatId: number,
        options?: {afterMsgId?: number; threadId?: number; maxMessages?: number},
    ): Promise<TelegramHistoryEntry[] | undefined> {
        if (typeof this.telegram.listMessages === 'function') {
            return this.telegram.listMessages(chatId, options)
        }
        if (typeof this.telegram.listMessageIds === 'function') {
            const ids = await this.telegram.listMessageIds(chatId, options)
            return ids ? ids.map(id => ({id, date: 0})) : undefined
        }
        return undefined
    }

    async listTelegramMessageIds(
        chatId: number,
        options?: {afterMsgId?: number; threadId?: number; maxMessages?: number},
    ): Promise<number[] | undefined> {
        if (typeof this.telegram.listMessageIds === 'function') {
            return this.telegram.listMessageIds(chatId, options)
        }
        if (typeof this.telegram.listMessages === 'function') {
            const entries = await this.telegram.listMessages(chatId, options)
            return entries ? entries.map(e => e.id) : undefined
        }
        return undefined
    }

    async getLatestTelegramMessageId(chatId: number, threadId?: number): Promise<number | undefined> {
        if (typeof this.telegram.getLatestMessageId === 'function') {
            return this.telegram.getLatestMessageId(chatId, threadId)
        }
        return undefined
    }

    private async provisionForum(category: ForumCategory): Promise<number> {
        const meta = FORUM_META[category]
        let forum = await this.storage.getForum(category)
        if (!forum) {
            // Reuse existing OfficialAccountForum if already created so we never create a duplicate.
            if (category === 'official') {
                const existingOfficialId = await this.readOfficialForumChatId()
                if (existingOfficialId && Number.isSafeInteger(existingOfficialId) && existingOfficialId < 0) {
                    const adopted = Object.assign(new ChatForum(), {
                        category,
                        chatId: existingOfficialId,
                        title: meta.title,
                        creationStatus: 'provisioning' as const,
                    })
                    await this.storage.insertForum(adopted)
                    forum = await this.storage.getForum(category)
                }
            }
        }
        if (!forum) {
            await this.telegram.checkReady()
            const inserted = await this.storage.insertForum(Object.assign(new ChatForum(), {
                category,
                chatId: null,
                title: meta.title,
                creationStatus: 'creating' as const,
            }))
            forum = await this.storage.getForum(category)
            if (!forum) throw new Error(`Failed to persist chat_forum state for ${category}`)
            if (inserted) {
                const chatId = await this.telegram.createForum(meta.title, meta.about)
                forum.chatId = chatId
                forum.creationStatus = 'provisioning'
                await this.storage.saveForum(forum)
            }
        }
        if (!forum.chatId) {
            await this.telegram.checkReady()
            const chatId = await this.telegram.createForum(meta.title, meta.about)
            forum.chatId = chatId
            forum.creationStatus = 'provisioning'
            await this.storage.saveForum(forum)
        }
        if (forum.creationStatus !== 'ready') {
            await this.telegram.ensureForumReady(forum.chatId)
            forum.creationStatus = 'ready'
            await this.storage.saveForum(forum)
        }
        return forum.chatId
    }

    private async provisionTopic(
        category: ForumCategory,
        wxId: string,
        name: string,
        options: ProvisionTopicOptions,
    ): Promise<ChatForumDestination> {
        const chatId = await this.ensureForum(category)
        let topic = await this.storage.getTopic(wxId)
        if (topic?.status === 'ready' && topic.threadId) {
            return this.toDestination(topic)
        }
        if (!topic) {
            const created = Object.assign(new ChatTopic(), {
                wxId,
                category,
                chatId,
                threadId: null,
                type: options.type,
                name,
                alias: options.alias ?? null,
                avatarLink: options.avatarLink ?? null,
                status: 'creating' as const,
                randomId: this.nextRandomId(),
                isReceive: options.isReceive ?? true,
                isForwardOthers: options.isForwardOthers ?? false,
                migratedFromChatId: options.migratedFromChatId ?? null,
                migratedLastMsgId: 0,
                migrationStatus: 'none' as TopicMigrationStatus,
            })
            await this.storage.insertTopic(created)
            topic = await this.storage.getTopic(wxId)
            if (!topic) throw new Error(`Failed to persist chat_topic row for ${wxId}`)
        }
        if (topic.status !== 'ready' || !topic.threadId) {
            try {
                const threadId = await this.telegram.createTopic(topic.chatId, topic.name || name, topic.randomId)
                await this.storage.finishTopic(wxId, threadId)
                topic.threadId = threadId
                topic.status = 'ready'
            } catch (err) {
                if (!isDeletedForumError(err)) throw err
                const recovered = await this.recoverDeletedForum(topic.chatId)
                if (!recovered) throw err
                const freshTopic = Object.assign(new ChatTopic(), {
                    wxId,
                    category,
                    chatId: recovered.newChatId,
                    threadId: null,
                    type: options.type,
                    name,
                    alias: options.alias ?? null,
                    avatarLink: options.avatarLink ?? null,
                    status: 'creating' as const,
                    randomId: this.nextRandomId(),
                    isReceive: options.isReceive ?? true,
                    isForwardOthers: options.isForwardOthers ?? false,
                    migratedFromChatId: options.migratedFromChatId ?? null,
                    migratedLastMsgId: 0,
                    migrationStatus: 'none' as TopicMigrationStatus,
                })
                await this.storage.insertTopic(freshTopic)
                const threadId = await this.telegram.createTopic(recovered.newChatId, freshTopic.name || name, freshTopic.randomId)
                await this.storage.finishTopic(wxId, threadId)
                topic = Object.assign(freshTopic, {threadId, status: 'ready' as const})
            }
        }
        return this.toDestination(topic)
    }

    private nextRandomId(): string {
        return randomBytes(8).readBigInt64BE().toString()
    }

    private toDestination(topic: ChatTopic): ChatForumDestination {
        return {
            wxId: topic.wxId,
            chatId: topic.chatId,
            threadId: topic.threadId!,
            name: topic.name,
            alias: topic.alias ?? undefined,
            avatarLink: topic.avatarLink ?? undefined,
            type: topic.type,
            isReceive: topic.isReceive,
            isForwardOthers: topic.isForwardOthers,
            forumCategory: topic.category,
        }
    }
}
