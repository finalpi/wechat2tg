import type {DataSource} from 'typeorm'
import {AppDataSource} from '../data-sourse'
import {Blacklist} from '../entity/Blacklist'
import {BindGroup} from '../entity/BindGroup'
import {ChatTopic} from '../entity/ChatTopic'
import {OfficialAccountTopic} from '../entity/OfficialAccountTopic'

export type BlacklistFilter = 'all' | 'room' | 'contact' | 'official'
export type BlacklistSource = 'manual' | 'group'

export interface MutedBindingSummary {
    wxId: string
    name: string
    type: number
}

export interface BlacklistStorage {
    listAll(): Promise<Blacklist[]>
    getById(id: number): Promise<Blacklist | undefined>
    getByWxId(wxId: string): Promise<Blacklist | undefined>
    save(entry: Blacklist): Promise<Blacklist>
    deleteByWxId(wxId: string): Promise<boolean>
    listMutedBindings(): Promise<MutedBindingSummary[]>
    setBindingsReceive(wxId: string, isReceive: boolean): Promise<number>
}

export interface BlacklistAddInput {
    wxId: string
    name?: string
    type?: number
    note?: string
    source?: BlacklistSource
    syncBindings?: boolean
}

export interface BlacklistUpdateInput {
    name?: string
    note?: string
    type?: number
}

export interface BlacklistListOptions {
    filter?: BlacklistFilter
    query?: string
    page?: number
    pageSize?: number
    syncMuted?: boolean
}

export interface BlacklistCounts {
    total: number
    rooms: number
    contacts: number
    officials: number
}

export interface BlacklistListResult {
    items: Blacklist[]
    filteredTotal: number
    counts: BlacklistCounts
    page: number
    totalPages: number
    filter: BlacklistFilter
    query: string
}

export function inferBlacklistType(
    wxId: string,
    explicitType?: number,
    options: {official?: boolean; forumCategory?: string} = {},
): number {
    const trimmed = String(wxId || '').trim()
    if (trimmed.endsWith('@chatroom') || explicitType === 1) return 1
    if (
        explicitType === 2 ||
        options.official === true ||
        options.forumCategory === 'official' ||
        trimmed.startsWith('gh_') ||
        trimmed === 'app' ||
        trimmed.includes('@app')
    ) {
        return 2
    }
    return 0
}

export function isLikelyRawWxId(raw: string): boolean {
    const s = String(raw || '').trim()
    if (!s || /\s/.test(s) || s.length > 96) return false
    if (s.endsWith('@chatroom') || s.endsWith('@openim') || s.includes('@app')) return true
    if (s.startsWith('wxid_') || s.startsWith('gh_') || s === 'app') return true
    return false
}

export class TypeOrmBlacklistStorage implements BlacklistStorage {
    constructor(private readonly getDataSource: () => DataSource = () => AppDataSource) {}

    private ds(): DataSource | undefined {
        const source = this.getDataSource()
        return source?.isInitialized ? source : undefined
    }

    async listAll(): Promise<Blacklist[]> {
        const source = this.ds()
        if (!source) return []
        return source.getRepository(Blacklist).find({order: {updatedAt: 'DESC', id: 'DESC'}})
    }

    async getById(id: number): Promise<Blacklist | undefined> {
        const source = this.ds()
        if (!source || !Number.isSafeInteger(id) || id <= 0) return undefined
        return (await source.getRepository(Blacklist).findOneBy({id})) ?? undefined
    }

    async getByWxId(wxId: string): Promise<Blacklist | undefined> {
        const source = this.ds()
        if (!source || !wxId) return undefined
        return (await source.getRepository(Blacklist).findOneBy({wxId})) ?? undefined
    }

    async save(entry: Blacklist): Promise<Blacklist> {
        const source = this.ds()
        if (!source) return entry
        return source.getRepository(Blacklist).save(entry)
    }

    async deleteByWxId(wxId: string): Promise<boolean> {
        const source = this.ds()
        if (!source || !wxId) return false
        const res = await source.getRepository(Blacklist).delete({wxId})
        return Boolean(res.affected && res.affected > 0)
    }

    async listMutedBindings(): Promise<MutedBindingSummary[]> {
        const source = this.ds()
        if (!source) return []
        const byWxId = new Map<string, MutedBindingSummary>()

        try {
            const legacyMuted = await source.getRepository(BindGroup).findBy({isReceive: false})
            for (const item of legacyMuted) {
                if (!item?.wxId) continue
                byWxId.set(item.wxId, {
                    wxId: item.wxId,
                    name: String(item.alias || item.name || item.wxId).trim(),
                    type: inferBlacklistType(item.wxId, item.type),
                })
            }
        } catch { /* ignore if table unavailable */ }

        try {
            const topicMuted = await source.getRepository(ChatTopic).findBy({isReceive: false})
            for (const item of topicMuted) {
                if (!item?.wxId) continue
                byWxId.set(item.wxId, {
                    wxId: item.wxId,
                    name: String(item.alias || item.name || item.wxId).trim(),
                    type: inferBlacklistType(item.wxId, item.type, {forumCategory: item.category}),
                })
            }
        } catch { /* ignore if table unavailable */ }

        try {
            const officialMuted = await source.getRepository(OfficialAccountTopic).findBy({isReceive: false})
            for (const item of officialMuted) {
                if (!item?.wxId) continue
                byWxId.set(item.wxId, {
                    wxId: item.wxId,
                    name: String(item.name || item.wxId).trim(),
                    type: 2,
                })
            }
        } catch { /* ignore if table unavailable */ }

        return [...byWxId.values()]
    }

    async setBindingsReceive(wxId: string, isReceive: boolean): Promise<number> {
        const source = this.ds()
        if (!source || !wxId) return 0
        let affected = 0
        try {
            const r1 = await source.getRepository(BindGroup).update({wxId}, {isReceive})
            affected += r1.affected || 0
        } catch { /* ignore */ }
        try {
            const r2 = await source.getRepository(ChatTopic).update({wxId}, {isReceive})
            affected += r2.affected || 0
        } catch { /* ignore */ }
        try {
            const r3 = await source.getRepository(OfficialAccountTopic).update({wxId}, {isReceive})
            affected += r3.affected || 0
        } catch { /* ignore */ }
        return affected
    }
}

export class BlacklistService {
    private static instance?: BlacklistService
    private blockedCache?: Set<string>
    private initialMutedSynced = false

    static getInstance(): BlacklistService {
        if (!BlacklistService.instance) {
            BlacklistService.instance = new BlacklistService(new TypeOrmBlacklistStorage())
        }
        return BlacklistService.instance
    }

    constructor(
        private readonly storage: BlacklistStorage,
        private readonly nowMs: () => number = () => Date.now(),
    ) {}

    invalidateCache(): void {
        this.blockedCache = undefined
    }

    private async ensureCache(): Promise<Set<string>> {
        if (this.blockedCache) return this.blockedCache
        if (!this.initialMutedSynced) {
            this.initialMutedSynced = true
            await this.syncFromMutedBindingsInternal(false).catch(() => undefined)
        }
        const rows = await this.storage.listAll()
        this.blockedCache = new Set(rows.map(r => r.wxId).filter(Boolean))
        return this.blockedCache
    }

    async isBlocked(wxId: string): Promise<boolean> {
        const trimmed = String(wxId || '').trim()
        if (!trimmed) return false
        const cache = await this.ensureCache()
        return cache.has(trimmed)
    }

    async getById(id: number): Promise<Blacklist | undefined> {
        return this.storage.getById(id)
    }

    async getByWxId(wxId: string): Promise<Blacklist | undefined> {
        const trimmed = String(wxId || '').trim()
        if (!trimmed) return undefined
        return this.storage.getByWxId(trimmed)
    }

    async syncFromMutedBindings(): Promise<number> {
        return this.syncFromMutedBindingsInternal(true)
    }

    private async syncFromMutedBindingsInternal(updateCache: boolean): Promise<number> {
        const muted = await this.storage.listMutedBindings()
        if (muted.length === 0) return 0
        const existingRows = await this.storage.listAll()
        const existingMap = new Map(existingRows.map(r => [r.wxId, r]))
        let added = 0
        const now = this.nowMs()
        for (const item of muted) {
            const cur = existingMap.get(item.wxId)
            if (!cur) {
                const entity = Object.assign(new Blacklist(), {
                    wxId: item.wxId,
                    name: item.name || item.wxId,
                    type: item.type,
                    note: '',
                    source: 'group',
                    createdAt: now,
                    updatedAt: now,
                })
                await this.storage.save(entity)
                if (updateCache && this.blockedCache) this.blockedCache.add(item.wxId)
                added++
            } else if ((!cur.name || cur.name === cur.wxId) && item.name && item.name !== item.wxId) {
                cur.name = item.name
                cur.updatedAt = now
                await this.storage.save(cur)
            }
        }
        return added
    }

    async addOrUpdate(input: BlacklistAddInput): Promise<{entry: Blacklist; created: boolean; syncedBindings: number}> {
        const wxId = String(input.wxId || '').trim()
        if (!wxId) throw new Error('wxId is required')
        const now = this.nowMs()
        const existing = await this.storage.getByWxId(wxId)
        const name = String(input.name ?? '').trim()
        const note = input.note !== undefined ? String(input.note).trim() : undefined
        const resolvedType = inferBlacklistType(wxId, input.type ?? existing?.type)

        let entry: Blacklist
        let created = false
        if (existing) {
            if (name) existing.name = name
            else if (!existing.name) existing.name = wxId
            existing.type = resolvedType
            if (note !== undefined) existing.note = note
            if (input.source && !existing.source) existing.source = input.source
            existing.updatedAt = now
            entry = await this.storage.save(existing)
        } else {
            created = true
            entry = await this.storage.save(Object.assign(new Blacklist(), {
                wxId,
                name: name || wxId,
                type: resolvedType,
                note: note ?? '',
                source: input.source || 'manual',
                createdAt: now,
                updatedAt: now,
            }))
        }

        const syncedBindings = input.syncBindings === false
            ? 0
            : await this.storage.setBindingsReceive(wxId, false)

        if (this.blockedCache) this.blockedCache.add(wxId)
        return {entry, created, syncedBindings}
    }

    async updateEntry(idOrWxId: number | string, updates: BlacklistUpdateInput): Promise<Blacklist | undefined> {
        const existing = typeof idOrWxId === 'number'
            ? await this.storage.getById(idOrWxId)
            : await this.storage.getByWxId(String(idOrWxId || '').trim())
        if (!existing) return undefined
        if (updates.name !== undefined) {
            const trimmedName = String(updates.name).trim()
            if (trimmedName) existing.name = trimmedName
        }
        if (updates.note !== undefined) {
            existing.note = String(updates.note).trim()
        }
        if (updates.type !== undefined && [0, 1, 2].includes(updates.type)) {
            existing.type = updates.type
        }
        existing.updatedAt = this.nowMs()
        return this.storage.save(existing)
    }

    async remove(
        idOrWxId: number | string,
        options: {syncBindings?: boolean} = {},
    ): Promise<{removed: boolean; entry?: Blacklist; syncedBindings: number}> {
        const existing = typeof idOrWxId === 'number'
            ? await this.storage.getById(idOrWxId)
            : await this.storage.getByWxId(String(idOrWxId || '').trim())
        const wxId = existing?.wxId || (typeof idOrWxId === 'string' ? String(idOrWxId).trim() : '')
        if (!wxId) return {removed: false, syncedBindings: 0}

        const deleted = existing ? await this.storage.deleteByWxId(wxId) : false
        const syncedBindings = options.syncBindings === false
            ? 0
            : await this.storage.setBindingsReceive(wxId, true)
        if (this.blockedCache) this.blockedCache.delete(wxId)
        return {removed: deleted, entry: existing, syncedBindings}
    }

    async syncReceiveState(binding: {
        wxId: string
        name?: string
        alias?: string
        type?: number
        isReceive: boolean
        forumCategory?: string
        official?: boolean
    }): Promise<void> {
        const wxId = String(binding?.wxId || '').trim()
        if (!wxId) return
        if (!binding.isReceive) {
            const displayName = String(binding.alias || binding.name || wxId).trim()
            const type = inferBlacklistType(wxId, binding.type, {
                official: binding.official,
                forumCategory: binding.forumCategory,
            })
            await this.addOrUpdate({
                wxId,
                name: displayName,
                type,
                source: 'group',
                syncBindings: true,
            })
        } else {
            await this.remove(wxId, {syncBindings: true})
        }
    }

    async list(options: BlacklistListOptions = {}): Promise<BlacklistListResult> {
        if (options.syncMuted !== false) {
            await this.syncFromMutedBindings()
        }
        const all = await this.storage.listAll()
        if (this.blockedCache) {
            this.blockedCache = new Set(all.map(r => r.wxId).filter(Boolean))
        }
        const counts: BlacklistCounts = {
            total: all.length,
            rooms: all.filter(r => r.type === 1).length,
            contacts: all.filter(r => r.type === 0).length,
            officials: all.filter(r => r.type === 2).length,
        }

        const filter: BlacklistFilter = options.filter && ['all', 'room', 'contact', 'official'].includes(options.filter)
            ? options.filter
            : 'all'
        const query = String(options.query || '').trim()
        const qLower = query.toLowerCase()

        const filtered = all.filter(item => {
            if (filter === 'room' && item.type !== 1) return false
            if (filter === 'contact' && item.type !== 0) return false
            if (filter === 'official' && item.type !== 2) return false
            if (qLower) {
                const hay = `${item.name || ''} ${item.wxId || ''} ${item.note || ''}`.toLowerCase()
                if (!hay.includes(qLower)) return false
            }
            return true
        })

        const pageSize = Math.max(1, Math.min(20, Number(options.pageSize || 6)))
        const totalPages = Math.max(1, Math.ceil(filtered.length / pageSize))
        const page = Math.max(1, Math.min(totalPages, Number(options.page || 1)))
        const start = (page - 1) * pageSize
        const items = filtered.slice(start, start + pageSize)

        return {
            items,
            filteredTotal: filtered.length,
            counts,
            page,
            totalPages,
            filter,
            query,
        }
    }
}
