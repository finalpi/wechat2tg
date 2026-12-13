import {randomBytes} from 'node:crypto'
import type {Context} from 'telegraf'
import {FormatUtils} from '../util/FormatUtils'
import {deliverRichCard, dismissRichCard, extractCardMessageRef, type CardMessageRef} from '../util/TelegramRichCard'
import {
    BlacklistService,
    inferBlacklistType,
    isLikelyRawWxId,
    type BlacklistFilter,
} from './BlacklistService'
import type {Blacklist} from '../entity/Blacklist'

const SESSION_TTL_MS = 10 * 60 * 1000
const INPUT_TTL_MS = 5 * 60 * 1000
const PAGE_SIZE = 6

export interface BlacklistCandidate {
    wxId: string
    name: string
    type: number
    boundLabel?: string
}

export interface CurrentBindingInfo {
    wxId: string
    name?: string
    alias?: string
    type?: number
    isReceive: boolean
    threadId?: number
    forumCategory?: string
}

export interface BlacklistCommandHost {
    getOwnerId: () => Promise<number | undefined>
    getService: () => BlacklistService
    resolveCurrentBinding: (chatId: number, threadId?: number) => Promise<CurrentBindingInfo | undefined>
    getBindingStatus: (wxId: string) => Promise<'topic' | 'group' | 'none'>
    searchDirectoryCandidates: (query: string, category?: BlacklistFilter) => Promise<BlacklistCandidate[]>
    nowMs?: () => number
}

type InlineButton = {text: string; callback_data: string; style?: 'primary' | 'success' | 'danger'}

interface ViewState {
    filter: BlacklistFilter
    page: number
    query: string
    updatedAt: number
}

interface CandidateSession {
    ownerId: number
    createdAt: number
    title: string
    query: string
    category: BlacklistFilter
    candidates: BlacklistCandidate[]
    note?: string
}

interface PendingInput {
    kind: 'add' | 'search' | 'note' | 'name'
    chatId: number
    threadId?: number
    userId: number
    entryId?: number
    cardRef?: CardMessageRef
    expiresAt: number
}

function typeTag(type: number): string {
    if (type === 1) return '[群]'
    if (type === 2) return '[公]'
    return '[友]'
}

function typeLabel(type: number): string {
    if (type === 1) return '微信群'
    if (type === 2) return '公众号'
    return '好友'
}

function truncateText(text: string, max = 26): string {
    const clean = String(text || '').replace(/\s+/g, ' ').trim()
    if (clean.length <= max) return clean
    return `${clean.slice(0, Math.max(1, max - 1))}…`
}

function formatDateTime(epochMs: number): string {
    if (!Number.isFinite(epochMs) || epochMs <= 0) return '未知'
    const d = new Date(epochMs)
    const y = d.getFullYear()
    const m = String(d.getMonth() + 1).padStart(2, '0')
    const day = String(d.getDate()).padStart(2, '0')
    const hh = String(d.getHours()).padStart(2, '0')
    const mm = String(d.getMinutes()).padStart(2, '0')
    return `${y}-${m}-${day} ${hh}:${mm}`
}

function bindingStatusLabel(status: 'topic' | 'group' | 'none'): string {
    if (status === 'topic') return '已绑定话题（同步屏蔽）'
    if (status === 'group') return '已绑定独立群（同步屏蔽）'
    return '未建群（已拦截自动建群）'
}

function currentThreadId(ctx: Context): number | undefined {
    const msg = (ctx.callbackQuery?.message ?? ctx.message) as {message_thread_id?: number; is_topic_message?: boolean} | undefined
    const id = Number(msg?.message_thread_id || 0)
    return Number.isSafeInteger(id) && id > 1 ? id : undefined
}

export class TelegramBlacklistCommandHandler {
    private readonly viewStates = new Map<string, ViewState>()
    private readonly candidateSessions = new Map<string, CandidateSession>()
    private readonly pendingInputs = new Map<string, PendingInput>()

    constructor(private readonly host: BlacklistCommandHost) {}

    private now(): number {
        return this.host.nowMs ? this.host.nowMs() : Date.now()
    }

    private viewKey(chatId: number, threadId?: number): string {
        return `${chatId}:${threadId || 0}`
    }

    private inputKey(chatId: number, threadId: number | undefined, userId: number): string {
        return `${chatId}:${threadId || 0}:${userId}`
    }

    private getViewState(chatId: number, threadId?: number): ViewState {
        const key = this.viewKey(chatId, threadId)
        const existing = this.viewStates.get(key)
        if (existing) {
            existing.updatedAt = this.now()
            return existing
        }
        const fresh: ViewState = {filter: 'all', page: 1, query: '', updatedAt: this.now()}
        this.viewStates.set(key, fresh)
        return fresh
    }

    private pruneState(): void {
        const now = this.now()
        for (const [k, s] of this.candidateSessions) {
            if (now - s.createdAt > SESSION_TTL_MS) this.candidateSessions.delete(k)
        }
        for (const [k, p] of this.pendingInputs) {
            if (p.expiresAt <= now) this.pendingInputs.delete(k)
        }
        if (this.viewStates.size > 100) {
            for (const [k, v] of this.viewStates) {
                if (now - v.updatedAt > SESSION_TTL_MS * 6) this.viewStates.delete(k)
            }
        }
    }

    private async checkAuthorized(ctx: Context): Promise<{ok: boolean; ownerId?: number; isPrivate: boolean}> {
        const ownerId = await this.host.getOwnerId()
        const chatType = ctx.chat?.type
        const isPrivate = chatType === 'private'
        const fromId = Number(ctx.from?.id || 0)
        const chatId = Number(ctx.chat?.id || 0)
        if (ownerId && fromId && fromId !== ownerId) {
            return {ok: false, ownerId, isPrivate}
        }
        if (isPrivate && ownerId && chatId !== ownerId) {
            return {ok: false, ownerId, isPrivate}
        }
        return {ok: true, ownerId: ownerId || fromId || chatId, isPrivate}
    }

    private async renderListCard(chatId: number, threadId?: number) {
        const view = this.getViewState(chatId, threadId)
        const res = await this.host.getService().list({
            filter: view.filter,
            query: view.query,
            page: view.page,
            pageSize: PAGE_SIZE,
            syncMuted: true,
        })
        view.page = res.page
        view.filter = res.filter
        view.query = res.query

        const lines: string[] = [
            '<b>黑名单管理</b>',
            `共 <b>${res.counts.total}</b> 项 · 群聊 ${res.counts.rooms} · 好友 ${res.counts.contacts} · 公众号 ${res.counts.officials}`,
        ]
        if (res.query) {
            lines.push(`当前搜索：<code>${FormatUtils.escapeHtml(res.query)}</code>（命中 ${res.filteredTotal} 项）`)
        }
        if (res.items.length === 0) {
            lines.push('')
            lines.push(
                res.query
                    ? '未在黑名单中找到匹配项，可直接去通讯录搜索并添加。'
                    : res.counts.total === 0
                        ? '当前黑名单为空。群内用 /message 屏蔽的群聊，或手动添加的会话都会统一显示在这里。'
                        : '当前分类下暂无黑名单记录。',
            )
        } else {
            lines.push('')
            lines.push('点击条目查看详情、编辑备注或移出黑名单：')
        }

        const keyboard: InlineButton[][] = []
        const tabs: Array<{key: BlacklistFilter; label: string}> = [
            {key: 'all', label: '全部'},
            {key: 'room', label: '群聊'},
            {key: 'contact', label: '好友'},
            {key: 'official', label: '公众号'},
        ]
        keyboard.push(tabs.map(t => ({
            text: res.filter === t.key ? `✓ ${t.label}` : t.label,
            callback_data: `bl:l:${t.key}:1`,
        })))

        for (const item of res.items) {
            const labelBase = `${typeTag(item.type)} ${truncateText(item.name || item.wxId, 20)}`
            const noteSuffix = item.note ? ` · ${truncateText(item.note, 10)}` : ''
            keyboard.push([{
                text: `${labelBase}${noteSuffix}`,
                callback_data: `bl:v:${item.id}`,
            }])
        }

        if (res.totalPages > 1) {
            const nav: InlineButton[] = []
            if (res.page > 1) nav.push({text: '‹ 上一页', callback_data: `bl:l:${res.filter}:${res.page - 1}`})
            nav.push({text: `${res.page}/${res.totalPages}`, callback_data: `bl:l:${res.filter}:${res.page}`})
            if (res.page < res.totalPages) nav.push({text: '下一页 ›', callback_data: `bl:l:${res.filter}:${res.page + 1}`})
            keyboard.push(nav)
        }

        if (res.query && res.items.length === 0) {
            keyboard.push([
                {text: '去通讯录搜索并添加', callback_data: 'bl:aq', style: 'primary'},
                {text: '清除搜索', callback_data: 'bl:sc'},
            ])
        } else {
            keyboard.push([
                {text: '添加黑名单', callback_data: 'bl:a', style: 'primary'},
                res.query
                    ? {text: '清除搜索', callback_data: 'bl:sc'}
                    : {text: '搜索', callback_data: 'bl:s'},
            ])
        }
        keyboard.push([{text: '关闭', callback_data: 'bl:close'}])

        return {
            html: lines.join('\n'),
            reply_markup: {inline_keyboard: keyboard},
        }
    }

    private async renderDetailCard(entry: Blacklist, chatId: number, threadId?: number) {
        const view = this.getViewState(chatId, threadId)
        const bindStatus = await this.host.getBindingStatus(entry.wxId)
        const lines = [
            `<b>${FormatUtils.escapeHtml(entry.name || entry.wxId)}</b> · ${typeLabel(entry.type)}`,
            '',
            `微信 ID：<code>${FormatUtils.escapeHtml(entry.wxId)}</code>`,
            `屏蔽来源：${entry.source === 'group' ? '群内 /message 屏蔽' : '手动添加'}`,
            `绑定状态：${bindingStatusLabel(bindStatus)}`,
            `屏蔽备注：${entry.note ? FormatUtils.escapeHtml(entry.note) : '无'}`,
            `更新时间：${formatDateTime(entry.updatedAt || entry.createdAt)}`,
        ]
        const keyboard: InlineButton[][] = [
            [
                {text: '编辑备注', callback_data: `bl:n:${entry.id}`},
                {text: '编辑名称', callback_data: `bl:m:${entry.id}`},
            ],
            [
                {text: '移出黑名单', callback_data: `bl:d:${entry.id}`, style: 'primary'},
            ],
            [
                {text: '‹ 返回列表', callback_data: `bl:l:${view.filter}:${view.page}`},
            ],
        ]
        return {
            html: lines.join('\n'),
            reply_markup: {inline_keyboard: keyboard},
        }
    }

    private async renderCurrentChatCard(binding: CurrentBindingInfo) {
        const service = this.host.getService()
        await service.syncFromMutedBindings()
        const entry = await service.getByWxId(binding.wxId)
        const blocked = Boolean(entry) || !binding.isReceive
        const displayName = String(binding.alias || binding.name || binding.wxId).trim()
        const type = inferBlacklistType(binding.wxId, binding.type, {forumCategory: binding.forumCategory})
        const lines = [
            `<b>当前会话黑名单状态</b>`,
            `${FormatUtils.escapeHtml(displayName)} · ${typeLabel(type)}`,
            '',
            `当前状态：<b>${blocked ? '已在黑名单中（已屏蔽消息）' : '正常接收消息'}</b>`,
            `微信 ID：<code>${FormatUtils.escapeHtml(binding.wxId)}</code>`,
        ]
        if (entry?.note) {
            lines.push(`屏蔽备注：${FormatUtils.escapeHtml(entry.note)}`)
        }
        const keyboard: InlineButton[][] = []
        if (blocked) {
            keyboard.push([
                {text: '移出黑名单', callback_data: 'bl:cur:del', style: 'primary'},
                ...(entry ? [{text: '编辑备注', callback_data: `bl:n:${entry.id}`}] : []),
            ])
        } else {
            keyboard.push([
                {text: '拉黑当前会话', callback_data: 'bl:cur:add', style: 'danger'},
            ])
        }
        keyboard.push([
            {text: '查看全部黑名单', callback_data: 'bl:l:all:1'},
            {text: '关闭', callback_data: 'bl:close'},
        ])
        return {
            html: lines.join('\n'),
            reply_markup: {inline_keyboard: keyboard},
        }
    }

    private renderAddMenuCard(chatId: number, threadId?: number) {
        const view = this.getViewState(chatId, threadId)
        return {
            html: [
                '<b>添加黑名单</b>',
                '请直接发送要拉黑的<b>群名 / 好友昵称 / 备注 / 微信 ID</b>，或点下方按分类浏览选择：',
            ].join('\n'),
            reply_markup: {
                inline_keyboard: [
                    [
                        {text: '浏览群聊', callback_data: 'bl:ab:room:1'},
                        {text: '浏览好友', callback_data: 'bl:ab:contact:1'},
                        {text: '浏览公众号', callback_data: 'bl:ab:official:1'},
                    ],
                    [
                        {text: '‹ 返回列表', callback_data: `bl:l:${view.filter}:${view.page}`},
                    ],
                ],
            },
        }
    }

    private async renderCandidatePicker(session: CandidateSession, token: string, page: number) {
        const service = this.host.getService()
        const total = session.candidates.length
        const totalPages = Math.max(1, Math.ceil(total / PAGE_SIZE))
        const safePage = Math.max(1, Math.min(totalPages, page))
        const start = (safePage - 1) * PAGE_SIZE
        const slice = session.candidates.slice(start, start + PAGE_SIZE)

        const lines = [
            `<b>${FormatUtils.escapeHtml(session.title)}</b>`,
            session.query
                ? `搜索：<code>${FormatUtils.escapeHtml(session.query)}</code> · 找到 ${total} 项`
                : `共 ${total} 项，点击即可拉黑（已拉黑条目点击可查看详情）：`,
        ]
        if (slice.length === 0) {
            lines.push('', '未找到匹配会话。你也可以直接发送完整的微信 ID（如 <code>xxx@chatroom</code>、<code>wxid_xxx</code>、<code>gh_xxx</code>）拉黑。')
        }

        const keyboard: InlineButton[][] = []
        for (let i = 0; i < slice.length; i++) {
            const idx = start + i
            const cand = slice[i]
            const already = await service.isBlocked(cand.wxId)
            const prefix = already ? '✓ 已拉黑 · ' : ''
            const label = `${prefix}${typeTag(cand.type)} ${truncateText(cand.name || cand.wxId, 22)}`
            keyboard.push([{
                text: label,
                callback_data: `bl:p:${token}:${idx}`,
            }])
        }

        if (totalPages > 1) {
            const nav: InlineButton[] = []
            if (safePage > 1) nav.push({text: '‹ 上一页', callback_data: `bl:ap:${token}:${safePage - 1}`})
            nav.push({text: `${safePage}/${totalPages}`, callback_data: `bl:ap:${token}:${safePage}`})
            if (safePage < totalPages) nav.push({text: '下一页 ›', callback_data: `bl:ap:${token}:${safePage + 1}`})
            keyboard.push(nav)
        }

        keyboard.push([
            {text: '重新搜索', callback_data: 'bl:a'},
            {text: '‹ 返回黑名单', callback_data: 'bl:l:all:1'},
        ])

        return {
            html: lines.join('\n'),
            reply_markup: {inline_keyboard: keyboard},
        }
    }

    private createCandidateSession(
        ownerId: number,
        title: string,
        query: string,
        category: BlacklistFilter,
        candidates: BlacklistCandidate[],
        note?: string,
    ): {token: string; session: CandidateSession} {
        this.pruneState()
        const token = randomBytes(4).toString('hex')
        const session: CandidateSession = {
            ownerId,
            createdAt: this.now(),
            title,
            query,
            category,
            candidates,
            note,
        }
        this.candidateSessions.set(token, session)
        return {token, session}
    }

    private async buildCandidates(query: string, category: BlacklistFilter = 'all'): Promise<BlacklistCandidate[]> {
        const trimmed = String(query || '').trim()
        const list = await this.host.searchDirectoryCandidates(trimmed, category)
        const deduped = new Map<string, BlacklistCandidate>()
        for (const item of list) {
            const wxId = String(item?.wxId || '').trim()
            if (!wxId || deduped.has(wxId)) continue
            deduped.set(wxId, {
                wxId,
                name: String(item.name || wxId).trim(),
                type: inferBlacklistType(wxId, item.type),
                boundLabel: item.boundLabel,
            })
        }
        if (trimmed && isLikelyRawWxId(trimmed) && !deduped.has(trimmed)) {
            return [{
                wxId: trimmed,
                name: `直接拉黑 ${trimmed}`,
                type: inferBlacklistType(trimmed),
            }, ...deduped.values()]
        }
        return [...deduped.values()]
    }

    async handleCommand(ctx: Context, rawPayload?: string): Promise<void> {
        this.pruneState()
        const auth = await this.checkAuthorized(ctx)
        if (!auth.ok) {
            await ctx.reply('仅管理员可管理黑名单。').catch(() => undefined)
            return
        }
        const chatId = Number(ctx.chat?.id || 0)
        const threadId = currentThreadId(ctx)
        const payload = String(rawPayload ?? (ctx as any).payload ?? '').trim()

        // In a bound group / Forum Topic without explicit arguments, show the current chat quick card
        if (!auth.isPrivate && !payload) {
            const binding = await this.host.resolveCurrentBinding(chatId, threadId)
            if (binding) {
                const card = await this.renderCurrentChatCard(binding)
                await deliverRichCard(ctx, card, {threadId})
                return
            }
        }

        // CLI shortcuts: /blacklist add <target> [note], /blacklist del <target>, /blacklist <query>
        if (payload) {
            const addMatch = /^(?:add|\+)\s+(\S+)(?:\s+([\s\S]+))?$/i.exec(payload)
            if (addMatch) {
                const target = addMatch[1].trim()
                const note = addMatch[2]?.trim()
                if (isLikelyRawWxId(target)) {
                    const cands = await this.host.searchDirectoryCandidates(target, 'all')
                    const exact = cands.find(c => c.wxId === target)
                    const {entry} = await this.host.getService().addOrUpdate({
                        wxId: target,
                        name: exact?.name || target,
                        type: exact?.type,
                        note,
                        source: 'manual',
                    })
                    const card = await this.renderDetailCard(entry, chatId, threadId)
                    await deliverRichCard(ctx, card, {threadId})
                    return
                }
                const candidates = await this.buildCandidates(target, 'all')
                const {token, session} = this.createCandidateSession(
                    auth.ownerId || 0,
                    '选择要拉黑的会话',
                    target,
                    'all',
                    candidates,
                    note,
                )
                const card = await this.renderCandidatePicker(session, token, 1)
                await deliverRichCard(ctx, card, {threadId})
                return
            }

            const delMatch = /^(?:del|delete|rm|remove|-)\s+(.+)$/i.exec(payload)
            if (delMatch) {
                const target = delMatch[1].trim()
                const service = this.host.getService()
                await service.syncFromMutedBindings()
                const exact = await service.getByWxId(target)
                if (exact) {
                    await service.remove(exact.wxId)
                    const card = await this.renderListCard(chatId, threadId)
                    await deliverRichCard(ctx, {
                        ...card,
                        html: `已将 <b>${FormatUtils.escapeHtml(exact.name || exact.wxId)}</b> 移出黑名单并恢复接收消息。\n\n${card.html}`,
                    }, {threadId})
                    return
                }
                const matched = await service.list({filter: 'all', query: target, page: 1, pageSize: PAGE_SIZE, syncMuted: false})
                if (matched.filteredTotal === 1) {
                    const only = matched.items[0]
                    await service.remove(only.id)
                    const card = await this.renderListCard(chatId, threadId)
                    await deliverRichCard(ctx, {
                        ...card,
                        html: `已将 <b>${FormatUtils.escapeHtml(only.name || only.wxId)}</b> 移出黑名单并恢复接收消息。\n\n${card.html}`,
                    }, {threadId})
                    return
                }
                const view = this.getViewState(chatId, threadId)
                view.filter = 'all'
                view.query = target
                view.page = 1
                const card = await this.renderListCard(chatId, threadId)
                await deliverRichCard(ctx, card, {threadId})
                return
            }

            // Treat any other argument as instant search query
            const view = this.getViewState(chatId, threadId)
            view.filter = 'all'
            view.query = payload
            view.page = 1
            const card = await this.renderListCard(chatId, threadId)
            await deliverRichCard(ctx, card, {threadId})
            return
        }

        const view = this.getViewState(chatId, threadId)
        view.query = ''
        view.page = 1
        const card = await this.renderListCard(chatId, threadId)
        await deliverRichCard(ctx, card, {threadId})
    }

    async handleCallback(ctx: Context, data: string): Promise<void> {
        this.pruneState()
        const auth = await this.checkAuthorized(ctx)
        if (!auth.ok) {
            await ctx.answerCbQuery('仅管理员可操作黑名单', {show_alert: true}).catch(() => undefined)
            return
        }
        const chatId = Number(ctx.chat?.id || 0)
        const threadId = currentThreadId(ctx)
        const userId = Number(ctx.from?.id || auth.ownerId || 0)
        const parts = String(data || '').split(':')
        const action = parts[1]

        // Clear any stale pending input when user clicks navigation buttons
        const pKey = this.inputKey(chatId, threadId, userId)

        if (action === 'close') {
            this.pendingInputs.delete(pKey)
            await ctx.answerCbQuery().catch(() => undefined)
            await dismissRichCard(ctx)
            return
        }

        if (action === 'cancel') {
            const pending = this.pendingInputs.get(pKey)
            this.pendingInputs.delete(pKey)
            await ctx.answerCbQuery('已取消').catch(() => undefined)
            if (pending?.entryId) {
                const entry = await this.host.getService().getById(pending.entryId)
                if (entry) {
                    const card = await this.renderDetailCard(entry, chatId, threadId)
                    await deliverRichCard(ctx, card, {edit: true, threadId})
                    return
                }
            }
            const card = await this.renderListCard(chatId, threadId)
            await deliverRichCard(ctx, card, {edit: true, threadId})
            return
        }

        if (action === 'l') {
            this.pendingInputs.delete(pKey)
            const filter = (parts[2] as BlacklistFilter) || 'all'
            const page = Number(parts[3] || 1)
            const view = this.getViewState(chatId, threadId)
            view.filter = ['all', 'room', 'contact', 'official'].includes(filter) ? filter : 'all'
            view.page = Number.isFinite(page) && page > 0 ? page : 1
            const card = await this.renderListCard(chatId, threadId)
            await deliverRichCard(ctx, card, {edit: true, threadId})
            await ctx.answerCbQuery().catch(() => undefined)
            return
        }

        if (action === 'sc') {
            this.pendingInputs.delete(pKey)
            const view = this.getViewState(chatId, threadId)
            view.query = ''
            view.page = 1
            const card = await this.renderListCard(chatId, threadId)
            await deliverRichCard(ctx, card, {edit: true, threadId})
            await ctx.answerCbQuery('已清除搜索').catch(() => undefined)
            return
        }

        if (action === 's') {
            this.pendingInputs.set(pKey, {
                kind: 'search',
                chatId,
                threadId,
                userId,
                cardRef: extractCardMessageRef(ctx),
                expiresAt: this.now() + INPUT_TTL_MS,
            })
            await deliverRichCard(ctx, {
                html: '<b>搜索黑名单</b>\n请直接发送关键词（支持按名称、微信 ID 或备注搜索）：',
                reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: 'bl:cancel', style: 'danger'} as any]]},
            }, {edit: true, threadId})
            await ctx.answerCbQuery().catch(() => undefined)
            return
        }

        if (action === 'a') {
            this.pendingInputs.set(pKey, {
                kind: 'add',
                chatId,
                threadId,
                userId,
                cardRef: extractCardMessageRef(ctx),
                expiresAt: this.now() + INPUT_TTL_MS,
            })
            const card = this.renderAddMenuCard(chatId, threadId)
            await deliverRichCard(ctx, card, {edit: true, threadId})
            await ctx.answerCbQuery().catch(() => undefined)
            return
        }

        if (action === 'aq') {
            this.pendingInputs.delete(pKey)
            const view = this.getViewState(chatId, threadId)
            const candidates = await this.buildCandidates(view.query, 'all')
            const {token, session} = this.createCandidateSession(
                auth.ownerId || 0,
                '从通讯录添加到黑名单',
                view.query,
                'all',
                candidates,
            )
            const card = await this.renderCandidatePicker(session, token, 1)
            await deliverRichCard(ctx, card, {edit: true, threadId})
            await ctx.answerCbQuery().catch(() => undefined)
            return
        }

        if (action === 'ab') {
            this.pendingInputs.delete(pKey)
            const category = (parts[2] as BlacklistFilter) || 'room'
            const page = Number(parts[3] || 1)
            const titleMap: Record<BlacklistFilter, string> = {
                all: '全部会话',
                room: '选择要拉黑的群聊',
                contact: '选择要拉黑的好友',
                official: '选择要拉黑的公众号',
            }
            const candidates = await this.buildCandidates('', category)
            const {token, session} = this.createCandidateSession(
                auth.ownerId || 0,
                titleMap[category] || '选择要拉黑的会话',
                '',
                category,
                candidates,
            )
            const card = await this.renderCandidatePicker(session, token, page)
            await deliverRichCard(ctx, card, {edit: true, threadId})
            await ctx.answerCbQuery().catch(() => undefined)
            return
        }

        if (action === 'ap') {
            const token = parts[2]
            const page = Number(parts[3] || 1)
            const session = this.candidateSessions.get(token)
            if (!session) {
                await ctx.answerCbQuery('列表已过期，请重新打开', {show_alert: true}).catch(() => undefined)
                return
            }
            const card = await this.renderCandidatePicker(session, token, page)
            await deliverRichCard(ctx, card, {edit: true, threadId})
            await ctx.answerCbQuery().catch(() => undefined)
            return
        }

        if (action === 'p') {
            const token = parts[2]
            const idx = Number(parts[3])
            const session = this.candidateSessions.get(token)
            const cand = session?.candidates?.[idx]
            if (!session || !cand) {
                await ctx.answerCbQuery('该选项已过期，请重新搜索', {show_alert: true}).catch(() => undefined)
                return
            }
            const service = this.host.getService()
            const existing = await service.getByWxId(cand.wxId)
            const cleanName = cand.name.startsWith('直接拉黑 ') ? cand.wxId : cand.name
            const entry = existing ?? (await service.addOrUpdate({
                wxId: cand.wxId,
                name: cleanName,
                type: cand.type,
                note: session.note,
                source: 'manual',
            })).entry
            const card = await this.renderDetailCard(entry, chatId, threadId)
            await deliverRichCard(ctx, card, {edit: true, threadId})
            await ctx.answerCbQuery(existing ? '已在黑名单中' : '已加入黑名单').catch(() => undefined)
            return
        }

        if (action === 'v') {
            this.pendingInputs.delete(pKey)
            const id = Number(parts[2])
            const entry = await this.host.getService().getById(id)
            if (!entry) {
                await ctx.answerCbQuery('该记录已不存在').catch(() => undefined)
                const card = await this.renderListCard(chatId, threadId)
                await deliverRichCard(ctx, card, {edit: true, threadId})
                return
            }
            const card = await this.renderDetailCard(entry, chatId, threadId)
            await deliverRichCard(ctx, card, {edit: true, threadId})
            await ctx.answerCbQuery().catch(() => undefined)
            return
        }

        if (action === 'd') {
            this.pendingInputs.delete(pKey)
            const id = Number(parts[2])
            const res = await this.host.getService().remove(id)
            const card = await this.renderListCard(chatId, threadId)
            await deliverRichCard(ctx, card, {edit: true, threadId})
            await ctx.answerCbQuery(
                res.removed ? '已移出黑名单并恢复接收消息' : '该记录已不在黑名单中',
            ).catch(() => undefined)
            return
        }

        if (action === 'n' || action === 'm') {
            const id = Number(parts[2])
            const entry = await this.host.getService().getById(id)
            if (!entry) {
                await ctx.answerCbQuery('该记录已不存在').catch(() => undefined)
                return
            }
            const kind = action === 'n' ? 'note' : 'name'
            this.pendingInputs.set(pKey, {
                kind,
                chatId,
                threadId,
                userId,
                entryId: entry.id,
                cardRef: extractCardMessageRef(ctx),
                expiresAt: this.now() + INPUT_TTL_MS,
            })
            const promptHtml = kind === 'note'
                ? [
                    `<b>编辑屏蔽备注</b> · ${FormatUtils.escapeHtml(entry.name || entry.wxId)}`,
                    `当前备注：${entry.note ? FormatUtils.escapeHtml(entry.note) : '无'}`,
                    '',
                    '请直接发送新的屏蔽备注（发送 <code>-</code> 可清空备注）：',
                ].join('\n')
                : [
                    `<b>编辑显示名称</b> · <code>${FormatUtils.escapeHtml(entry.wxId)}</code>`,
                    `当前名称：${FormatUtils.escapeHtml(entry.name || entry.wxId)}`,
                    '',
                    '请直接发送新的显示名称：',
                ].join('\n')
            await deliverRichCard(ctx, {
                html: promptHtml,
                reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: 'bl:cancel', style: 'danger'} as any]]},
            }, {edit: true, threadId})
            await ctx.answerCbQuery().catch(() => undefined)
            return
        }

        if (action === 'cur') {
            const sub = parts[2]
            const binding = await this.host.resolveCurrentBinding(chatId, threadId)
            if (!binding) {
                await ctx.answerCbQuery('当前会话未绑定微信', {show_alert: true}).catch(() => undefined)
                return
            }
            const service = this.host.getService()
            if (sub === 'add') {
                await service.addOrUpdate({
                    wxId: binding.wxId,
                    name: String(binding.alias || binding.name || binding.wxId).trim(),
                    type: inferBlacklistType(binding.wxId, binding.type, {forumCategory: binding.forumCategory}),
                    source: 'group',
                })
                binding.isReceive = false
                const card = await this.renderCurrentChatCard(binding)
                await deliverRichCard(ctx, card, {edit: true, threadId})
                await ctx.answerCbQuery('已拉黑当前会话，不再接收消息').catch(() => undefined)
                return
            }
            if (sub === 'del') {
                await service.remove(binding.wxId)
                binding.isReceive = true
                const card = await this.renderCurrentChatCard(binding)
                await deliverRichCard(ctx, card, {edit: true, threadId})
                await ctx.answerCbQuery('已移出黑名单，恢复接收消息').catch(() => undefined)
                return
            }
        }

        await ctx.answerCbQuery().catch(() => undefined)
    }

    async consumePendingText(ctx: Context, rawText: string): Promise<boolean> {
        this.pruneState()
        const chatId = Number(ctx.chat?.id || 0)
        const threadId = currentThreadId(ctx)
        const userId = Number(ctx.from?.id || 0)
        const pKey = this.inputKey(chatId, threadId, userId)
        const pending = this.pendingInputs.get(pKey)
        if (!pending) return false
        if (rawText.startsWith('/')) {
            this.pendingInputs.delete(pKey)
            return false
        }

        this.pendingInputs.delete(pKey)
        const text = String(rawText || '').trim()
        const editTarget = pending.cardRef?.messageId
            ? {edit: true, chatId: pending.cardRef.chatId, messageId: pending.cardRef.messageId, threadId}
            : {threadId}

        if (pending.kind === 'search') {
            const view = this.getViewState(chatId, threadId)
            view.query = text
            view.page = 1
            const card = await this.renderListCard(chatId, threadId)
            await deliverRichCard(ctx, card, editTarget)
            return true
        }

        if (pending.kind === 'add') {
            if (!text) {
                const card = this.renderAddMenuCard(chatId, threadId)
                await deliverRichCard(ctx, card, editTarget)
                return true
            }
            const candidates = await this.buildCandidates(text, 'all')
            const {token, session} = this.createCandidateSession(
                userId,
                '选择要拉黑的会话',
                text,
                'all',
                candidates,
            )
            const card = await this.renderCandidatePicker(session, token, 1)
            await deliverRichCard(ctx, card, editTarget)
            return true
        }

        if (pending.kind === 'note' && pending.entryId) {
            const newNote = text === '-' ? '' : text.slice(0, 120)
            const updated = await this.host.getService().updateEntry(pending.entryId, {note: newNote})
            if (updated) {
                const card = await this.renderDetailCard(updated, chatId, threadId)
                await deliverRichCard(ctx, card, editTarget)
            } else {
                const card = await this.renderListCard(chatId, threadId)
                await deliverRichCard(ctx, card, editTarget)
            }
            return true
        }

        if (pending.kind === 'name' && pending.entryId) {
            const updated = text
                ? await this.host.getService().updateEntry(pending.entryId, {name: text.slice(0, 64)})
                : await this.host.getService().getById(pending.entryId)
            if (updated) {
                const card = await this.renderDetailCard(updated, chatId, threadId)
                await deliverRichCard(ctx, card, editTarget)
            } else {
                const card = await this.renderListCard(chatId, threadId)
                await deliverRichCard(ctx, card, editTarget)
            }
            return true
        }

        return true
    }
}
