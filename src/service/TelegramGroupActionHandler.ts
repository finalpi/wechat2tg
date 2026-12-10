import {Context} from 'telegraf'
import {FormatUtils} from '../util/FormatUtils'
import {deliverRichCard} from '../util/TelegramRichCard'
import {
    createWechatGroup,
    GroupManageError,
    inviteWechatGroupMembers,
    isInvitableMemberWxId,
} from './WechatGroupManageService'
import {
    deleteWechatFriend,
    FriendRemarkError,
    isDeletableFriendWxId,
} from './WechatFriendRemarkService'

export interface SelectableFriend {
    wxId: string
    name: string
    searchText: string
}

interface PickerSession {
    id: string
    mode: 'create' | 'invite'
    chatId: number
    threadId?: number
    userId?: number
    roomWxId?: string
    roomName?: string
    optionalGroupName?: string
    friends: SelectableFriend[]
    selected: Set<string>
    page: number
    expiresAt: number
}

interface DeleteFriendSession {
    id: string
    chatId: number
    threadId?: number
    userId?: number
    wxId: string
    displayName: string
    expiresAt: number
}

export interface TelegramGroupActionDeps {
    isWechatLoggedIn: () => boolean
    getSelfWxId: () => string
    listInvitableFriends: (excludeWxIds?: Set<string>) => Promise<SelectableFriend[]>
    onGroupCreated?: (roomWxId: string, name: string) => Promise<void>
    onMembersInvited?: (roomWxId: string) => Promise<void>
    onFriendDeleted?: (wxId: string) => Promise<void>
    createGroup?: typeof createWechatGroup
    inviteMembers?: typeof inviteWechatGroupMembers
    deleteFriend?: typeof deleteWechatFriend
}

const SESSION_TTL_MS = 15 * 60 * 1000
const PAGE_SIZE = 8

function randomSessionId(): string {
    return Math.random().toString(36).slice(2, 10)
}

function truncateLabel(text: string, max = 14): string {
    const clean = String(text || '').trim()
    const chars = Array.from(clean)
    return chars.length > max ? `${chars.slice(0, max - 1).join('')}…` : clean
}

export class TelegramGroupActionHandler {
    private pickers = new Map<string, PickerSession>()
    private deleteConfirmations = new Map<string, DeleteFriendSession>()

    constructor(private readonly deps: TelegramGroupActionDeps) {}

    private prune(now = Date.now()) {
        for (const [id, s] of this.pickers) {
            if (s.expiresAt <= now) this.pickers.delete(id)
        }
        while (this.pickers.size > 40) {
            const oldest = this.pickers.keys().next().value
            if (!oldest) break
            this.pickers.delete(oldest)
        }
        for (const [id, s] of this.deleteConfirmations) {
            if (s.expiresAt <= now) this.deleteConfirmations.delete(id)
        }
        while (this.deleteConfirmations.size > 40) {
            const oldest = this.deleteConfirmations.keys().next().value
            if (!oldest) break
            this.deleteConfirmations.delete(oldest)
        }
    }

    /** Create a short-lived delete-friend button callback token for friend management cards. */
    createDeleteFriendCallback(
        chatId: number,
        wxId: string,
        displayName: string,
        threadId?: number,
        userId?: number,
    ): string | undefined {
        const selfWxId = this.deps.getSelfWxId()
        if (!isDeletableFriendWxId(wxId, selfWxId)) return undefined
        this.prune()
        const id = randomSessionId()
        this.deleteConfirmations.set(id, {
            id,
            chatId,
            threadId,
            userId,
            wxId,
            displayName: displayName || wxId,
            expiresAt: Date.now() + SESSION_TTL_MS,
        })
        return `ga:df:${id}`
    }

    async openCreateGroupPicker(ctx: Context, optionalGroupName = '', threadId?: number): Promise<void> {
        const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
        if (!this.deps.isWechatLoggedIn()) {
            await ctx.reply('请先登录微信后再创建群聊。', replyOpts)
            return
        }
        const selfWxId = this.deps.getSelfWxId()
        const exclude = new Set<string>(selfWxId ? [selfWxId] : [])
        const friends = (await this.deps.listInvitableFriends(exclude))
            .filter(f => isInvitableMemberWxId(f.wxId))
        if (friends.length < 2) {
            await ctx.reply('当前可用好友不足 2 位，无法创建微信群聊（至少需要选择 2 位好友）。', replyOpts)
            return
        }
        this.prune()
        const session: PickerSession = {
            id: randomSessionId(),
            mode: 'create',
            chatId: Number(ctx.chat?.id || 0),
            threadId,
            userId: Number(ctx.from?.id || 0) || undefined,
            optionalGroupName: optionalGroupName.trim(),
            friends,
            selected: new Set<string>(),
            page: 0,
            expiresAt: Date.now() + SESSION_TTL_MS,
        }
        this.pickers.set(session.id, session)
        await deliverRichCard(ctx, this.renderPickerCard(session), {threadId})
    }

    async openInviteMemberPicker(
        ctx: Context,
        roomWxId: string,
        roomName: string,
        existingMemberWxIds: Set<string>,
        threadId?: number,
        editExisting = false,
    ): Promise<boolean> {
        const replyOpts: any = threadId ? {message_thread_id: threadId} : {}
        if (!this.deps.isWechatLoggedIn()) {
            await ctx.reply('请先登录微信后再邀请好友进群。', replyOpts)
            return false
        }
        const selfWxId = this.deps.getSelfWxId()
        const exclude = new Set<string>(existingMemberWxIds)
        if (selfWxId) exclude.add(selfWxId)
        const friends = (await this.deps.listInvitableFriends(exclude))
            .filter(f => isInvitableMemberWxId(f.wxId))
        if (friends.length === 0) {
            if (editExisting) {
                await ctx.answerCbQuery('没有可邀请的新好友（好友均已在群内）', {show_alert: true}).catch(() => undefined)
            } else {
                await ctx.reply('没有可邀请的新好友（你的好友均已在该群内）。', replyOpts)
            }
            return false
        }
        this.prune()
        const session: PickerSession = {
            id: randomSessionId(),
            mode: 'invite',
            chatId: Number(ctx.chat?.id || 0),
            threadId,
            userId: Number(ctx.from?.id || 0) || undefined,
            roomWxId,
            roomName: roomName || roomWxId,
            friends,
            selected: new Set<string>(),
            page: 0,
            expiresAt: Date.now() + SESSION_TTL_MS,
        }
        this.pickers.set(session.id, session)
        await deliverRichCard(ctx, this.renderPickerCard(session), {edit: editExisting, threadId})
        return true
    }

    renderPickerCard(session: PickerSession): {html: string; reply_markup: {inline_keyboard: Array<Array<Record<string, unknown>>>}} {
        const totalPages = Math.max(1, Math.ceil(session.friends.length / PAGE_SIZE))
        const page = Math.max(0, Math.min(session.page, totalPages - 1))
        session.page = page
        const start = page * PAGE_SIZE
        const slice = session.friends.slice(start, start + PAGE_SIZE)

        const selectedNames = session.friends
            .filter(f => session.selected.has(f.wxId))
            .map(f => f.name)
        const minRequired = session.mode === 'create' ? 2 : 1

        const title = session.mode === 'create'
            ? '👥 发起微信群聊'
            : `➕ 邀请好友进群 · ${FormatUtils.escapeHtml(session.roomName || session.roomWxId || '')}`
        const lines: string[] = [`<b>${title}</b>`]
        if (session.mode === 'create' && session.optionalGroupName) {
            lines.push(`预设群名称：<code>${FormatUtils.escapeHtml(session.optionalGroupName)}</code>`)
        }
        lines.push(
            selectedNames.length > 0
                ? `已选 <b>${selectedNames.length}</b> 人：${FormatUtils.escapeHtml(selectedNames.slice(0, 8).join('、'))}${selectedNames.length > 8 ? ` 等 ${selectedNames.length} 人` : ''}`
                : `<i>请点选至少 ${minRequired} 位好友（共 ${session.friends.length} 位可选，第 ${page + 1}/${totalPages} 页）</i>`,
        )

        const rows: Array<Array<Record<string, unknown>>> = []
        for (let i = 0; i < slice.length; i += 2) {
            const pair = slice.slice(i, i + 2).map((friend, offset) => {
                const idx = start + i + offset
                const checked = session.selected.has(friend.wxId)
                return {
                    text: `${checked ? '✓ ' : ''}${truncateLabel(friend.name, 13)}`,
                    callback_data: `ga:t:${session.id}:${idx}`,
                }
            })
            rows.push(pair)
        }

        if (totalPages > 1) {
            const nav: Array<Record<string, unknown>> = []
            if (page > 0) nav.push({text: '‹ 上一页', callback_data: `ga:p:${session.id}:${page - 1}`})
            nav.push({text: `${page + 1}/${totalPages}`, callback_data: `ga:p:${session.id}:${page}`})
            if (page + 1 < totalPages) nav.push({text: '下一页 ›', callback_data: `ga:p:${session.id}:${page + 1}`})
            rows.push(nav)
        }

        const ready = session.selected.size >= minRequired
        const actionRow: Array<Record<string, unknown>> = [
            {
                text: session.mode === 'create'
                    ? (ready ? `✅ 创建群聊 (${session.selected.size}人)` : `至少选 ${minRequired} 人`)
                    : (ready ? `✅ 确认邀请 (${session.selected.size}人)` : '请选择好友'),
                callback_data: `ga:go:${session.id}`,
                ...(ready ? {style: 'success'} : {}),
            },
            {text: '取消', callback_data: `ga:c:${session.id}`},
        ]
        rows.push(actionRow)

        return {
            html: lines.join('\n\n'),
            reply_markup: {inline_keyboard: rows},
        }
    }

    async handleCallback(ctx: Context, action: string, sid: string, arg?: string, threadId?: number): Promise<void> {
        this.prune()
        if (action === 'df' || action === 'dfc' || action === 'dfx') {
            await this.handleDeleteFriendCallback(ctx, action, sid, threadId)
            return
        }

        const session = this.pickers.get(sid)
        if (!session) {
            await ctx.answerCbQuery('该选择面板已过期，请重新打开。', {show_alert: true}).catch(() => undefined)
            return
        }
        if (Number(ctx.chat?.id || 0) !== session.chatId) {
            await ctx.answerCbQuery('会话不匹配。', {show_alert: true}).catch(() => undefined)
            return
        }

        if (action === 'c') {
            this.pickers.delete(sid)
            await deliverRichCard(ctx, {
                html: '<i>已取消操作。</i>',
                reply_markup: {inline_keyboard: []},
            }, {edit: true, threadId})
            await ctx.answerCbQuery('已取消').catch(() => undefined)
            return
        }

        if (action === 'p') {
            const nextPage = Number(arg || 0)
            if (Number.isFinite(nextPage) && nextPage >= 0) session.page = nextPage
            await deliverRichCard(ctx, this.renderPickerCard(session), {edit: true, threadId})
            await ctx.answerCbQuery().catch(() => undefined)
            return
        }

        if (action === 't') {
            const idx = Number(arg)
            const target = Number.isInteger(idx) ? session.friends[idx] : undefined
            if (!target) {
                await ctx.answerCbQuery('联系人不存在').catch(() => undefined)
                return
            }
            if (session.selected.has(target.wxId)) {
                session.selected.delete(target.wxId)
            } else {
                if (session.selected.size >= 40) {
                    await ctx.answerCbQuery('单次最多选择 40 位好友', {show_alert: true}).catch(() => undefined)
                    return
                }
                session.selected.add(target.wxId)
            }
            await deliverRichCard(ctx, this.renderPickerCard(session), {edit: true, threadId})
            await ctx.answerCbQuery().catch(() => undefined)
            return
        }

        if (action === 'go') {
            const minRequired = session.mode === 'create' ? 2 : 1
            if (session.selected.size < minRequired) {
                await ctx.answerCbQuery(`请至少选择 ${minRequired} 位好友`, {show_alert: true}).catch(() => undefined)
                return
            }
            if (!this.deps.isWechatLoggedIn()) {
                await ctx.answerCbQuery('微信尚未登录', {show_alert: true}).catch(() => undefined)
                return
            }
            const memberIds = Array.from(session.selected)
            this.pickers.delete(sid)
            await ctx.answerCbQuery(session.mode === 'create' ? '正在创建群聊…' : '正在邀请好友…').catch(() => undefined)

            try {
                if (session.mode === 'create') {
                    const createFn = this.deps.createGroup ?? createWechatGroup
                    const res = await createFn(memberIds, session.optionalGroupName || '')
                    await this.deps.onGroupCreated?.(res.roomWxId, res.name).catch(() => undefined)
                    await deliverRichCard(ctx, {
                        html: [
                            '<b>✅ 微信群聊创建成功</b>',
                            [
                                `群名称：<code>${FormatUtils.escapeHtml(res.name || '未命名群聊')}</code>`,
                                `初始成员：${res.memberWxIds.length + 1} 人（含自己）`,
                                `微信群 ID：<code>${FormatUtils.escapeHtml(res.roomWxId)}</code>`,
                            ].join('\n'),
                            '<i>已自动刷新群聊缓存，可在 <code>/room</code> 或 WebUI 中直接查看和聊天。</i>',
                        ].join('\n\n'),
                        reply_markup: {inline_keyboard: []},
                    }, {edit: true, threadId})
                } else {
                    const inviteFn = this.deps.inviteMembers ?? inviteWechatGroupMembers
                    const res = await inviteFn(session.roomWxId!, memberIds)
                    await this.deps.onMembersInvited?.(res.roomWxId).catch(() => undefined)
                    const modeText = res.mode === 'added'
                        ? `已直接拉入 ${res.memberWxIds.length} 位好友进群`
                        : `已向 ${res.memberWxIds.length} 位好友发送入群邀请（需对方确认或群主审核）`
                    await deliverRichCard(ctx, {
                        html: [
                            '<b>✅ 邀请操作已完成</b>',
                            FormatUtils.escapeHtml(modeText),
                            `<i>目标群：${FormatUtils.escapeHtml(session.roomName || res.roomWxId)}</i>`,
                        ].join('\n\n'),
                        reply_markup: {inline_keyboard: []},
                    }, {edit: true, threadId})
                }
            } catch (err: any) {
                const msg = err instanceof GroupManageError ? err.message : String(err?.message || err)
                await deliverRichCard(ctx, {
                    html: `<b>❌ 操作失败</b>\n\n${FormatUtils.escapeHtml(msg)}`,
                    reply_markup: {inline_keyboard: []},
                }, {edit: true, threadId})
            }
        }
    }

    private async handleDeleteFriendCallback(
        ctx: Context,
        action: 'df' | 'dfc' | 'dfx',
        sid: string,
        threadId?: number,
    ): Promise<void> {
        const session = this.deleteConfirmations.get(sid)
        if (!session) {
            await ctx.answerCbQuery('该确认已过期，请重新打开好友管理面板。', {show_alert: true}).catch(() => undefined)
            return
        }
        if (Number(ctx.chat?.id || 0) !== session.chatId) {
            await ctx.answerCbQuery('会话不匹配。', {show_alert: true}).catch(() => undefined)
            return
        }

        if (action === 'dfx') {
            this.deleteConfirmations.delete(sid)
            await deliverRichCard(ctx, {
                html: '<i>已取消删除好友。</i>',
                reply_markup: {inline_keyboard: []},
            }, {edit: true, threadId})
            await ctx.answerCbQuery('已取消').catch(() => undefined)
            return
        }

        if (action === 'df') {
            await deliverRichCard(ctx, {
                html: [
                    '<b>⚠️ 确认删除微信好友？</b>',
                    [
                        `目标好友：<b>${FormatUtils.escapeHtml(session.displayName)}</b>`,
                        `微信 ID：<code>${FormatUtils.escapeHtml(session.wxId)}</code>`,
                    ].join('\n'),
                    '<i>此操作将在微信端直接删除该好友且不可撤销；本地联系人缓存和绑定关系会一并解除，Telegram 已有聊天记录不会被删除。</i>',
                ].join('\n\n'),
                reply_markup: {
                    inline_keyboard: [[
                        {text: '⚠️ 确认删除好友', callback_data: `ga:dfc:${sid}`, style: 'danger'},
                        {text: '取消', callback_data: `ga:dfx:${sid}`},
                    ]],
                },
            }, {edit: true, threadId})
            await ctx.answerCbQuery('请再次确认删除操作').catch(() => undefined)
            return
        }

        // action === 'dfc'
        if (!this.deps.isWechatLoggedIn()) {
            await ctx.answerCbQuery('微信尚未登录', {show_alert: true}).catch(() => undefined)
            return
        }
        this.deleteConfirmations.delete(sid)
        await ctx.answerCbQuery('正在删除好友…').catch(() => undefined)
        try {
            const deleteFn = this.deps.deleteFriend ?? deleteWechatFriend
            await deleteFn(session.wxId)
            await this.deps.onFriendDeleted?.(session.wxId).catch(() => undefined)
            await deliverRichCard(ctx, {
                html: [
                    '<b>✅ 已删除微信好友</b>',
                    `好友：<code>${FormatUtils.escapeHtml(session.displayName)}</code> (<code>${FormatUtils.escapeHtml(session.wxId)}</code>)`,
                    '<i>已同步清理本地联系人缓存与绑定关系。</i>',
                ].join('\n\n'),
                reply_markup: {inline_keyboard: []},
            }, {edit: true, threadId})
        } catch (err: any) {
            const msg = err instanceof FriendRemarkError ? err.message : String(err?.message || err)
            await deliverRichCard(ctx, {
                html: `<b>❌ 删除好友失败</b>\n\n${FormatUtils.escapeHtml(msg)}`,
                reply_markup: {inline_keyboard: []},
            }, {edit: true, threadId})
        }
    }
}
