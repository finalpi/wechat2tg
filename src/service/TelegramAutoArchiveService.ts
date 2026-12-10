import fs from 'node:fs'
import path from 'node:path'
import {Api, TelegramClient as GramClient} from 'telegram'
import {returnBigInt} from 'telegram/Helpers'
import {config} from '../config'
import {BindGroupService} from './BindGroupService'
import {ChatForumService} from './ChatForumService'
import {ConfigurationService} from './ConfigurationService'
import {isBasicGroupChatId, parseTelegramFloodWaitSeconds, TelegramOrphanGroupService} from './TelegramOrphanGroupService'

export const DEFAULT_AUTO_ARCHIVE_DAYS = 7
const SECONDS_PER_DAY = 86400
const INITIAL_DELAY_MS = 30 * 1000
const SWEEP_INTERVAL_MS = 6 * 60 * 60 * 1000
const ARCHIVE_BATCH_SIZE = 20
const MAX_ARCHIVE_PER_SWEEP = 100
const DEFAULT_TRACKED_STATE_PATH = path.resolve(process.cwd(), 'storage', 'auto-archived-chats.json')

export function loadAutoArchivedStateFile(filePath = DEFAULT_TRACKED_STATE_PATH): Set<number> {
    try {
        if (!fs.existsSync(filePath)) return new Set()
        const raw = JSON.parse(fs.readFileSync(filePath, 'utf8'))
        const list = Array.isArray(raw) ? raw : Array.isArray(raw?.chatIds) ? raw.chatIds : []
        const ids = new Set<number>()
        for (const item of list) {
            const id = Number(item)
            if (Number.isSafeInteger(id) && id < 0) ids.add(id)
        }
        return ids
    } catch {
        return new Set()
    }
}

export function saveAutoArchivedStateFile(chatIds: ReadonlySet<number>, filePath = DEFAULT_TRACKED_STATE_PATH): void {
    try {
        fs.mkdirSync(path.dirname(filePath), {recursive: true})
        const sorted = Array.from(chatIds).filter(id => Number.isSafeInteger(id) && id < 0).sort((a, b) => a - b)
        const tmp = `${filePath}.${process.pid}.${Date.now()}.tmp`
        fs.writeFileSync(tmp, JSON.stringify({chatIds: sorted}, null, 2), 'utf8')
        fs.renameSync(tmp, filePath)
    } catch {
        // Non-fatal: in-memory tracking still remains active for the current session.
    }
}

export interface DialogActivitySnapshot {
    chatId: number
    inputEntity?: Api.TypeInputPeer
    date: number
    archived: boolean
    folderId?: number
    pinned: boolean
    isBasicChat?: boolean
    participantsCount?: number
}

export interface AutoArchiveSweepResult {
    status: 'disabled' | 'cooldown' | 'busy' | 'unavailable' | 'done'
    scanned: number
    archived: number
    archivedOrphans?: number
    unarchived?: number
    adoptedArchived?: number
}

function parseFloodWaitSeconds(error: unknown): number | undefined {
    const err = error as {seconds?: unknown; errorMessage?: unknown; message?: unknown} | undefined
    if (typeof err?.seconds === 'number' && Number.isFinite(err.seconds) && err.seconds > 0) {
        return Math.ceil(err.seconds)
    }
    const text = String(err?.errorMessage || err?.message || '')
    const match = /FLOOD_WAIT_(\d+)/i.exec(text)
    if (match) {
        const seconds = Number(match[1])
        if (Number.isFinite(seconds) && seconds > 0) return Math.ceil(seconds)
    }
    return undefined
}

/**
 * Pure selection helper for inactive bound WeChat chats eligible for Telegram Archive (folderId=1).
 * Never selects positive user/bot chats, managed Official Account Forum supergroups,
 * already-archived chats, pinned chats, or dialogs without a valid last-message timestamp.
 */
export function selectAutoArchiveCandidates(
    dialogs: DialogActivitySnapshot[],
    boundChatIds: ReadonlySet<number>,
    managedForumIds: ReadonlySet<number>,
    nowSec: number,
    inactiveDays = DEFAULT_AUTO_ARCHIVE_DAYS,
    maxCount = MAX_ARCHIVE_PER_SWEEP,
): DialogActivitySnapshot[] {
    const days = Number.isFinite(inactiveDays) && inactiveDays >= 1 ? Math.floor(inactiveDays) : DEFAULT_AUTO_ARCHIVE_DAYS
    const cutoffSec = nowSec - days * SECONDS_PER_DAY
    const seen = new Set<number>()
    const eligible: DialogActivitySnapshot[] = []
    for (const dialog of dialogs) {
        const id = dialog.chatId
        if (!Number.isSafeInteger(id) || id >= 0) continue
        if (seen.has(id)) continue
        seen.add(id)
        if (!boundChatIds.has(id)) continue
        if (managedForumIds.has(id)) continue
        if (dialog.archived || dialog.folderId === 1) continue
        if (dialog.pinned) continue
        if (!Number.isFinite(dialog.date) || dialog.date <= 0) continue
        if (dialog.date > cutoffSec) continue
        eligible.push(dialog)
    }
    eligible.sort((a, b) => a.date - b.date)
    return eligible.slice(0, Math.max(1, maxCount))
}

/**
 * Pure pre-selection helper for inactive unbound basic groups that may be
 * 2-member `{owner, bot}` orphan groups. Every returned dialog MUST still be
 * live-verified via `verifyOrphanChat` before archiving.
 */
export function selectOrphanAutoArchivePreCandidates(
    dialogs: DialogActivitySnapshot[],
    boundChatIds: ReadonlySet<number>,
    managedForumIds: ReadonlySet<number>,
    nowSec: number,
    inactiveDays = DEFAULT_AUTO_ARCHIVE_DAYS,
    maxCount = MAX_ARCHIVE_PER_SWEEP,
): DialogActivitySnapshot[] {
    const days = Number.isFinite(inactiveDays) && inactiveDays >= 1 ? Math.floor(inactiveDays) : DEFAULT_AUTO_ARCHIVE_DAYS
    const cutoffSec = nowSec - days * SECONDS_PER_DAY
    const seen = new Set<number>()
    const eligible: DialogActivitySnapshot[] = []
    for (const dialog of dialogs) {
        const id = dialog.chatId
        if (!isBasicGroupChatId(id)) continue
        if (seen.has(id)) continue
        seen.add(id)
        if (boundChatIds.has(id)) continue
        if (managedForumIds.has(id)) continue
        if (dialog.isBasicChat !== true) continue
        if (typeof dialog.participantsCount === 'number' && dialog.participantsCount !== 2) continue
        if (dialog.archived || dialog.folderId === 1) continue
        if (dialog.pinned) continue
        if (!Number.isFinite(dialog.date) || dialog.date <= 0) continue
        if (dialog.date > cutoffSec) continue
        eligible.push(dialog)
    }
    eligible.sort((a, b) => a.date - b.date)
    return eligible.slice(0, Math.max(1, maxCount))
}

export interface AutoArchiveDeps {
    isEnabled: () => Promise<boolean>
    getBoundChatIds: () => Promise<Set<number>>
    getEligibleUnarchiveChatIds?: () => Promise<Set<number>>
    getManagedForumIds: () => Promise<Set<number>>
    listActiveDialogs: () => Promise<DialogActivitySnapshot[]>
    listArchivedDialogs?: () => Promise<DialogActivitySnapshot[]>
    archivePeers: (peers: Api.TypeInputPeer[]) => Promise<void>
    unarchivePeers?: (peers: Api.TypeInputPeer[]) => Promise<void>
    unarchiveChat?: (chatId: number) => Promise<boolean>
    loadTrackedAutoArchived?: () => Set<number>
    saveTrackedAutoArchived?: (chatIds: ReadonlySet<number>) => void
    verifyOrphanChat?: (chatId: number) => Promise<boolean>
    inactiveDays?: () => number
    nowMs?: () => number
}

export class TelegramAutoArchiveService {
    private static readonly instances = new WeakMap<GramClient, TelegramAutoArchiveService>()
    private static activeInstance?: TelegramAutoArchiveService

    private running = false
    private blockedUntil = 0
    private initialTimer?: NodeJS.Timeout
    private intervalTimer?: NodeJS.Timeout
    private trackedAutoArchived?: Set<number>
    private readonly unarchiving = new Set<number>()

    constructor(private readonly deps: AutoArchiveDeps) {}

    private getTrackedAutoArchived(): Set<number> {
        if (!this.trackedAutoArchived) {
            this.trackedAutoArchived = this.deps.loadTrackedAutoArchived
                ? new Set(this.deps.loadTrackedAutoArchived())
                : new Set()
        }
        return this.trackedAutoArchived
    }

    private persistTrackedAutoArchived(): void {
        if (!this.trackedAutoArchived) return
        this.deps.saveTrackedAutoArchived?.(this.trackedAutoArchived)
    }

    static forClient(client: GramClient): TelegramAutoArchiveService {
        let instance = TelegramAutoArchiveService.instances.get(client)
        if (!instance) {
            const mapDialogs = (rawDialogs: any[]): DialogActivitySnapshot[] => {
                const snapshots: DialogActivitySnapshot[] = []
                for (const d of rawDialogs) {
                    const rawId = d.id !== undefined && d.id !== null ? Number(d.id.toString()) : NaN
                    if (!Number.isSafeInteger(rawId)) continue
                    const rawDate = Number(d.date ?? d.message?.date ?? 0)
                    const folderId = typeof d.folderId === 'number' ? d.folderId : undefined
                    const entity: any = d.entity
                    const isBasicChat = Boolean(
                        entity
                        && entity.className === 'Chat'
                        && !entity.deactivated
                        && !entity.left
                        && !entity.kicked
                        && !entity.migratedTo,
                    )
                    const participantsCount = typeof entity?.participantsCount === 'number' ? entity.participantsCount : undefined
                    snapshots.push({
                        chatId: rawId,
                        inputEntity: d.inputEntity,
                        date: Number.isFinite(rawDate) ? rawDate : 0,
                        archived: Boolean(d.archived) || folderId === 1,
                        folderId,
                        pinned: Boolean(d.pinned),
                        isBasicChat,
                        participantsCount,
                    })
                }
                return snapshots
            }
            instance = new TelegramAutoArchiveService({
                isEnabled: async () => Boolean((await ConfigurationService.getInstance().getConfig())?.autoArchive),
                getBoundChatIds: async () => {
                    const groups = await BindGroupService.getInstance().getAll()
                    const ids = new Set<number>()
                    for (const group of groups || []) {
                        const chatId = Number(group?.chatId)
                        if (Number.isSafeInteger(chatId) && chatId < 0) ids.add(chatId)
                    }
                    return ids
                },
                getEligibleUnarchiveChatIds: async () => {
                    const [groups, forumMode, topics] = await Promise.all([
                        BindGroupService.getInstance().getAll(),
                        ChatForumService.getInstance().getMode().catch(() => 'off' as const),
                        ChatForumService.getInstance().listTopics().catch(() => []),
                    ])
                    const topicWxIds = new Set(
                        (topics || [])
                            .filter(t => t?.status === 'ready' && typeof t.threadId === 'number' && t.threadId > 1)
                            .map(t => t.wxId),
                    )
                    const ids = new Set<number>()
                    for (const group of groups || []) {
                        const chatId = Number(group?.chatId)
                        if (!Number.isSafeInteger(chatId) || chatId >= 0) continue
                        if (group.isReceive === false) continue
                        if (forumMode !== 'off' && !group.preferStandalone && topicWxIds.has(group.wxId)) continue
                        ids.add(chatId)
                    }
                    return ids
                },
                getManagedForumIds: async () => BindGroupService.getInstance().getManagedForumChatIds(),
                listActiveDialogs: async () => mapDialogs(await client.getDialogs({archived: false})),
                listArchivedDialogs: async () => mapDialogs(await client.getDialogs({archived: true})),
                archivePeers: async peers => {
                    await client.invoke(new Api.folders.EditPeerFolders({
                        folderPeers: peers.map(peer => new Api.InputFolderPeer({peer, folderId: 1})),
                    }))
                },
                unarchivePeers: async peers => {
                    await client.invoke(new Api.folders.EditPeerFolders({
                        folderPeers: peers.map(peer => new Api.InputFolderPeer({peer, folderId: 0})),
                    }))
                },
                unarchiveChat: async chatId => {
                    let peer: Api.TypeInputPeer | undefined
                    try {
                        peer = await client.getInputEntity(returnBigInt(chatId))
                    } catch {
                        const archivedDialogs = await client.getDialogs({archived: true}).catch(() => [])
                        const found = archivedDialogs.find(d => d.id !== undefined && d.id !== null && Number(d.id.toString()) === chatId)
                        peer = found?.inputEntity
                    }
                    if (!peer) return false
                    await client.invoke(new Api.folders.EditPeerFolders({
                        folderPeers: [new Api.InputFolderPeer({peer, folderId: 0})],
                    }))
                    return true
                },
                loadTrackedAutoArchived: () => loadAutoArchivedStateFile(),
                saveTrackedAutoArchived: chatIds => saveAutoArchivedStateFile(chatIds),
                verifyOrphanChat: chatId => TelegramOrphanGroupService.forClient(client).isVerifiedOrphanGroup(chatId),
                inactiveDays: () => config.AUTO_ARCHIVE_DAYS || DEFAULT_AUTO_ARCHIVE_DAYS,
            })
            TelegramAutoArchiveService.instances.set(client, instance)
        }
        TelegramAutoArchiveService.activeInstance = instance
        return instance
    }

    static triggerActiveSweep(): void {
        if (!TelegramAutoArchiveService.activeInstance) return
        void TelegramAutoArchiveService.activeInstance.sweep().catch(() => undefined)
    }

    static notifyChatActivity(chatId: number): void {
        if (!TelegramAutoArchiveService.activeInstance) return
        if (!Number.isSafeInteger(chatId) || chatId >= 0) return
        void TelegramAutoArchiveService.activeInstance.unarchiveIfAutoArchived(chatId).catch(() => undefined)
    }

    async unarchiveIfAutoArchived(chatId: number): Promise<boolean> {
        if (!Number.isSafeInteger(chatId) || chatId >= 0) return false
        const tracked = this.getTrackedAutoArchived()
        if (!tracked.has(chatId)) return false
        if (!this.deps.unarchiveChat) return false
        const nowMs = this.deps.nowMs ? this.deps.nowMs() : Date.now()
        if (nowMs < this.blockedUntil) return false
        if (this.unarchiving.has(chatId)) return false
        this.unarchiving.add(chatId)
        try {
            const managedForumIds = await this.deps.getManagedForumIds().catch(() => new Set<number>())
            if (managedForumIds.has(chatId)) {
                tracked.delete(chatId)
                this.persistTrackedAutoArchived()
                return false
            }
            const unarchived = await this.deps.unarchiveChat(chatId)
            if (unarchived) {
                tracked.delete(chatId)
                this.persistTrackedAutoArchived()
                console.info('[TelegramAutoArchiveService] 检测到自动归档群恢复活跃，已移出归档')
                return true
            }
            return false
        } catch (error) {
            const waitSec = parseTelegramFloodWaitSeconds(error) || parseFloodWaitSeconds(error)
            if (waitSec) {
                this.blockedUntil = nowMs + (waitSec + 5) * 1000
                console.warn(`[TelegramAutoArchiveService] 移出归档触发 FloodWait(${waitSec}s)，稍后活跃时自动重试`)
            } else {
                console.warn('[TelegramAutoArchiveService] 自动移出归档失败:', (error as Error)?.message || error)
            }
            return false
        } finally {
            this.unarchiving.delete(chatId)
        }
    }

    start(): void {
        if (this.intervalTimer || this.initialTimer) return
        this.initialTimer = setTimeout(() => {
            this.initialTimer = undefined
            void this.sweep().catch(() => undefined)
        }, INITIAL_DELAY_MS)
        this.initialTimer.unref()
        this.intervalTimer = setInterval(() => {
            void this.sweep().catch(() => undefined)
        }, SWEEP_INTERVAL_MS)
        this.intervalTimer.unref()
    }

    stop(): void {
        if (this.initialTimer) {
            clearTimeout(this.initialTimer)
            this.initialTimer = undefined
        }
        if (this.intervalTimer) {
            clearInterval(this.intervalTimer)
            this.intervalTimer = undefined
        }
    }

    async sweep(): Promise<AutoArchiveSweepResult> {
        const nowMs = this.deps.nowMs ? this.deps.nowMs() : Date.now()
        if (this.running) return {status: 'busy', scanned: 0, archived: 0}
        if (nowMs < this.blockedUntil) return {status: 'cooldown', scanned: 0, archived: 0}
        this.running = true
        try {
            if (!await this.deps.isEnabled()) {
                return {status: 'disabled', scanned: 0, archived: 0}
            }
            const [boundChatIds, managedForumIds] = await Promise.all([
                this.deps.getBoundChatIds(),
                this.deps.getManagedForumIds(),
            ])
            if (boundChatIds.size === 0 && !this.deps.verifyOrphanChat) {
                return {status: 'done', scanned: 0, archived: 0}
            }
            const dialogs = await this.deps.listActiveDialogs()
            // Prune chats that are already back in the main dialog list (e.g. unarchived manually or by Telegram).
            const tracked = this.getTrackedAutoArchived()
            let trackedChanged = false
            for (const dialog of dialogs) {
                if (!dialog.archived && dialog.folderId !== 1 && tracked.delete(dialog.chatId)) {
                    trackedChanged = true
                }
            }
            const inactiveDays = this.deps.inactiveDays ? this.deps.inactiveDays() : DEFAULT_AUTO_ARCHIVE_DAYS
            const nowSec = Math.floor(nowMs / 1000)
            const boundCandidates = selectAutoArchiveCandidates(
                dialogs,
                boundChatIds,
                managedForumIds,
                nowSec,
                inactiveDays,
            ).filter(c => Boolean(c.inputEntity))

            const orphanCandidates: DialogActivitySnapshot[] = []
            const remainingBudget = Math.max(0, MAX_ARCHIVE_PER_SWEEP - boundCandidates.length)
            if (this.deps.verifyOrphanChat && remainingBudget > 0) {
                const preCandidates = selectOrphanAutoArchivePreCandidates(
                    dialogs,
                    boundChatIds,
                    managedForumIds,
                    nowSec,
                    inactiveDays,
                    remainingBudget,
                ).filter(c => Boolean(c.inputEntity))
                for (const candidate of preCandidates) {
                    const verified = await this.deps.verifyOrphanChat(candidate.chatId)
                    if (verified) orphanCandidates.push(candidate)
                }
            }

            const candidates = [...boundCandidates, ...orphanCandidates]
            const orphanSet = new Set(orphanCandidates.map(c => c.chatId))

            let archived = 0
            let archivedOrphans = 0
            for (let i = 0; i < candidates.length; i += ARCHIVE_BATCH_SIZE) {
                const batch = candidates.slice(i, i + ARCHIVE_BATCH_SIZE)
                const peers = batch.map(c => c.inputEntity!).filter(Boolean)
                if (!peers.length) continue
                await this.deps.archivePeers(peers)
                archived += peers.length
                archivedOrphans += batch.filter(c => orphanSet.has(c.chatId)).length
                for (const candidate of batch) {
                    if (!orphanSet.has(candidate.chatId)) {
                        tracked.add(candidate.chatId)
                        trackedChanged = true
                    }
                }
            }

            // Reconcile archived bound chats (including chats archived before upgrade):
            // - Recently active non-blacklisted standalone chats -> unarchive immediately.
            // - Inactive non-blacklisted standalone chats -> adopt into trackedAutoArchived so
            //   future live messages unarchive them instantly with zero overhead on active chats.
            let unarchived = 0
            let adoptedArchived = 0
            if (this.deps.listArchivedDialogs) {
                const eligibleUnarchiveIds = this.deps.getEligibleUnarchiveChatIds
                    ? await this.deps.getEligibleUnarchiveChatIds()
                    : boundChatIds
                for (const id of [...tracked]) {
                    if (!eligibleUnarchiveIds.has(id) || managedForumIds.has(id)) {
                        tracked.delete(id)
                        trackedChanged = true
                    }
                }
                const archivedDialogs = await this.deps.listArchivedDialogs()
                const days = Number.isFinite(inactiveDays) && inactiveDays >= 1 ? Math.floor(inactiveDays) : DEFAULT_AUTO_ARCHIVE_DAYS
                const cutoffSec = nowSec - days * SECONDS_PER_DAY
                const seenArchived = new Set<number>()
                const toUnarchive: DialogActivitySnapshot[] = []
                for (const dialog of archivedDialogs) {
                    const id = dialog.chatId
                    if (!Number.isSafeInteger(id) || id >= 0 || seenArchived.has(id)) continue
                    seenArchived.add(id)
                    if (!eligibleUnarchiveIds.has(id) || managedForumIds.has(id)) continue
                    if (Number.isFinite(dialog.date) && dialog.date > cutoffSec) {
                        toUnarchive.push(dialog)
                    } else if (!tracked.has(id)) {
                        tracked.add(id)
                        trackedChanged = true
                        adoptedArchived++
                    }
                }
                const unarchiveBatchTargets = toUnarchive.slice(0, MAX_ARCHIVE_PER_SWEEP)
                if (this.deps.unarchivePeers) {
                    for (let i = 0; i < unarchiveBatchTargets.length; i += ARCHIVE_BATCH_SIZE) {
                        const batch = unarchiveBatchTargets.slice(i, i + ARCHIVE_BATCH_SIZE)
                        const peers = batch.map(c => c.inputEntity!).filter(Boolean)
                        if (!peers.length) continue
                        await this.deps.unarchivePeers(peers)
                        unarchived += peers.length
                        for (const item of batch) {
                            if (tracked.delete(item.chatId)) trackedChanged = true
                        }
                    }
                } else if (this.deps.unarchiveChat) {
                    for (const item of unarchiveBatchTargets) {
                        if (await this.deps.unarchiveChat(item.chatId)) {
                            unarchived++
                            if (tracked.delete(item.chatId)) trackedChanged = true
                        }
                    }
                }
            }

            if (trackedChanged) {
                this.persistTrackedAutoArchived()
            }
            if (archived > 0) {
                const orphanNote = archivedOrphans > 0 ? `（含 ${archivedOrphans} 个未绑定双人孤儿群）` : ''
                console.info(`[TelegramAutoArchiveService] 已自动归档 ${archived} 个超过 ${inactiveDays} 天无新消息的微信群${orphanNote}`)
            }
            if (unarchived > 0) {
                console.info(`[TelegramAutoArchiveService] 检测到 ${unarchived} 个已归档微信群近 ${inactiveDays} 天恢复活跃，已自动移出归档`)
            }
            if (adoptedArchived > 0) {
                console.info(`[TelegramAutoArchiveService] 已纳管 ${adoptedArchived} 个历史归档绑定群，后续有新消息时将自动移出归档`)
            }
            return {
                status: 'done',
                scanned: dialogs.length,
                archived,
                ...(archivedOrphans > 0 ? {archivedOrphans} : {}),
                ...(unarchived > 0 ? {unarchived} : {}),
                ...(adoptedArchived > 0 ? {adoptedArchived} : {}),
            }
        } catch (error) {
            const waitSec = parseTelegramFloodWaitSeconds(error) || parseFloodWaitSeconds(error)
            if (waitSec) {
                this.blockedUntil = nowMs + (waitSec + 5) * 1000
                console.warn(`[TelegramAutoArchiveService] 触发 FloodWait(${waitSec}s)，暂停自动归档`)
            } else {
                console.warn('[TelegramAutoArchiveService] 自动归档检查失败，将等待下个周期重试:', (error as Error)?.message || error)
            }
            return {status: 'unavailable', scanned: 0, archived: 0}
        } finally {
            this.running = false
        }
    }
}
