import type {DataSource} from 'typeorm'
import {AppDataSource} from '../data-sourse'
import {AbstractClient} from '../base/BaseClient'
import {config} from '../config'
import {BindGroup} from '../entity/BindGroup'
import {Message} from '../entity/Message'
import {FormatUtils} from '../util/FormatUtils'
import {BindGroupService} from './BindGroupService'
import {ChatForumService} from './ChatForumService'

const COPY_BATCH_SIZE = 50
const BATCH_PACE_MS = 1200

export interface MigrationProgress {
    running: boolean
    cancelled: boolean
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
}

export interface ForumMigrationTelegram {
    copyMessages(
        targetChatId: number,
        fromChatId: number,
        messageIds: number[],
        threadId: number,
    ): Promise<number[]>
    copyMessage(
        targetChatId: number,
        fromChatId: number,
        messageId: number,
        threadId: number,
    ): Promise<number | undefined>
}

export interface ForumMigrationDeps {
    listLegacyGroups: () => Promise<BindGroup[]>
    isManagedForum: (chatId: number) => Promise<boolean>
    forumService: Pick<
        ChatForumService,
        'isEnabled' | 'forWechat' | 'getTopic' | 'updateMigrationCheckpoint' | 'archiveLegacyChat'
    >
    listMessagesForChat: (chatId: number, afterTgMsgId: number) => Promise<LegacyMessageRow[]>
    remapCopiedMessage: (params: {
        oldChatId: number
        oldTgBotMsgId: number
        newChatId: number
        newThreadId: number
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

function isSkippableCopyError(error: unknown): boolean {
    const err = error as {response?: {error_code?: number; description?: string}; error_code?: number; description?: string; message?: string} | undefined
    const res = err?.response ?? err
    const code = res?.error_code
    const desc = String(res?.description || err?.message || '')
    if (code === 400) {
        return /message to copy not found|message not found|message can't be copied|message cannot be copied|message_id_invalid|chat not found|no messages to copy|MESSAGE_ID_INVALID/i.test(desc)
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

function createBotApiMigrationTelegram(): ForumMigrationTelegram {
    const callApi = async <T>(method: string, payload: Record<string, unknown>): Promise<T> => {
        const bot = AbstractClient.getSpyClient('botClient')?.client?.telegram
        if (!bot || typeof bot.callApi !== 'function') {
            throw new Error('Telegram Bot API client is unavailable')
        }
        return (bot.callApi as (m: string, p: Record<string, unknown>) => Promise<T>).call(bot, method, payload)
    }
    return {
        async copyMessages(targetChatId, fromChatId, messageIds, threadId) {
            const result = await callApi<Array<{message_id: number}>>('copyMessages', {
                chat_id: targetChatId,
                from_chat_id: fromChatId,
                message_ids: messageIds,
                message_thread_id: threadId,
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
                message_thread_id: threadId,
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
            isManagedForum: async chatId => BindGroupService.getInstance().isManagedForum(chatId),
            forumService: ChatForumService.getInstance(),
            listMessagesForChat: async (chatId, afterTgMsgId) => {
                const repo = getDataSource().getRepository(Message)
                const rows = await repo.createQueryBuilder('m')
                    .select(['m.id', 'm.tgBotMsgId'])
                    .where('m.chatId = :chatId AND m.threadId IS NULL AND m.tgBotMsgId > :after', {
                        chatId,
                        after: afterTgMsgId,
                    })
                    .orderBy('m.tgBotMsgId', 'ASC')
                    .addOrderBy('m.id', 'ASC')
                    .getMany()
                return rows
                    .filter(r => Number.isSafeInteger(r.tgBotMsgId) && r.tgBotMsgId > 0)
                    .map(r => ({id: r.id, tgBotMsgId: r.tgBotMsgId}))
            },
            remapCopiedMessage: async ({oldChatId, oldTgBotMsgId, newChatId, newThreadId, newTgBotMsgId, wxId}) => {
                const repo = getDataSource().getRepository(Message)
                await repo.createQueryBuilder()
                    .update(Message)
                    .set({
                        chatId: newChatId,
                        threadId: newThreadId,
                        tgBotMsgId: newTgBotMsgId,
                        conversationWxId: wxId,
                    })
                    .where('chatId = :oldChatId AND tgBotMsgId = :oldTgBotMsgId AND threadId IS NULL', {
                        oldChatId,
                        oldTgBotMsgId,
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

    async migrateAll(options: {
        archiveLegacy?: boolean
        onProgress?: (progress: MigrationProgress) => void | Promise<void>
    } = {}): Promise<MigrationProgress> {
        if (this.status.running) return this.getProgress()
        if (!await this.deps.forumService.isEnabled()) {
            throw new Error('请先开启全量话题聚合模式（分类 3 大群或单一总群）后再迁移历史记录。')
        }

        const allLegacy = await this.deps.listLegacyGroups()
        const eligible: BindGroup[] = []
        for (const group of allLegacy) {
            if (!group?.wxId || !Number.isSafeInteger(group.chatId) || group.chatId >= 0) continue
            if (await this.deps.isManagedForum(group.chatId)) continue
            eligible.push(group)
        }

        const controller = new AbortController()
        this.abortController = controller
        const sleep = this.deps.sleep ?? defaultSleep
        const paceMs = this.deps.paceMs ?? BATCH_PACE_MS
        this.status = {
            running: true,
            cancelled: false,
            totalGroups: eligible.length,
            completedGroups: 0,
            skippedGroups: 0,
            failedGroups: 0,
            copiedMessages: 0,
            skippedMessages: 0,
            archivedLegacyGroups: 0,
        }
        const emit = async () => {
            try {
                await options.onProgress?.(this.getProgress())
            } catch {
                // UI progress failure must never abort migration.
            }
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
                    if (
                        existingTopic?.status === 'ready'
                        && existingTopic.threadId
                        && existingTopic.migrationStatus === 'done'
                        && existingTopic.migratedFromChatId === group.chatId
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

                    const topicRecord = await this.deps.forumService.getTopic(group.wxId)
                    const resumeAfter = topicRecord?.migratedFromChatId === group.chatId
                        ? (topicRecord.migratedLastMsgId || 0)
                        : 0

                    await this.deps.forumService.updateMigrationCheckpoint(group.wxId, {
                        migratedFromChatId: group.chatId,
                        migratedLastMsgId: resumeAfter,
                        migrationStatus: 'in_progress',
                    })

                    const rows = await this.deps.listMessagesForChat(group.chatId, resumeAfter)
                    // Deduplicate identical tgBotMsgId while preserving ascending order.
                    const uniqueIds: number[] = []
                    const seenIds = new Set<number>()
                    for (const row of rows) {
                        if (!seenIds.has(row.tgBotMsgId)) {
                            seenIds.add(row.tgBotMsgId)
                            uniqueIds.push(row.tgBotMsgId)
                        }
                    }

                    for (let i = 0; i < uniqueIds.length; i += COPY_BATCH_SIZE) {
                        if (controller.signal.aborted) break
                        const batch = uniqueIds.slice(i, i + COPY_BATCH_SIZE)
                        await this.copyBatchWithFallback(
                            group,
                            destination.chatId,
                            destination.threadId,
                            batch,
                            sleep,
                            controller.signal,
                        )
                        const lastProcessed = batch[batch.length - 1]
                        await this.deps.forumService.updateMigrationCheckpoint(group.wxId, {
                            migratedLastMsgId: lastProcessed,
                            migrationStatus: 'in_progress',
                        })
                        await emit()
                        if (i + COPY_BATCH_SIZE < uniqueIds.length && paceMs > 0) {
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
                        this.status.cancelled = true
                        break
                    }
                    this.status.failedGroups++
                    this.status.lastError = String(error?.message || error)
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

    private async copyBatchWithFallback(
        group: BindGroup,
        targetChatId: number,
        targetThreadId: number,
        batch: number[],
        sleep: (ms: number, signal?: AbortSignal) => Promise<void>,
        signal: AbortSignal,
    ): Promise<void> {
        for (let attempt = 0; attempt < 3; attempt++) {
            try {
                const copiedIds = await this.deps.telegram.copyMessages(targetChatId, group.chatId, batch, targetThreadId)
                for (let idx = 0; idx < batch.length; idx++) {
                    const newId = copiedIds[idx]
                    if (Number.isSafeInteger(newId) && newId > 0) {
                        await this.deps.remapCopiedMessage({
                            oldChatId: group.chatId,
                            oldTgBotMsgId: batch[idx],
                            newChatId: targetChatId,
                            newThreadId: targetThreadId,
                            newTgBotMsgId: newId,
                            wxId: group.wxId,
                        })
                        this.status.copiedMessages++
                    } else {
                        this.status.skippedMessages++
                    }
                }
                return
            } catch (error) {
                const retryAfter = parseRetryAfterSeconds(error)
                if (retryAfter) {
                    await sleep((retryAfter + 1) * 1000, signal)
                    continue
                }
                if (!isSkippableCopyError(error)) throw error
                // Batch contained at least one deleted/uncopyable message; copy individually.
                for (const msgId of batch) {
                    if (signal.aborted) throw Object.assign(new Error('Migration cancelled'), {code: 'MIGRATION_CANCELLED'})
                    await this.copySingleMessage(group, targetChatId, targetThreadId, msgId, sleep, signal)
                }
                return
            }
        }
    }

    private async copySingleMessage(
        group: BindGroup,
        targetChatId: number,
        targetThreadId: number,
        msgId: number,
        sleep: (ms: number, signal?: AbortSignal) => Promise<void>,
        signal: AbortSignal,
    ): Promise<void> {
        for (let attempt = 0; attempt < 3; attempt++) {
            try {
                const newId = await this.deps.telegram.copyMessage(targetChatId, group.chatId, msgId, targetThreadId)
                if (newId && newId > 0) {
                    await this.deps.remapCopiedMessage({
                        oldChatId: group.chatId,
                        oldTgBotMsgId: msgId,
                        newChatId: targetChatId,
                        newThreadId: targetThreadId,
                        newTgBotMsgId: newId,
                        wxId: group.wxId,
                    })
                    this.status.copiedMessages++
                } else {
                    this.status.skippedMessages++
                }
                return
            } catch (error) {
                const retryAfter = parseRetryAfterSeconds(error)
                if (retryAfter) {
                    await sleep((retryAfter + 1) * 1000, signal)
                    continue
                }
                if (isSkippableCopyError(error)) {
                    this.status.skippedMessages++
                    return
                }
                throw error
            }
        }
        this.status.skippedMessages++
    }
}
