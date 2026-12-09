import {Api, TelegramClient as GramClient} from 'telegram'
import {config} from '../config'
import {BindGroupService} from './BindGroupService'
import {ConfigurationService} from './ConfigurationService'
import {isBasicGroupChatId, parseTelegramFloodWaitSeconds, TelegramOrphanGroupService} from './TelegramOrphanGroupService'

export const DEFAULT_AUTO_ARCHIVE_DAYS = 7
const SECONDS_PER_DAY = 86400
const INITIAL_DELAY_MS = 2 * 60 * 1000
const SWEEP_INTERVAL_MS = 6 * 60 * 60 * 1000
const ARCHIVE_BATCH_SIZE = 20
const MAX_ARCHIVE_PER_SWEEP = 100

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
    getManagedForumIds: () => Promise<Set<number>>
    listActiveDialogs: () => Promise<DialogActivitySnapshot[]>
    archivePeers: (peers: Api.TypeInputPeer[]) => Promise<void>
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

    constructor(private readonly deps: AutoArchiveDeps) {}

    static forClient(client: GramClient): TelegramAutoArchiveService {
        let instance = TelegramAutoArchiveService.instances.get(client)
        if (!instance) {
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
                getManagedForumIds: async () => BindGroupService.getInstance().getManagedForumChatIds(),
                listActiveDialogs: async () => {
                    const rawDialogs = await client.getDialogs({archived: false})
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
                },
                archivePeers: async peers => {
                    await client.invoke(new Api.folders.EditPeerFolders({
                        folderPeers: peers.map(peer => new Api.InputFolderPeer({peer, folderId: 1})),
                    }))
                },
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
            }
            if (archived > 0) {
                const orphanNote = archivedOrphans > 0 ? `（含 ${archivedOrphans} 个未绑定双人孤儿群）` : ''
                console.info(`[TelegramAutoArchiveService] 已自动归档 ${archived} 个超过 ${inactiveDays} 天无新消息的微信群${orphanNote}`)
            }
            return archivedOrphans > 0
                ? {status: 'done', scanned: dialogs.length, archived, archivedOrphans}
                : {status: 'done', scanned: dialogs.length, archived}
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
