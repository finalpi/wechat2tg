import bigInt from 'big-integer'
import {Api, TelegramClient as GramClient} from 'telegram'
import {BindGroupService} from './BindGroupService'
import {ConfigurationService} from './ConfigurationService'

const ARCHIVE_BATCH_SIZE = 20
const MAX_SCAN_RPC = 100
const DELETE_PACE_MS = 300

export interface OrphanDialogSnapshot {
    chatId: number
    title: string
    date: number
    archived: boolean
    pinned: boolean
    isBasicChat: boolean
    participantsCount?: number
    inputEntity?: Api.TypeInputPeer
}

export interface OrphanGroupCandidate {
    chatId: number
    title: string
    date: number
    archived: boolean
    pinned: boolean
    isOwnerCreator: boolean
    inputEntity?: Api.TypeInputPeer
}

export interface OrphanParticipantRecord {
    userId: string
    isCreator: boolean
}

export interface OrphanCleanupResult {
    deleted: number[]
    skipped: Array<{chatId: number; reason: string}>
    failed: Array<{chatId: number; error: string}>
    floodWaitSeconds?: number
}

export interface OrphanArchiveResult {
    archived: number[]
    skipped: Array<{chatId: number; reason: string}>
    floodWaitSeconds?: number
}

export interface OrphanGroupDeps {
    getOwnerAndBotIds: () => Promise<{ownerId?: number; botId?: number}>
    getBoundChatIds: () => Promise<Set<number>>
    getManagedForumIds: () => Promise<Set<number>>
    listDialogs: (archived: boolean) => Promise<OrphanDialogSnapshot[]>
    getChatParticipants: (chatId: number) => Promise<OrphanParticipantRecord[] | null>
    deleteBasicChat: (chatId: number) => Promise<void>
    archivePeers: (peers: Api.TypeInputPeer[]) => Promise<void>
    sleepMs?: (ms: number) => Promise<void>
}

export function parseTelegramFloodWaitSeconds(error: unknown): number | undefined {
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

export function isBasicGroupChatId(chatId: number): boolean {
    if (!Number.isSafeInteger(chatId) || chatId >= 0) return false
    return !String(chatId).startsWith('-100')
}

export function normalizeUserId(raw: unknown): string | undefined {
    if (raw === undefined || raw === null) return undefined
    const text = String(raw).trim()
    if (!/^[1-9]\d*$/.test(text)) return undefined
    return text
}

/**
 * Pure strict membership verifier:
 * A group is eligible ONLY when it has strictly 2 participants and those 2 IDs
 * match `{ownerId, botId}` exactly. When `requireOwnerCreator` is true (required
 * before deleting any chat), the owner must also be the group creator.
 */
export function isTwoMemberOwnerBotParticipants(
    participants: readonly OrphanParticipantRecord[] | null | undefined,
    ownerId: number | undefined,
    botId: number | undefined,
    options?: {requireOwnerCreator?: boolean},
): boolean {
    const owner = normalizeUserId(ownerId)
    const bot = normalizeUserId(botId)
    if (!owner || !bot || owner === bot) return false
    if (!Array.isArray(participants) || participants.length !== 2) return false
    const seen = new Set<string>()
    let ownerIsCreator = false
    for (const p of participants) {
        const id = normalizeUserId(p?.userId)
        if (!id) return false
        seen.add(id)
        if (id === owner && p?.isCreator) ownerIsCreator = true
    }
    if (seen.size !== 2 || !seen.has(owner) || !seen.has(bot)) return false
    if (options?.requireOwnerCreator && !ownerIsCreator) return false
    return true
}

/**
 * Fast pre-filter before issuing `messages.GetFullChat`.
 * Rejects positive IDs, supergroups/channels (`-100...`), non-basic entities,
 * currently bound groups, managed forums, and groups whose known participant
 * count is not 2.
 */
export function isPotentialOrphanBasicGroupDialog(
    dialog: OrphanDialogSnapshot,
    boundChatIds: ReadonlySet<number>,
    managedForumIds: ReadonlySet<number>,
    ownerId: number | undefined,
    botId: number | undefined,
): boolean {
    if (!isBasicGroupChatId(dialog.chatId)) return false
    if (!dialog.isBasicChat) return false
    if (boundChatIds.has(dialog.chatId)) return false
    if (managedForumIds.has(dialog.chatId)) return false
    if (ownerId && dialog.chatId === ownerId) return false
    if (botId && dialog.chatId === botId) return false
    if (typeof dialog.participantsCount === 'number' && dialog.participantsCount !== 2) return false
    return true
}

export function extractBasicDialogSnapshot(rawDialog: any): OrphanDialogSnapshot | undefined {
    const rawId = rawDialog?.id !== undefined && rawDialog?.id !== null ? Number(rawDialog.id.toString()) : NaN
    if (!Number.isSafeInteger(rawId)) return undefined
    const entity = rawDialog?.entity
    const isBasicChat = Boolean(
        entity
        && entity.className === 'Chat'
        && !entity.deactivated
        && !entity.left
        && !entity.kicked
        && !entity.migratedTo,
    )
    const rawDate = Number(rawDialog?.date ?? rawDialog?.message?.date ?? 0)
    const folderId = typeof rawDialog?.folderId === 'number' ? rawDialog.folderId : undefined
    const participantsCount = typeof entity?.participantsCount === 'number' ? entity.participantsCount : undefined
    return {
        chatId: rawId,
        title: String(rawDialog?.title || entity?.title || '').trim() || String(rawId),
        date: Number.isFinite(rawDate) ? rawDate : 0,
        archived: Boolean(rawDialog?.archived) || folderId === 1,
        pinned: Boolean(rawDialog?.pinned),
        isBasicChat,
        participantsCount,
        inputEntity: rawDialog?.inputEntity,
    }
}

export function extractFullChatParticipants(chatFullResult: any): OrphanParticipantRecord[] | null {
    const fullChat = chatFullResult?.fullChat
    const container = fullChat?.participants
    if (!container || container.className !== 'ChatParticipants' || !Array.isArray(container.participants)) {
        return null
    }
    const result: OrphanParticipantRecord[] = []
    for (const p of container.participants) {
        const userId = normalizeUserId(p?.userId?.toString?.() ?? p?.userId)
        if (!userId) return null
        result.push({
            userId,
            isCreator: p?.className === 'ChatParticipantCreator' || p instanceof Api.ChatParticipantCreator,
        })
    }
    return result
}

export class TelegramOrphanGroupService {
    private static readonly instances = new WeakMap<GramClient, TelegramOrphanGroupService>()

    constructor(private readonly deps: OrphanGroupDeps) {}

    static forClient(client: GramClient): TelegramOrphanGroupService {
        let instance = TelegramOrphanGroupService.instances.get(client)
        if (!instance) {
            instance = new TelegramOrphanGroupService({
                getOwnerAndBotIds: async () => {
                    const cfg = await ConfigurationService.getInstance().getConfig()
                    const ownerId = Number(cfg?.chatId)
                    const botId = Number(cfg?.botId)
                    return {
                        ownerId: Number.isSafeInteger(ownerId) && ownerId > 0 ? ownerId : undefined,
                        botId: Number.isSafeInteger(botId) && botId > 0 ? botId : undefined,
                    }
                },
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
                listDialogs: async archived => {
                    const rawDialogs = await client.getDialogs({archived})
                    const snapshots: OrphanDialogSnapshot[] = []
                    for (const d of rawDialogs) {
                        const snap = extractBasicDialogSnapshot(d)
                        if (snap) snapshots.push(snap)
                    }
                    return snapshots
                },
                getChatParticipants: async chatId => {
                    if (!isBasicGroupChatId(chatId)) return null
                    const res = await client.invoke(new Api.messages.GetFullChat({
                        chatId: bigInt(Math.abs(chatId)),
                    }))
                    return extractFullChatParticipants(res)
                },
                deleteBasicChat: async chatId => {
                    if (!isBasicGroupChatId(chatId)) {
                        throw new Error(`Refusing to delete non-basic chat: ${chatId}`)
                    }
                    await client.invoke(new Api.messages.DeleteChat({
                        chatId: bigInt(Math.abs(chatId)),
                    }))
                },
                archivePeers: async peers => {
                    await client.invoke(new Api.folders.EditPeerFolders({
                        folderPeers: peers.map(peer => new Api.InputFolderPeer({peer, folderId: 1})),
                    }))
                },
            })
            TelegramOrphanGroupService.instances.set(client, instance)
        }
        return instance
    }

    /**
     * Live check for a single chatId: confirms it is an unbound basic group
     * containing strictly 2 participants (`{ownerId, botId}`). Fails closed.
     */
    async isVerifiedOrphanGroup(chatId: number, options?: {requireOwnerCreator?: boolean}): Promise<boolean> {
        if (!isBasicGroupChatId(chatId)) return false
        const [{ownerId, botId}, boundChatIds, managedForumIds] = await Promise.all([
            this.deps.getOwnerAndBotIds(),
            this.deps.getBoundChatIds(),
            this.deps.getManagedForumIds(),
        ])
        if (!ownerId || !botId || ownerId === botId) return false
        if (boundChatIds.has(chatId) || managedForumIds.has(chatId)) return false
        try {
            const participants = await this.deps.getChatParticipants(chatId)
            return isTwoMemberOwnerBotParticipants(participants, ownerId, botId, options)
        } catch (error) {
            if (parseTelegramFloodWaitSeconds(error)) throw error
            return false
        }
    }

    async scanOrphans(options?: {includeArchived?: boolean; maxRpc?: number}): Promise<{
        orphans: OrphanGroupCandidate[]
        truncated: boolean
        floodWaitSeconds?: number
    }> {
        const includeArchived = options?.includeArchived ?? true
        const maxRpc = Math.max(1, options?.maxRpc ?? MAX_SCAN_RPC)
        const [{ownerId, botId}, boundChatIds, managedForumIds] = await Promise.all([
            this.deps.getOwnerAndBotIds(),
            this.deps.getBoundChatIds(),
            this.deps.getManagedForumIds(),
        ])
        if (!ownerId || !botId || ownerId === botId) {
            return {orphans: [], truncated: false}
        }

        const activeDialogs = await this.deps.listDialogs(false)
        const archivedDialogs = includeArchived ? await this.deps.listDialogs(true) : []
        const byChatId = new Map<number, OrphanDialogSnapshot>()
        for (const d of [...activeDialogs, ...archivedDialogs]) {
            if (!byChatId.has(d.chatId)) byChatId.set(d.chatId, d)
        }

        const potentials = [...byChatId.values()].filter(d =>
            isPotentialOrphanBasicGroupDialog(d, boundChatIds, managedForumIds, ownerId, botId),
        )
        potentials.sort((a, b) => a.date - b.date)

        const orphans: OrphanGroupCandidate[] = []
        let rpcCount = 0
        let truncated = false
        for (const dialog of potentials) {
            if (rpcCount >= maxRpc) {
                truncated = true
                break
            }
            rpcCount++
            try {
                const participants = await this.deps.getChatParticipants(dialog.chatId)
                if (!isTwoMemberOwnerBotParticipants(participants, ownerId, botId)) continue
                const isOwnerCreator = isTwoMemberOwnerBotParticipants(participants, ownerId, botId, {requireOwnerCreator: true})
                orphans.push({
                    chatId: dialog.chatId,
                    title: dialog.title,
                    date: dialog.date,
                    archived: dialog.archived,
                    pinned: dialog.pinned,
                    isOwnerCreator,
                    inputEntity: dialog.inputEntity,
                })
            } catch (error) {
                const waitSec = parseTelegramFloodWaitSeconds(error)
                if (waitSec) {
                    return {orphans, truncated: true, floodWaitSeconds: waitSec}
                }
                // Fail closed on unreadable/forbidden chats.
            }
        }
        return {orphans, truncated}
    }

    async archiveOrphans(candidates: readonly Pick<OrphanGroupCandidate, 'chatId' | 'inputEntity'>[]): Promise<OrphanArchiveResult> {
        const [{ownerId, botId}, boundChatIds, managedForumIds] = await Promise.all([
            this.deps.getOwnerAndBotIds(),
            this.deps.getBoundChatIds(),
            this.deps.getManagedForumIds(),
        ])
        const skipped: Array<{chatId: number; reason: string}> = []
        const verified: Array<{chatId: number; inputEntity: Api.TypeInputPeer}> = []

        if (!ownerId || !botId || ownerId === botId) {
            return {archived: [], skipped: candidates.map(c => ({chatId: c.chatId, reason: 'missing_owner_or_bot_id'}))}
        }

        for (const item of candidates) {
            const {chatId, inputEntity} = item
            if (!isBasicGroupChatId(chatId)) {
                skipped.push({chatId, reason: 'not_basic_group'})
                continue
            }
            if (boundChatIds.has(chatId) || managedForumIds.has(chatId)) {
                skipped.push({chatId, reason: 'currently_bound'})
                continue
            }
            if (!inputEntity) {
                skipped.push({chatId, reason: 'missing_peer'})
                continue
            }
            try {
                const participants = await this.deps.getChatParticipants(chatId)
                if (!isTwoMemberOwnerBotParticipants(participants, ownerId, botId)) {
                    skipped.push({chatId, reason: 'members_mismatch'})
                    continue
                }
                verified.push({chatId, inputEntity})
            } catch (error) {
                const waitSec = parseTelegramFloodWaitSeconds(error)
                if (waitSec) {
                    return {archived: [], skipped, floodWaitSeconds: waitSec}
                }
                skipped.push({chatId, reason: 'verify_failed'})
            }
        }

        const archived: number[] = []
        for (let i = 0; i < verified.length; i += ARCHIVE_BATCH_SIZE) {
            const batch = verified.slice(i, i + ARCHIVE_BATCH_SIZE)
            try {
                await this.deps.archivePeers(batch.map(b => b.inputEntity))
                archived.push(...batch.map(b => b.chatId))
            } catch (error) {
                const waitSec = parseTelegramFloodWaitSeconds(error)
                if (waitSec) {
                    return {archived, skipped, floodWaitSeconds: waitSec}
                }
                for (const b of batch) skipped.push({chatId: b.chatId, reason: 'archive_failed'})
            }
        }
        return {archived, skipped}
    }

    /**
     * Permanently deletes ONLY basic groups that pass a fresh live verification
     * immediately before deletion: unbound + not managed forum + strictly 2 members
     * (`{ownerId, botId}`) + owner is creator.
     */
    async deleteOrphans(chatIds: readonly number[]): Promise<OrphanCleanupResult> {
        const [{ownerId, botId}, boundChatIds, managedForumIds] = await Promise.all([
            this.deps.getOwnerAndBotIds(),
            this.deps.getBoundChatIds(),
            this.deps.getManagedForumIds(),
        ])
        const uniqueIds = [...new Set(chatIds)]
        const deleted: number[] = []
        const skipped: Array<{chatId: number; reason: string}> = []
        const failed: Array<{chatId: number; error: string}> = []
        const sleep = this.deps.sleepMs ?? (ms => new Promise<void>(resolve => setTimeout(resolve, ms)))

        if (!ownerId || !botId || ownerId === botId) {
            return {
                deleted,
                skipped: uniqueIds.map(chatId => ({chatId, reason: 'missing_owner_or_bot_id'})),
                failed,
            }
        }

        for (const chatId of uniqueIds) {
            if (!isBasicGroupChatId(chatId)) {
                skipped.push({chatId, reason: 'not_basic_group'})
                continue
            }
            if (boundChatIds.has(chatId) || managedForumIds.has(chatId)) {
                skipped.push({chatId, reason: 'currently_bound'})
                continue
            }
            let participants: OrphanParticipantRecord[] | null
            try {
                participants = await this.deps.getChatParticipants(chatId)
            } catch (error) {
                const waitSec = parseTelegramFloodWaitSeconds(error)
                if (waitSec) {
                    return {deleted, skipped, failed, floodWaitSeconds: waitSec}
                }
                skipped.push({chatId, reason: 'verify_failed'})
                continue
            }
            if (!isTwoMemberOwnerBotParticipants(participants, ownerId, botId, {requireOwnerCreator: true})) {
                skipped.push({chatId, reason: 'members_or_creator_mismatch'})
                continue
            }
            try {
                await this.deps.deleteBasicChat(chatId)
                deleted.push(chatId)
            } catch (error) {
                const waitSec = parseTelegramFloodWaitSeconds(error)
                if (waitSec) {
                    return {deleted, skipped, failed, floodWaitSeconds: waitSec}
                }
                failed.push({chatId, error: String((error as Error)?.message || error || 'delete_failed')})
            }
            if (DELETE_PACE_MS > 0 && uniqueIds.length > 1) {
                await sleep(DELETE_PACE_MS)
            }
        }

        return {deleted, skipped, failed}
    }
}
