import type {DataSource} from 'typeorm'
import {AppDataSource} from '../data-sourse'
import {AbstractClient} from '../base/BaseClient'
import {config} from '../config'
import {BindGroup} from '../entity/BindGroup'
import {ChatTopic} from '../entity/ChatTopic'
import {Message} from '../entity/Message'
import {FormatUtils} from '../util/FormatUtils'
import {buildTelegramChatLink} from '../util/TelegramTopicUtils'
import {BindGroupService} from './BindGroupService'
import type {TelegramHistoryEntry} from './ChatForumAdapters'
import {ChatForumService} from './ChatForumService'
import {TelegramGroupOperateService} from './TelegramGroupOperateService'

/**
 * Telegram Bot API per-supergroup limit is ~20 messages/minute across all topics combined.
 * Keep batches small, pace gently, and cap each sync to recent messages by default
 * so history migration never triggers FloodWait bans or stalls live WeChat delivery.
 */
export const DEFAULT_MIGRATION_LIMIT = 50
export const MAX_MIGRATION_LIMIT = 200
const TRANSFER_BATCH_SIZE = 15
const BATCH_PACE_MS = 3500
const TIME_CLUSTER_GAP_SEC = 30 * 60

export type MigrationDirection = 'group_to_topic' | 'topic_to_group' | 'archive_only'

export interface MigrationProgress {
    running: boolean
    cancelled: boolean
    direction?: MigrationDirection
    totalGroups: number
    completedGroups: number
    skippedGroups: number
    failedGroups: number
    copiedMessages: number
    skippedMessages: number
    archivedLegacyGroups: number
    currentGroupName?: string
    lastError?: string
}

export interface LegacyMessageRow {
    id: number
    tgBotMsgId: number
    /** Original Unix send timestamp in seconds (0 if unknown). */
    date?: number
}

export interface PopOutResult {
    wxId: string
    name: string
    groupChatId: number
    reusedExisting: boolean
    unarchived: boolean
    copiedMessages: number
    skippedMessages: number
    topicClosed: boolean
    groupLink?: string
    topicLink?: string
}

export interface FoldToTopicResult {
    wxId: string
    name: string
    topicChatId: number
    topicThreadId: number
    copiedMessages: number
    skippedMessages: number
    archivedGroup: boolean
    topicLink?: string
    legacyLink?: string
}

export interface ForumMigrationTelegram {
    forwardMessages?(
        targetChatId: number,
        fromChatId: number,
        messageIds: number[],
        threadId?: number,
    ): Promise<number[]>
    forwardMessage?(
        targetChatId: number,
        fromChatId: number,
        messageId: number,
        threadId?: number,
    ): Promise<number | undefined>
    sendTimeDivider?(
        targetChatId: number,
        html: string,
        threadId?: number,
    ): Promise<number | undefined>
    copyMessages(
        targetChatId: number,
        fromChatId: number,
        messageIds: number[],
        threadId?: number,
    ): Promise<number[]>
    copyMessage(
        targetChatId: number,
        fromChatId: number,
        messageId: number,
        threadId?: number,
    ): Promise<number | undefined>
}

export interface ForumMigrationDeps {
    listLegacyGroups: () => Promise<BindGroup[]>
    getLegacyGroupByWxId?: (wxId: string) => Promise<BindGroup | undefined>
    saveLegacyGroup?: (group: BindGroup) => Promise<BindGroup>
    createStandaloneGroup?: (topic: ChatTopic) => Promise<BindGroup | undefined>
    isManagedForum: (chatId: number) => Promise<boolean>
    forumService: Pick<
        ChatForumService,
        'isEnabled' | 'forWechat' | 'getTopic' | 'updateMigrationCheckpoint' | 'archiveLegacyChat'
    > & Partial<Pick<
        ChatForumService,
        'getMode' | 'isEligibleForCurrentMode' | 'listTopics' | 'reopenClosedTopic' | 'closeTopic' | 'unarchiveLegacyChat' | 'listTelegramMessages' | 'listTelegramMessageIds' | 'getLatestTelegramMessageId'
    >>
    listMessagesForChat: (chatId: number, afterTgMsgId: number, threadId?: number) => Promise<LegacyMessageRow[]>
    remapCopiedMessage: (params: {
        oldChatId: number
        oldThreadId?: number | null
        oldTgBotMsgId: number
        newChatId: number
        newThreadId?: number | null
        newTgBotMsgId: number
        wxId: string
    }) => Promise<void>
    telegram: ForumMigrationTelegram
    paceMs?: number
    sleep?: (ms: number, signal?: AbortSignal) => Promise<void>
}

function parseRetryAfterSeconds(error: unknown): number | undefined {
    const err = error as {
        response?: {error_code?: number; parameters?: {retry_after?: number}; description?: string}
        error_code?: number
        parameters?: {retry_after?: number}
        description?: string
        message?: string
    } | undefined
    const res = err?.response ?? err
    const retryAfter = res?.parameters?.retry_after
    if (typeof retryAfter === 'number' && Number.isFinite(retryAfter) && retryAfter > 0) {
        return Math.ceil(retryAfter)
    }
    const desc = String(res?.description || err?.message || '')
    const match = /retry after (\d+)/i.exec(desc)
    if (match) {
        const sec = Number(match[1])
        if (Number.isFinite(sec) && sec > 0) return Math.ceil(sec)
    }
    return undefined
}

function isSkippableTransferError(error: unknown): boolean {
    const err = error as {response?: {error_code?: number; description?: string}; error_code?: number; description?: string; message?: string} | undefined
    const res = err?.response ?? err
    const code = res?.error_code
    const desc = String(res?.description || err?.message || '')
    if (code === 400) {
        return /message to (copy|forward) not found|message not found|message can't be (copied|forwarded)|message cannot be (copied|forwarded)|message_id_invalid|chat not found|no messages to (copy|forward)|MESSAGE_ID_INVALID|CHAT_FORWARDS_RESTRICTED/i.test(desc)
    }
    return false
}

function defaultSleep(ms: number, signal?: AbortSignal): Promise<void> {
    if (ms <= 0) return Promise.resolve()
    return new Promise((resolve, reject) => {
        if (signal?.aborted) {
            reject(Object.assign(new Error('Migration cancelled'), {code: 'MIGRATION_CANCELLED'}))
            return
        }
        const timer = setTimeout(() => {
            signal?.removeEventListener('abort', onAbort)
            resolve()
        }, ms)
        const onAbort = () => {
            clearTimeout(timer)
            reject(Object.assign(new Error('Migration cancelled'), {code: 'MIGRATION_CANCELLED'}))
        }
        signal?.addEventListener('abort', onAbort, {once: true})
    })
}

export function formatTopicTitleForGroup(group: Pick<BindGroup, 'type' | 'name' | 'alias' | 'wxId'>): string {
    const alias = group.type === 0 && group.alias === group.name ? '' : (group.alias || '')
    const title = group.type === 1 || group.wxId.endsWith('@chatroom')
        ? FormatUtils.transformTitleStr(config.CREATE_ROOM_NAME, alias, '', group.name || group.wxId)
        : FormatUtils.transformTitleStr(config.CREATE_CONTACT_NAME, alias, group.name || group.wxId, '')
    return (title || group.name || group.wxId || 'WeChat').trim().slice(0, 128)
}

function pad2(n: number): string {
    return String(n).padStart(2, '0')
}

function dateKey(epochSec: number): string {
    const d = new Date(epochSec * 1000)
    return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`
}

function timeHM(epochSec: number): string {
    const d = new Date(epochSec * 1000)
    return `${pad2(d.getHours())}:${pad2(d.getMinutes())}`
}

export function formatTimeClusterHeader(cluster: readonly TelegramHistoryEntry[]): string | undefined {
    const dated = cluster.filter(e => Number.isFinite(e.date) && e.date > 0)
    if (dated.length === 0) return undefined
    const first = dated[0].date
    const last = dated[dated.length - 1].date
    const day = dateKey(first)
    const startHM = timeHM(first)
    const endHM = timeHM(last)
    if (dateKey(last) === day && startHM !== endHM) {
        return `<i>🕒 ${day} ${startHM} ~ ${endHM}</i>`
    }
    return `<i>🕒 ${day} ${startHM}</i>`
}

export function groupEntriesByTimeWindow(
    entries: readonly TelegramHistoryEntry[],
    maxBatchSize = TRANSFER_BATCH_SIZE,
    gapSec = TIME_CLUSTER_GAP_SEC,
): TelegramHistoryEntry[][] {
    const clusters: TelegramHistoryEntry[][] = []
    let current: TelegramHistoryEntry[] = []
    for (const entry of entries) {
        if (current.length === 0) {
            current.push(entry)
            continue
        }
        const prev = current[current.length - 1]
        const splitBySize = current.length >= maxBatchSize
        const splitByDate = prev.date > 0 && entry.date > 0 && dateKey(prev.date) !== dateKey(entry.date)
        const splitByGap = prev.date > 0 && entry.date > 0 && (entry.date - prev.date) >= gapSec
        if (splitBySize || splitByDate || splitByGap) {
            clusters.push(current)
            current = [entry]
        } else {
            current.push(entry)
        }
    }
    if (current.length > 0) clusters.push(current)
    return clusters
}

function createBotApiMigrationTelegram(): ForumMigrationTelegram {
    const callApi = async <T>(method: string, payload: Record<string, unknown>): Promise<T> => {
        const bot = AbstractClient.getSpyClient('botClient')?.client?.telegram
        if (!bot || typeof bot.callApi !== 'function') {
            throw new Error('Telegram Bot API client is unavailable')
        }
        return (bot.callApi as (m: string, p: Record<string, unknown>) => Promise<T>).call(bot, method, payload)
    }
    const threadField = (threadId?: number) =>
        typeof threadId === 'number' && Number.isSafeInteger(threadId) && threadId > 1
            ? {message_thread_id: threadId}
            : {}
    return {
        async forwardMessages(targetChatId, fromChatId, messageIds, threadId) {
            const result = await callApi<Array<{message_id: number}>>('forwardMessages', {
                chat_id: targetChatId,
                from_chat_id: fromChatId,
                message_ids: messageIds,
                ...threadField(threadId),
                disable_notification: true,
            })
            if (!Array.isArray(result) || result.length !== messageIds.length) {
                throw Object.assign(new Error('forwardMessages returned mismatched count'), {
                    response: {error_code: 400, description: 'Bad Request: message to forward not found'},
                })
            }
            return result.map(item => Number(item.message_id))
        },
        async forwardMessage(targetChatId, fromChatId, messageId, threadId) {
            const result = await callApi<{message_id?: number}>('forwardMessage', {
                chat_id: targetChatId,
                from_chat_id: fromChatId,
                message_id: messageId,
                ...threadField(threadId),
                disable_notification: true,
            })
            const id = Number(result?.message_id)
            return Number.isSafeInteger(id) && id > 0 ? id : undefined
        },
        async sendTimeDivider(targetChatId, html, threadId) {
            const result = await callApi<{message_id?: number}>('sendMessage', {
                chat_id: targetChatId,
                text: html,
                parse_mode: 'HTML',
                ...threadField(threadId),
                disable_notification: true,
            })
            const id = Number(result?.message_id)
            return Number.isSafeInteger(id) && id > 0 ? id : undefined
        },
        async copyMessages(targetChatId, fromChatId, messageIds, threadId) {
            const result = await callApi<Array<{message_id: number}>>('copyMessages', {
                chat_id: targetChatId,
                from_chat_id: fromChatId,
                message_ids: messageIds,
                ...threadField(threadId),
                disable_notification: true,
            })
            if (!Array.isArray(result) || result.length !== messageIds.length) {
                throw Object.assign(new Error('copyMessages returned mismatched count'), {
                    response: {error_code: 400, description: 'Bad Request: message to copy not found'},
                })
            }
            return result.map(item => Number(item.message_id))
        },
        async copyMessage(targetChatId, fromChatId, messageId, threadId) {
            const result = await callApi<{message_id?: number}>('copyMessage', {
                chat_id: targetChatId,
                from_chat_id: fromChatId,
                message_id: messageId,
                ...threadField(threadId),
                disable_notification: true,
            })
            const id = Number(result?.message_id)
            return Number.isSafeInteger(id) && id > 0 ? id : undefined
        },
    }
}

export class ForumMigrationService {
    private static instance: ForumMigrationService
    private abortController?: AbortController
    private status: MigrationProgress = {
        running: false,
        cancelled: false,
        totalGroups: 0,
        completedGroups: 0,
        skippedGroups: 0,
        failedGroups: 0,
        copiedMessages: 0,
        skippedMessages: 0,
        archivedLegacyGroups: 0,
    }

    static getInstance(): ForumMigrationService {
        if (!this.instance) {
            this.instance = ForumMigrationService.fromDataSource(() => AppDataSource)
        }
        return this.instance
    }

    static fromDataSource(
        getDataSource: () => DataSource,
        overrides: Partial<ForumMigrationDeps> = {},
    ): ForumMigrationService {
        const defaultDeps: ForumMigrationDeps = {
            listLegacyGroups: async () => BindGroupService.getInstance().getAll(),
            getLegacyGroupByWxId: async wxId => (await BindGroupService.getInstance().getByWxId(wxId)) ?? undefined,
            saveLegacyGroup: async group => BindGroupService.getInstance().createOrUpdate(group),
            createStandaloneGroup: async topic => {
                const userWrapper = AbstractClient.getSpyClient('userMTPClient')
                if (!userWrapper?.hasLogin || !userWrapper?.client) {
                    throw new Error('需要已登录 User Bot (MTProto) 才能新建独立私人群组')
                }
                const bg = Object.assign(new BindGroup(), {
                    wxId: topic.wxId,
                    name: topic.name || topic.wxId,
                    alias: topic.alias || '',
                    avatarLink: topic.avatarLink || '',
                    type: topic.type === 1 || topic.wxId.endsWith('@chatroom') ? 1 : 0,
                    isReceive: topic.isReceive,
                    isForwardOthers: topic.isForwardOthers,
                    preferStandalone: true,
                })
                const operate = new TelegramGroupOperateService(BindGroupService.getInstance(), userWrapper.client)
                return await operate.createGroup(bg)
            },
            isManagedForum: async chatId => BindGroupService.getInstance().isManagedForum(chatId),
            forumService: ChatForumService.getInstance(),
            listMessagesForChat: async (chatId, afterTgMsgId, threadId) => {
                const repo = getDataSource().getRepository(Message)
                const hasThread = typeof threadId === 'number' && Number.isSafeInteger(threadId) && threadId > 1
                const qb = repo.createQueryBuilder('m')
                    .select(['m.id', 'm.tgBotMsgId', 'm.createTime'])
                    .where('m.chatId = :chatId', {chatId})
                if (hasThread) {
                    qb.andWhere('m.threadId = :threadId', {threadId})
                } else {
                    qb.andWhere('m.threadId IS NULL')
                }
                qb.andWhere('m.tgBotMsgId > :after', {after: afterTgMsgId})
                    .orderBy('m.tgBotMsgId', 'ASC')
                    .addOrderBy('m.id', 'ASC')
                const rows = await qb.getMany()
                return rows
                    .filter(r => Number.isSafeInteger(r.tgBotMsgId) && r.tgBotMsgId > afterTgMsgId)
                    .map(r => {
                        const rawTs = Number((r as any).createTime || 0)
                        const sec = rawTs > 1_000_000_000_000 ? Math.floor(rawTs / 1000) : rawTs
                        return {
                            id: r.id,
                            tgBotMsgId: r.tgBotMsgId,
                            date: Number.isFinite(sec) && sec > 0 ? sec : 0,
                        }
                    })
            },
            remapCopiedMessage: async ({oldChatId, oldThreadId, oldTgBotMsgId, newChatId, newThreadId, newTgBotMsgId, wxId}) => {
                const repo = getDataSource().getRepository(Message)
                const hasOldThread = typeof oldThreadId === 'number' && Number.isSafeInteger(oldThreadId) && oldThreadId > 1
                const targetThread = typeof newThreadId === 'number' && Number.isSafeInteger(newThreadId) && newThreadId > 1
                    ? newThreadId
                    : null
                const baseWhere = hasOldThread
                    ? 'chatId = :oldChatId AND threadId = :oldThreadId'
                    : 'chatId = :oldChatId AND threadId IS NULL'
                await repo.createQueryBuilder()
                    .update(Message)
                    .set({
                        chatId: newChatId,
                        threadId: targetThread,
                        tgBotMsgId: newTgBotMsgId,
                        conversationWxId: wxId,
                    })
                    .where(`${baseWhere} AND tgBotMsgId = :oldTgBotMsgId`, {
                        oldChatId,
                        oldTgBotMsgId,
                        ...(hasOldThread ? {oldThreadId} : {}),
                    })
                    .execute()
            },
            telegram: createBotApiMigrationTelegram(),
        }
        return new ForumMigrationService({...defaultDeps, ...overrides})
    }

    constructor(private readonly deps: ForumMigrationDeps) {}

    getProgress(): MigrationProgress {
        return {...this.status}
    }

    isRunning(): boolean {
        return this.status.running
    }

    cancel(): boolean {
        if (!this.status.running || !this.abortController) return false
        this.status.cancelled = true
        this.abortController.abort()
        return true
    }

    private normalizeLimit(maxMessages?: number): number {
        const raw = Number(maxMessages ?? DEFAULT_MIGRATION_LIMIT)
        if (!Number.isFinite(raw) || raw <= 0) return DEFAULT_MIGRATION_LIMIT
        return Math.max(1, Math.min(MAX_MIGRATION_LIMIT, Math.floor(raw)))
    }

    /**
     * Authoritative Telegram history loader (capped to the most recent `limit` unsynced messages
     * to stay safely inside Telegram's Bot API rate limits):
     * 1. Reads real Telegram chat/topic history via MTProto (carrying original `date`).
     * 2. Gracefully falls back to SQLite `message` table when MTProto is offline/unavailable.
     */
    private async resolveSourceMessages(
        chatId: number,
        afterMsgId: number,
        threadId?: number,
        maxMessages = DEFAULT_MIGRATION_LIMIT,
    ): Promise<TelegramHistoryEntry[]> {
        const limit = this.normalizeLimit(maxMessages)
        const liveEntries = typeof this.deps.forumService.listTelegramMessages === 'function'
            ? await this.deps.forumService.listTelegramMessages(chatId, {afterMsgId, threadId, maxMessages: limit})
            : (typeof this.deps.forumService.listTelegramMessageIds === 'function'
                ? (await this.deps.forumService.listTelegramMessageIds(chatId, {afterMsgId, threadId, maxMessages: limit}))?.map(id => ({id, date: 0}))
                : undefined)

        const raw: TelegramHistoryEntry[] = Array.isArray(liveEntries)
            ? liveEntries
            : (await this.deps.listMessagesForChat(chatId, afterMsgId, threadId)).map(r => ({
                id: r.tgBotMsgId,
                date: r.date || 0,
            }))

        const deduped = new Map<number, TelegramHistoryEntry>()
        for (const item of raw) {
            if (Number.isSafeInteger(item.id) && item.id > afterMsgId && !deduped.has(item.id)) {
                deduped.set(item.id, {id: item.id, date: Number.isFinite(item.date) && item.date > 0 ? item.date : 0})
            }
        }
        const sorted = [...deduped.values()].sort((a, b) => a.id - b.id)
        return sorted.length > limit ? sorted.slice(-limit) : sorted
    }

    private async findLegacyGroup(wxId: string): Promise<BindGroup | undefined> {
        if (typeof this.deps.getLegacyGroupByWxId === 'function') {
            return await this.deps.getLegacyGroupByWxId(wxId)
        }
        const all = await this.deps.listLegacyGroups()
        return all.find(g => g?.wxId === wxId)
    }

    /**
     * Batch migration: Standalone Legacy Groups -> Forum Topics (bounded to recent messages per chat with original timestamps).
     */
    async migrateAll(options: {
        archiveLegacy?: boolean
        maxMessagesPerChat?: number
        onProgress?: (progress: MigrationProgress) => void | Promise<void>
    } = {}): Promise<MigrationProgress> {
        if (this.status.running) return this.getProgress()
        if (!await this.deps.forumService.isEnabled()) {
            throw new Error('请先在 /forum 开启话题模式（仅公众号话题、分类 3 大群或单一总群）后再迁移历史记录。')
        }

        const allLegacy = await this.deps.listLegacyGroups()
        const eligible: BindGroup[] = []
        for (const group of allLegacy) {
            if (!group?.wxId || !Number.isSafeInteger(group.chatId) || group.chatId >= 0) continue
            if (group.preferStandalone) continue
            if (await this.deps.isManagedForum(group.chatId)) continue
            if (this.deps.forumService.isEligibleForCurrentMode && !await this.deps.forumService.isEligibleForCurrentMode(group.wxId, group.type)) continue
            eligible.push(group)
        }

        const controller = new AbortController()
        this.abortController = controller
        const sleep = this.deps.sleep ?? defaultSleep
        const paceMs = this.deps.paceMs ?? BATCH_PACE_MS
        const perChatLimit = this.normalizeLimit(options.maxMessagesPerChat)
        this.status = {
            running: true,
            cancelled: false,
            direction: 'group_to_topic',
            totalGroups: eligible.length,
            completedGroups: 0,
            skippedGroups: 0,
            failedGroups: 0,
            copiedMessages: 0,
            skippedMessages: 0,
            archivedLegacyGroups: 0,
        }
        const emit = async () => {
            try { await options.onProgress?.(this.getProgress()) } catch { /* ignore */ }
        }
        await emit()

        try {
            for (const group of eligible) {
                if (controller.signal.aborted) break
                const title = formatTopicTitleForGroup(group)
                this.status.currentGroupName = title
                await emit()

                try {
                    const existingTopic = await this.deps.forumService.getTopic(group.wxId)
                    const resumeAfter = existingTopic?.migratedFromChatId === group.chatId
                        ? (existingTopic.migratedLastMsgId || 0)
                        : 0

                    const entries = await this.resolveSourceMessages(group.chatId, resumeAfter, undefined, perChatLimit)
                    if (
                        existingTopic?.status === 'ready'
                        && existingTopic.threadId
                        && existingTopic.migrationStatus === 'done'
                        && existingTopic.migratedFromChatId === group.chatId
                        && entries.length === 0
                    ) {
                        this.status.skippedGroups++
                        this.status.completedGroups++
                        if (options.archiveLegacy) {
                            if (await this.deps.forumService.archiveLegacyChat(group.chatId)) {
                                this.status.archivedLegacyGroups++
                            }
                        }
                        continue
                    }

                    const destination = await this.deps.forumService.forWechat(group.wxId, title, {
                        type: group.type === 1 || group.wxId.endsWith('@chatroom') ? 1 : 0,
                        alias: group.alias || undefined,
                        avatarLink: group.avatarLink || undefined,
                        isReceive: group.isReceive,
                        isForwardOthers: group.isForwardOthers,
                        autoCreate: true,
                        migratedFromChatId: group.chatId,
                    })
                    if (!destination) {
                        this.status.skippedGroups++
                        this.status.completedGroups++
                        continue
                    }
                    await this.deps.forumService.reopenClosedTopic?.(destination.chatId, destination.threadId).catch(() => false)

                    const topicRecord = await this.deps.forumService.getTopic(group.wxId)
                    let maxTopicTargetId = topicRecord?.topicLastSyncedMsgId || 0
                    let anchorId = topicRecord?.legacyAnchorMsgId || (entries.length ? entries[entries.length - 1].id : resumeAfter) || null

                    await this.deps.forumService.updateMigrationCheckpoint(group.wxId, {
                        migratedFromChatId: group.chatId,
                        migratedLastMsgId: resumeAfter,
                        legacyAnchorMsgId: anchorId,
                        migrationStatus: 'in_progress',
                    })

                    const clusters = groupEntriesByTimeWindow(entries, TRANSFER_BATCH_SIZE)
                    for (let i = 0; i < clusters.length; i++) {
                        if (controller.signal.aborted) break
                        const cluster = clusters[i]
                        const res = await this.transferClusterWithFallback({
                            wxId: group.wxId,
                            fromChatId: group.chatId,
                            fromThreadId: undefined,
                            targetChatId: destination.chatId,
                            targetThreadId: destination.threadId,
                            cluster,
                            sleep,
                            signal: controller.signal,
                        })
                        this.status.copiedMessages += res.copied
                        this.status.skippedMessages += res.skipped
                        if (res.maxTargetMsgId > maxTopicTargetId) {
                            maxTopicTargetId = res.maxTargetMsgId
                        }
                        const lastProcessed = cluster[cluster.length - 1].id
                        anchorId = lastProcessed
                        await this.deps.forumService.updateMigrationCheckpoint(group.wxId, {
                            migratedLastMsgId: lastProcessed,
                            topicLastSyncedMsgId: maxTopicTargetId,
                            legacyAnchorMsgId: anchorId,
                            migrationStatus: 'in_progress',
                        })
                        await emit()
                        if (i + 1 < clusters.length && paceMs > 0) {
                            await sleep(paceMs, controller.signal)
                        }
                    }

                    if (controller.signal.aborted) {
                        await this.deps.forumService.updateMigrationCheckpoint(group.wxId, {
                            migrationStatus: 'partial',
                        })
                        break
                    }

                    await this.deps.forumService.updateMigrationCheckpoint(group.wxId, {
                        migratedFromChatId: group.chatId,
                        topicLastSyncedMsgId: maxTopicTargetId,
                        legacyAnchorMsgId: anchorId,
                        migrationStatus: 'done',
                    })
                    this.status.completedGroups++

                    if (options.archiveLegacy) {
                        if (await this.deps.forumService.archiveLegacyChat(group.chatId)) {
                            this.status.archivedLegacyGroups++
                        }
                    }
                    await emit()
                } catch (error: any) {
                    if (error?.code === 'MIGRATION_CANCELLED' || controller.signal.aborted) {
                        await this.deps.forumService.updateMigrationCheckpoint(group.wxId, {
                            migrationStatus: 'partial',
                        }).catch(() => undefined)
                        break
                    }
                    this.status.failedGroups++
                    this.status.lastError = `${title}: ${String(error?.message || error)}`
                    await this.deps.forumService.updateMigrationCheckpoint(group.wxId, {
                        migrationStatus: 'partial',
                    }).catch(() => undefined)
                    await emit()
                }
            }
        } finally {
            this.status.running = false
            this.status.currentGroupName = undefined
            this.abortController = undefined
            await emit()
        }

        return this.getProgress()
    }

    /**
     * Batch migration: Forum Topics -> Standalone Groups (bounded recent delta sync with original timestamps).
     */
    async migrateAllTopicsToGroups(options: {
        closeTopics?: boolean
        maxMessagesPerChat?: number
        onProgress?: (progress: MigrationProgress) => void | Promise<void>
    } = {}): Promise<MigrationProgress> {
        if (this.status.running) return this.getProgress()
        const allTopics = (await this.deps.forumService.listTopics?.()) || []
        const eligible = allTopics.filter(t => t?.wxId && t.status === 'ready' && Number.isSafeInteger(t.threadId) && (t.threadId || 0) > 1)
        const globalForumOn = await this.deps.forumService.isEnabled()

        const controller = new AbortController()
        this.abortController = controller
        const sleep = this.deps.sleep ?? defaultSleep
        const paceMs = this.deps.paceMs ?? BATCH_PACE_MS
        const perChatLimit = this.normalizeLimit(options.maxMessagesPerChat)
        this.status = {
            running: true,
            cancelled: false,
            direction: 'topic_to_group',
            totalGroups: eligible.length,
            completedGroups: 0,
            skippedGroups: 0,
            failedGroups: 0,
            copiedMessages: 0,
            skippedMessages: 0,
            archivedLegacyGroups: 0,
        }
        const emit = async () => {
            try { await options.onProgress?.(this.getProgress()) } catch { /* ignore */ }
        }
        await emit()

        try {
            for (const topic of eligible) {
                if (controller.signal.aborted) break
                this.status.currentGroupName = topic.name || topic.wxId
                await emit()
                try {
                    const res = await this.popOutTopicToStandaloneInternal(topic, {
                        copyDelta: true,
                        closeTopic: options.closeTopics ?? true,
                        setPreferStandalone: globalForumOn,
                        maxMessages: perChatLimit,
                        sleep,
                        paceMs,
                        signal: controller.signal,
                        onBatch: async (copied, skipped) => {
                            this.status.copiedMessages += copied
                            this.status.skippedMessages += skipped
                            await emit()
                        },
                    })
                    if (res.copiedMessages === 0 && res.reusedExisting) {
                        this.status.skippedGroups++
                    }
                    this.status.completedGroups++
                    await emit()
                } catch (error: any) {
                    if (error?.code === 'MIGRATION_CANCELLED' || controller.signal.aborted) break
                    this.status.failedGroups++
                    this.status.lastError = `${topic.name || topic.wxId}: ${String(error?.message || error)}`
                    await emit()
                }
            }
        } finally {
            this.status.running = false
            this.status.currentGroupName = undefined
            this.abortController = undefined
            await emit()
        }
        return this.getProgress()
    }

    /**
     * Zero-duplication, zero-flood batch mode (recommended default):
     * Archive legacy standalone groups without sending any messages, saving anchor links
     * so topics can jump straight to the archived group history on demand.
     */
    async archiveLegacyGroupsOnly(options: {
        onProgress?: (progress: MigrationProgress) => void | Promise<void>
    } = {}): Promise<MigrationProgress> {
        if (this.status.running) return this.getProgress()
        const allLegacy = await this.deps.listLegacyGroups()
        const eligible: BindGroup[] = []
        for (const group of allLegacy) {
            if (!group?.wxId || !Number.isSafeInteger(group.chatId) || group.chatId >= 0) continue
            if (group.preferStandalone) continue
            if (await this.deps.isManagedForum(group.chatId)) continue
            if (this.deps.forumService.isEligibleForCurrentMode && !await this.deps.forumService.isEligibleForCurrentMode(group.wxId, group.type)) continue
            eligible.push(group)
        }

        const controller = new AbortController()
        this.abortController = controller
        this.status = {
            running: true,
            cancelled: false,
            direction: 'archive_only',
            totalGroups: eligible.length,
            completedGroups: 0,
            skippedGroups: 0,
            failedGroups: 0,
            copiedMessages: 0,
            skippedMessages: 0,
            archivedLegacyGroups: 0,
        }
        const emit = async () => {
            try { await options.onProgress?.(this.getProgress()) } catch { /* ignore */ }
        }
        await emit()

        try {
            for (const group of eligible) {
                if (controller.signal.aborted) break
                this.status.currentGroupName = formatTopicTitleForGroup(group)
                try {
                    const topic = await this.deps.forumService.getTopic(group.wxId)
                    if (topic) {
                        const latest = await this.deps.forumService.getLatestTelegramMessageId?.(group.chatId)
                        await this.deps.forumService.updateMigrationCheckpoint(group.wxId, {
                            migratedFromChatId: group.chatId,
                            legacyAnchorMsgId: latest ?? topic.legacyAnchorMsgId ?? null,
                        })
                    }
                    if (await this.deps.forumService.archiveLegacyChat(group.chatId)) {
                        this.status.archivedLegacyGroups++
                    }
                    this.status.completedGroups++
                } catch (error: any) {
                    this.status.failedGroups++
                    this.status.lastError = `${group.name || group.wxId}: ${String(error?.message || error)}`
                }
                await emit()
            }
        } finally {
            this.status.running = false
            this.status.currentGroupName = undefined
            this.abortController = undefined
            await emit()
        }
        return this.getProgress()
    }

    /**
     * Single-chat Pop-Out: Extract a Forum Topic into Standalone Group mode (coexistence!).
     */
    async popOutTopicToStandalone(
        wxId: string,
        options: {copyDelta?: boolean; closeTopic?: boolean; setPreferStandalone?: boolean; maxMessages?: number} = {},
    ): Promise<PopOutResult> {
        const topic = await this.deps.forumService.getTopic(wxId)
        if (!topic || !topic.threadId || topic.status !== 'ready') {
            throw new Error('未找到对应的已就绪话题记录')
        }
        return this.popOutTopicToStandaloneInternal(topic, {
            copyDelta: options.copyDelta ?? true,
            closeTopic: options.closeTopic ?? true,
            setPreferStandalone: options.setPreferStandalone ?? true,
            maxMessages: this.normalizeLimit(options.maxMessages),
            sleep: this.deps.sleep ?? defaultSleep,
            paceMs: this.deps.paceMs ?? BATCH_PACE_MS,
        })
    }

    private async popOutTopicToStandaloneInternal(
        topic: ChatTopic,
        options: {
            copyDelta: boolean
            closeTopic: boolean
            setPreferStandalone: boolean
            maxMessages: number
            sleep: (ms: number, signal?: AbortSignal) => Promise<void>
            paceMs: number
            signal?: AbortSignal
            onBatch?: (copied: number, skipped: number) => void | Promise<void>
        },
    ): Promise<PopOutResult> {
        let group = await this.findLegacyGroup(topic.wxId)
        let reusedExisting = Boolean(group && Number.isSafeInteger(group.chatId) && group.chatId < 0)
        let unarchived = false

        if (group && reusedExisting) {
            group.isReceive = topic.isReceive
            group.isForwardOthers = topic.isForwardOthers
            group.preferStandalone = options.setPreferStandalone
            if (typeof this.deps.saveLegacyGroup === 'function') {
                group = await this.deps.saveLegacyGroup(group)
            }
            unarchived = Boolean(await this.deps.forumService.unarchiveLegacyChat?.(group.chatId).catch(() => false))
        } else {
            if (typeof this.deps.createStandaloneGroup !== 'function') {
                throw new Error('当前环境不支持自动新建独立群组')
            }
            group = await this.deps.createStandaloneGroup(topic)
            if (!group || !Number.isSafeInteger(group.chatId) || group.chatId >= 0) {
                throw new Error('创建独立群组失败')
            }
            if (group.preferStandalone !== options.setPreferStandalone) {
                group.preferStandalone = options.setPreferStandalone
                if (typeof this.deps.saveLegacyGroup === 'function') {
                    group = await this.deps.saveLegacyGroup(group)
                }
            }
            reusedExisting = false
        }

        let copiedMessages = 0
        let skippedMessages = 0
        let maxGroupTargetId = topic.migratedFromChatId === group.chatId ? (topic.migratedLastMsgId || 0) : 0
        let lastTopicSynced = topic.topicLastSyncedMsgId || 0

        if (options.copyDelta && topic.threadId) {
            const deltaEntries = await this.resolveSourceMessages(topic.chatId, lastTopicSynced, topic.threadId, options.maxMessages)
            const clusters = groupEntriesByTimeWindow(deltaEntries, TRANSFER_BATCH_SIZE)
            for (let i = 0; i < clusters.length; i++) {
                if (options.signal?.aborted) break
                const cluster = clusters[i]
                const res = await this.transferClusterWithFallback({
                    wxId: topic.wxId,
                    fromChatId: topic.chatId,
                    fromThreadId: topic.threadId,
                    targetChatId: group.chatId,
                    targetThreadId: undefined,
                    cluster,
                    sleep: options.sleep,
                    signal: options.signal,
                })
                copiedMessages += res.copied
                skippedMessages += res.skipped
                if (res.maxTargetMsgId > maxGroupTargetId) {
                    maxGroupTargetId = res.maxTargetMsgId
                }
                lastTopicSynced = cluster[cluster.length - 1].id
                await this.deps.forumService.updateMigrationCheckpoint(topic.wxId, {
                    migratedFromChatId: group.chatId,
                    migratedLastMsgId: maxGroupTargetId,
                    topicLastSyncedMsgId: lastTopicSynced,
                    legacyAnchorMsgId: maxGroupTargetId || topic.legacyAnchorMsgId || null,
                })
                await options.onBatch?.(res.copied, res.skipped)
                if (i + 1 < clusters.length && options.paceMs > 0) {
                    await options.sleep(options.paceMs, options.signal)
                }
            }
        }

        const latestGroupMsg = maxGroupTargetId
            || (await this.deps.forumService.getLatestTelegramMessageId?.(group.chatId))
            || topic.legacyAnchorMsgId
            || null

        await this.deps.forumService.updateMigrationCheckpoint(topic.wxId, {
            migratedFromChatId: group.chatId,
            migratedLastMsgId: maxGroupTargetId,
            topicLastSyncedMsgId: lastTopicSynced,
            legacyAnchorMsgId: latestGroupMsg,
        })

        let topicClosed = false
        if (options.closeTopic && topic.threadId) {
            topicClosed = Boolean(await this.deps.forumService.closeTopic?.(topic.chatId, topic.threadId).catch(() => false))
        }

        return {
            wxId: topic.wxId,
            name: group.alias || group.name || topic.name || topic.wxId,
            groupChatId: group.chatId,
            reusedExisting,
            unarchived,
            copiedMessages,
            skippedMessages,
            topicClosed,
            groupLink: buildTelegramChatLink(group.chatId, latestGroupMsg),
            topicLink: buildTelegramChatLink(topic.chatId, topic.threadId, topic.threadId),
        }
    }

    /**
     * Single-chat Fold-In: Fold a standalone group into Forum Topics (bounded recent sync with timestamps, or zero-copy link-only!).
     */
    async foldGroupToTopic(
        wxId: string,
        options: {copyDelta?: boolean; archiveGroup?: boolean; maxMessages?: number} = {},
    ): Promise<FoldToTopicResult> {
        if (!await this.deps.forumService.isEnabled()) {
            throw new Error('请先在私聊 /forum 开启话题聚合模式（仅公众号话题、分类 3 群或单一总群）')
        }
        const group = await this.findLegacyGroup(wxId)
        if (!group || !Number.isSafeInteger(group.chatId) || group.chatId >= 0) {
            throw new Error('未找到对应的独立群组绑定记录')
        }
        if (this.deps.forumService.isEligibleForCurrentMode && !await this.deps.forumService.isEligibleForCurrentMode(group.wxId, group.type)) {
            throw new Error('当前为「仅公众号/服务号话题」模式，仅公众号可收入话题；如需收纳普通好友或群聊请先在 /forum 切换为分类 3 群或单一总群')
        }

        if (group.preferStandalone) {
            group.preferStandalone = false
            if (typeof this.deps.saveLegacyGroup === 'function') {
                await this.deps.saveLegacyGroup(group)
            }
        }

        const title = formatTopicTitleForGroup(group)
        const destination = await this.deps.forumService.forWechat(group.wxId, title, {
            type: group.type === 1 || group.wxId.endsWith('@chatroom') ? 1 : 0,
            alias: group.alias || undefined,
            avatarLink: group.avatarLink || undefined,
            isReceive: group.isReceive,
            isForwardOthers: group.isForwardOthers,
            autoCreate: true,
            migratedFromChatId: group.chatId,
        })
        if (!destination) {
            throw new Error('创建或定位对应话题失败')
        }
        await this.deps.forumService.reopenClosedTopic?.(destination.chatId, destination.threadId).catch(() => false)

        const topicRecord = await this.deps.forumService.getTopic(group.wxId)
        let copiedMessages = 0
        let skippedMessages = 0
        let lastGroupSynced = topicRecord?.migratedFromChatId === group.chatId ? (topicRecord.migratedLastMsgId || 0) : 0
        let maxTopicTargetId = topicRecord?.topicLastSyncedMsgId || 0
        let anchorId: number | null = topicRecord?.legacyAnchorMsgId || null

        if (options.copyDelta !== false) {
            const sleep = this.deps.sleep ?? defaultSleep
            const paceMs = this.deps.paceMs ?? BATCH_PACE_MS
            const deltaEntries = await this.resolveSourceMessages(group.chatId, lastGroupSynced, undefined, options.maxMessages)
            const clusters = groupEntriesByTimeWindow(deltaEntries, TRANSFER_BATCH_SIZE)
            for (let i = 0; i < clusters.length; i++) {
                const cluster = clusters[i]
                const res = await this.transferClusterWithFallback({
                    wxId: group.wxId,
                    fromChatId: group.chatId,
                    fromThreadId: undefined,
                    targetChatId: destination.chatId,
                    targetThreadId: destination.threadId,
                    cluster,
                    sleep,
                })
                copiedMessages += res.copied
                skippedMessages += res.skipped
                if (res.maxTargetMsgId > maxTopicTargetId) {
                    maxTopicTargetId = res.maxTargetMsgId
                }
                lastGroupSynced = cluster[cluster.length - 1].id
                anchorId = lastGroupSynced
                await this.deps.forumService.updateMigrationCheckpoint(group.wxId, {
                    migratedFromChatId: group.chatId,
                    migratedLastMsgId: lastGroupSynced,
                    topicLastSyncedMsgId: maxTopicTargetId,
                    legacyAnchorMsgId: anchorId,
                    migrationStatus: 'in_progress',
                })
                if (i + 1 < clusters.length && paceMs > 0) {
                    await sleep(paceMs)
                }
            }
            await this.deps.forumService.updateMigrationCheckpoint(group.wxId, {
                migratedFromChatId: group.chatId,
                migratedLastMsgId: lastGroupSynced,
                topicLastSyncedMsgId: maxTopicTargetId,
                legacyAnchorMsgId: anchorId ?? (await this.deps.forumService.getLatestTelegramMessageId?.(group.chatId)) ?? null,
                migrationStatus: 'done',
            })
        } else {
            const latest = await this.deps.forumService.getLatestTelegramMessageId?.(group.chatId)
            anchorId = latest ?? anchorId
            await this.deps.forumService.updateMigrationCheckpoint(group.wxId, {
                migratedFromChatId: group.chatId,
                legacyAnchorMsgId: anchorId,
            })
        }

        let archivedGroup = false
        if (options.archiveGroup !== false) {
            archivedGroup = Boolean(await this.deps.forumService.archiveLegacyChat(group.chatId).catch(() => false))
        }

        return {
            wxId: group.wxId,
            name: title,
            topicChatId: destination.chatId,
            topicThreadId: destination.threadId,
            copiedMessages,
            skippedMessages,
            archivedGroup,
            topicLink: buildTelegramChatLink(destination.chatId, destination.threadId, destination.threadId),
            legacyLink: buildTelegramChatLink(group.chatId, anchorId),
        }
    }

    /**
     * Pull recent delta history from an existing standalone group into the current topic with original send timestamps.
     */
    async pullLegacyHistoryToTopic(
        wxId: string,
        options: {maxMessages?: number} = {},
    ): Promise<{copiedMessages: number; skippedMessages: number}> {
        const group = await this.findLegacyGroup(wxId)
        const topic = await this.deps.forumService.getTopic(wxId)
        if (!group || !topic || !topic.threadId) {
            throw new Error('未找到对应的原独立群或话题')
        }
        const sleep = this.deps.sleep ?? defaultSleep
        const paceMs = this.deps.paceMs ?? BATCH_PACE_MS
        let lastGroupSynced = topic.migratedFromChatId === group.chatId ? (topic.migratedLastMsgId || 0) : 0
        let maxTopicTargetId = topic.topicLastSyncedMsgId || 0
        let copiedMessages = 0
        let skippedMessages = 0

        const deltaEntries = await this.resolveSourceMessages(group.chatId, lastGroupSynced, undefined, options.maxMessages)
        const clusters = groupEntriesByTimeWindow(deltaEntries, TRANSFER_BATCH_SIZE)
        for (let i = 0; i < clusters.length; i++) {
            const cluster = clusters[i]
            const res = await this.transferClusterWithFallback({
                wxId,
                fromChatId: group.chatId,
                fromThreadId: undefined,
                targetChatId: topic.chatId,
                targetThreadId: topic.threadId,
                cluster,
                sleep,
            })
            copiedMessages += res.copied
            skippedMessages += res.skipped
            if (res.maxTargetMsgId > maxTopicTargetId) maxTopicTargetId = res.maxTargetMsgId
            lastGroupSynced = cluster[cluster.length - 1].id
            await this.deps.forumService.updateMigrationCheckpoint(wxId, {
                migratedFromChatId: group.chatId,
                migratedLastMsgId: lastGroupSynced,
                topicLastSyncedMsgId: maxTopicTargetId,
                legacyAnchorMsgId: lastGroupSynced,
                migrationStatus: 'in_progress',
            })
            if (i + 1 < clusters.length && paceMs > 0) {
                await sleep(paceMs)
            }
        }
        await this.deps.forumService.updateMigrationCheckpoint(wxId, {
            migratedFromChatId: group.chatId,
            migratedLastMsgId: lastGroupSynced,
            topicLastSyncedMsgId: maxTopicTargetId,
            legacyAnchorMsgId: lastGroupSynced,
            migrationStatus: 'done',
        })
        return {copiedMessages, skippedMessages}
    }

    private async withRateLimitRetry<T>(
        fn: () => Promise<T>,
        sleep: (ms: number, signal?: AbortSignal) => Promise<void>,
        signal?: AbortSignal,
    ): Promise<T> {
        for (let attempt = 0; attempt < 5; attempt++) {
            try {
                return await fn()
            } catch (error) {
                const retryAfter = parseRetryAfterSeconds(error)
                if (retryAfter !== undefined && attempt < 4) {
                    await sleep((retryAfter + 1) * 1000, signal)
                    continue
                }
                throw error
            }
        }
        return fn()
    }

    /**
     * Transfer a time-clustered batch of messages:
     * 1. Emits a silent original-timestamp header (`🕒 YYYY-MM-DD HH:mm`) when original dates are known.
     * 2. Prefers Bot API `forwardMessages` (preserves native `forward_origin.date` on ALL media/text/stickers in 1 call),
     *    falling back to `copyMessages` and then per-message `forwardMessage` / `copyMessage` for partial deletions.
     */
    private async transferClusterWithFallback(params: {
        wxId: string
        fromChatId: number
        fromThreadId?: number
        targetChatId: number
        targetThreadId?: number
        cluster: readonly TelegramHistoryEntry[]
        sleep: (ms: number, signal?: AbortSignal) => Promise<void>
        signal?: AbortSignal
    }): Promise<{copied: number; skipped: number; maxTargetMsgId: number}> {
        let copied = 0
        let skipped = 0
        let maxTargetMsgId = 0
        const messageIds = params.cluster.map(e => e.id)

        const headerHtml = formatTimeClusterHeader(params.cluster)
        if (headerHtml && typeof this.deps.telegram.sendTimeDivider === 'function') {
            try {
                const dividerId = await this.withRateLimitRetry(
                    () => this.deps.telegram.sendTimeDivider!(params.targetChatId, headerHtml, params.targetThreadId),
                    params.sleep,
                    params.signal,
                )
                if (dividerId && dividerId > maxTargetMsgId) maxTargetMsgId = dividerId
            } catch {
                // Non-fatal: proceed even if timestamp divider couldn't be sent.
            }
        }

        const tryBatch = async (fn: () => Promise<number[]>) => {
            const newIds = await this.withRateLimitRetry(fn, params.sleep, params.signal)
            for (let i = 0; i < messageIds.length; i++) {
                const newId = newIds[i]
                if (Number.isSafeInteger(newId) && newId > 0) {
                    if (newId > maxTargetMsgId) maxTargetMsgId = newId
                    await this.deps.remapCopiedMessage({
                        oldChatId: params.fromChatId,
                        oldThreadId: params.fromThreadId ?? null,
                        oldTgBotMsgId: messageIds[i],
                        newChatId: params.targetChatId,
                        newThreadId: params.targetThreadId ?? null,
                        newTgBotMsgId: newId,
                        wxId: params.wxId,
                    })
                    copied++
                } else {
                    skipped++
                }
            }
        }

        if (typeof this.deps.telegram.forwardMessages === 'function') {
            try {
                await tryBatch(() => this.deps.telegram.forwardMessages!(params.targetChatId, params.fromChatId, messageIds, params.targetThreadId))
                return {copied, skipped, maxTargetMsgId}
            } catch (error) {
                if (!isSkippableTransferError(error)) throw error
            }
        }

        try {
            await tryBatch(() => this.deps.telegram.copyMessages(params.targetChatId, params.fromChatId, messageIds, params.targetThreadId))
            return {copied, skipped, maxTargetMsgId}
        } catch (error) {
            if (!isSkippableTransferError(error)) throw error
        }

        for (const msgId of messageIds) {
            if (params.signal?.aborted) {
                throw Object.assign(new Error('Migration cancelled'), {code: 'MIGRATION_CANCELLED'})
            }
            try {
                let newId: number | undefined
                if (typeof this.deps.telegram.forwardMessage === 'function') {
                    try {
                        newId = await this.withRateLimitRetry(
                            () => this.deps.telegram.forwardMessage!(params.targetChatId, params.fromChatId, msgId, params.targetThreadId),
                            params.sleep,
                            params.signal,
                        )
                    } catch (fwdErr) {
                        if (!isSkippableTransferError(fwdErr)) throw fwdErr
                    }
                }
                if (!newId) {
                    newId = await this.withRateLimitRetry(
                        () => this.deps.telegram.copyMessage(params.targetChatId, params.fromChatId, msgId, params.targetThreadId),
                        params.sleep,
                        params.signal,
                    )
                }
                if (newId) {
                    if (newId > maxTargetMsgId) maxTargetMsgId = newId
                    await this.deps.remapCopiedMessage({
                        oldChatId: params.fromChatId,
                        oldThreadId: params.fromThreadId ?? null,
                        oldTgBotMsgId: msgId,
                        newChatId: params.targetChatId,
                        newThreadId: params.targetThreadId ?? null,
                        newTgBotMsgId: newId,
                        wxId: params.wxId,
                    })
                    copied++
                } else {
                    skipped++
                }
            } catch (singleErr) {
                if (isSkippableTransferError(singleErr)) {
                    skipped++
                } else {
                    throw singleErr
                }
            }
        }
        return {copied, skipped, maxTargetMsgId}
    }
}
