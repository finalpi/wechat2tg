import {randomBytes} from 'node:crypto'
import type {Context} from 'telegraf'
import {FormatUtils} from '../util/FormatUtils'
import type {
    OrphanArchiveResult,
    OrphanCleanupResult,
    OrphanGroupCandidate,
} from './TelegramOrphanGroupService'

const SESSION_TTL_MS = 10 * 60 * 1000
const MAX_DISPLAY_ITEMS = 20

interface OrphanSession {
    ownerId: number
    createdAt: number
    candidates: OrphanGroupCandidate[]
    truncated: boolean
}

export interface OrphanCommandServiceLike {
    scanOrphans: (options?: {includeArchived?: boolean; maxRpc?: number}) => Promise<{
        orphans: OrphanGroupCandidate[]
        truncated: boolean
        floodWaitSeconds?: number
    }>
    archiveOrphans: (candidates: readonly Pick<OrphanGroupCandidate, 'chatId' | 'inputEntity'>[]) => Promise<OrphanArchiveResult>
    deleteOrphans: (chatIds: readonly number[]) => Promise<OrphanCleanupResult>
}

export interface OrphanCommandHost {
    getOwnerId: () => Promise<number | undefined>
    getService: () => OrphanCommandServiceLike | undefined
    pleaseLoginUserBotText: () => string
    nowMs?: () => number
}

type InlineButton = {text: string; callback_data: string; style?: 'primary' | 'success' | 'danger'}

function formatShortDate(epochSec: number): string {
    if (!Number.isFinite(epochSec) || epochSec <= 0) return '未知时间'
    const d = new Date(epochSec * 1000)
    const y = d.getFullYear()
    const m = String(d.getMonth() + 1).padStart(2, '0')
    const day = String(d.getDate()).padStart(2, '0')
    return `${y}-${m}-${day}`
}

function renderCandidateLines(items: readonly OrphanGroupCandidate[]): string[] {
    const lines: string[] = []
    for (const item of items.slice(0, MAX_DISPLAY_ITEMS)) {
        const flags: string[] = []
        if (item.archived) flags.push('已归档')
        if (!item.isOwnerCreator) flags.push('非群主-不可删除')
        const tag = flags.length ? ` [${flags.join(' · ')}]` : ''
        lines.push(`• <b>${FormatUtils.escapeHtml(item.title)}</b> (<code>${item.chatId}</code>) · ${formatShortDate(item.date)}${tag}`)
    }
    if (items.length > MAX_DISPLAY_ITEMS) {
        lines.push(`…及其他 <b>${items.length - MAX_DISPLAY_ITEMS}</b> 个群`)
    }
    return lines
}

function renderSkipReasons(skipped: ReadonlyArray<{chatId: number; reason: string}>): string {
    const labels: Record<string, string> = {
        currently_bound: '已重新绑定',
        members_or_creator_mismatch: '成员不再是仅 2 人（主人+Bot）或非群主',
        members_mismatch: '成员不再是仅 2 人（主人+Bot）',
        not_basic_group: '非普通群',
        verify_failed: '实时校验失败',
        missing_peer: '缺少会话句柄',
        archive_failed: '归档调用失败',
        missing_owner_or_bot_id: '缺少主人或 Bot 信息',
    }
    const counts = new Map<string, number>()
    for (const s of skipped) {
        const label = labels[s.reason] || s.reason
        counts.set(label, (counts.get(label) || 0) + 1)
    }
    return [...counts.entries()].map(([label, n]) => `${label}×${n}`).join('、')
}

export class TelegramOrphanCommandHandler {
    private readonly sessions = new Map<string, OrphanSession>()

    constructor(private readonly host: OrphanCommandHost) {}

    private now(): number {
        return this.host.nowMs ? this.host.nowMs() : Date.now()
    }

    private pruneSessions(): void {
        const cutoff = this.now() - SESSION_TTL_MS
        for (const [token, session] of this.sessions.entries()) {
            if (session.createdAt < cutoff) this.sessions.delete(token)
        }
    }

    private createSession(ownerId: number, candidates: OrphanGroupCandidate[], truncated: boolean): string {
        this.pruneSessions()
        const token = randomBytes(6).toString('hex')
        this.sessions.set(token, {ownerId, createdAt: this.now(), candidates, truncated})
        return token
    }

    private getSession(token: string, ownerId: number): OrphanSession | undefined {
        this.pruneSessions()
        const session = this.sessions.get(token)
        if (!session || session.ownerId !== ownerId) return undefined
        return session
    }

    private async replyOrEdit(ctx: Context, html: string, keyboard: InlineButton[][], edit: boolean): Promise<void> {
        const extra: any = {
            parse_mode: 'HTML',
            reply_markup: {inline_keyboard: keyboard},
            link_preview_options: {is_disabled: true},
        }
        if (edit) {
            await ctx.editMessageText(html, extra).catch(async () => {
                await ctx.reply(html, extra)
            })
        } else {
            await ctx.reply(html, extra)
        }
    }

    private async renderScanView(
        ctx: Context,
        ownerId: number,
        service: OrphanCommandServiceLike,
        edit: boolean,
    ): Promise<void> {
        const {orphans, truncated, floodWaitSeconds} = await service.scanOrphans({includeArchived: true})
        if (!orphans.length) {
            const note = floodWaitSeconds
                ? `\n\n⚠️ 扫描触发 Telegram 限流（FloodWait ${floodWaitSeconds}s），请稍后再试。`
                : ''
            await this.replyOrEdit(
                ctx,
                `✅ 未发现未绑定的双人孤儿群。${note}`,
                [[{text: '重新扫描', callback_data: 'orp:rescan'}]],
                edit,
            )
            return
        }

        const token = this.createSession(ownerId, orphans, truncated)
        const unarchived = orphans.filter(o => !o.archived && Boolean(o.inputEntity))
        const deletable = orphans.filter(o => o.isOwnerCreator)

        const lines: string[] = [
            `<b>🧹 扫描到 ${orphans.length} 个未绑定双人孤儿群</b>`,
            '',
            '安全筛选条件：未在绑定表、非管理话题群、普通群、且实时校验群成员<b>严格为 2 人（仅你和当前 Bot）</b>。',
            `状态统计：主列表未归档 <b>${unarchived.length}</b> 个 · 已归档 <b>${orphans.length - unarchived.length}</b> 个 · 可安全清理（你是群主）<b>${deletable.length}</b> 个`,
        ]
        if (truncated) {
            lines.push(floodWaitSeconds
                ? `⚠️ 扫描触发 Telegram 限流（FloodWait ${floodWaitSeconds}s），仅展示已校验的部分结果。`
                : '⚠️ 候选群数量较多，本次仅展示前 100 个已实时校验的结果。')
        }
        lines.push('', ...renderCandidateLines(orphans))
        lines.push('', '⚠️ 提示：选择「清理并删除」会进入二次确认，确认后将永久解散群组并删除聊天记录；如只想收起，可先点「仅归档」。')

        const keyboard: InlineButton[][] = []
        if (unarchived.length > 0) {
            keyboard.push([{text: `📦 仅归档未归档的 ${unarchived.length} 个群（不删记录）`, callback_data: `orp:arc:${token}`, style: 'primary'}])
        }
        if (deletable.length > 0) {
            keyboard.push([{text: `🗑 清理并删除这 ${deletable.length} 个孤儿群…`, callback_data: `orp:ask:${token}`, style: 'danger'}])
        }
        keyboard.push([
            {text: '🔄 重新扫描', callback_data: 'orp:rescan'},
            {text: '取消', callback_data: `orp:cancel:${token}`},
        ])

        await this.replyOrEdit(ctx, lines.join('\n'), keyboard, edit)
    }

    async handleCommand(ctx: Context): Promise<void> {
        const ownerId = await this.host.getOwnerId()
        if (!ownerId || ctx.from?.id !== ownerId) {
            await ctx.reply('仅机器人主人可使用此命令。')
            return
        }
        if (ctx.chat?.type !== 'private') {
            await ctx.reply('请在与机器人的私聊中使用 /orphans 扫描和清理未绑定的孤儿群。')
            return
        }
        const service = this.host.getService()
        if (!service) {
            await ctx.reply(this.host.pleaseLoginUserBotText())
            return
        }
        await this.renderScanView(ctx, ownerId, service, false)
    }

    async handleCallback(ctx: Context, data: string): Promise<void> {
        const ownerId = await this.host.getOwnerId()
        if (!ownerId || ctx.from?.id !== ownerId) {
            await ctx.answerCbQuery('仅机器人主人可操作。', {show_alert: true}).catch(() => undefined)
            return
        }
        const parts = data.split(':')
        const action = parts[1]
        const token = parts[2] || ''

        if (action === 'cancel') {
            if (token) this.sessions.delete(token)
            await this.replyOrEdit(ctx, '已取消孤儿群操作，未删除任何群组或聊天记录。', [], true)
            await ctx.answerCbQuery('已取消').catch(() => undefined)
            return
        }

        const service = this.host.getService()
        if (!service) {
            await ctx.answerCbQuery(this.host.pleaseLoginUserBotText(), {show_alert: true}).catch(() => undefined)
            return
        }

        if (action === 'rescan') {
            await ctx.answerCbQuery('正在重新扫描…').catch(() => undefined)
            await this.renderScanView(ctx, ownerId, service, true)
            return
        }

        const session = this.getSession(token, ownerId)
        if (!session) {
            await ctx.answerCbQuery('操作已过期或已执行，请重新发送 /orphans 扫描。', {show_alert: true}).catch(() => undefined)
            return
        }

        if (action === 'arc') {
            const targets = session.candidates.filter(c => !c.archived && Boolean(c.inputEntity))
            if (!targets.length) {
                await ctx.answerCbQuery('没有需要归档的孤儿群。').catch(() => undefined)
                return
            }
            await ctx.answerCbQuery(`正在归档 ${targets.length} 个孤儿群…`).catch(() => undefined)
            const res = await service.archiveOrphans(targets)
            const lines = [
                '<b>📦 孤儿群归档完成</b>',
                `• 已归档：<b>${res.archived.length}</b> 个（保留全部聊天记录）`,
            ]
            if (res.skipped.length) {
                lines.push(`• 已跳过：<b>${res.skipped.length}</b> 个（${FormatUtils.escapeHtml(renderSkipReasons(res.skipped))}）`)
            }
            if (res.floodWaitSeconds) {
                lines.push(`• ⚠️ 触发 Telegram 限流（FloodWait ${res.floodWaitSeconds}s），剩余群请稍后重试。`)
            }
            await this.replyOrEdit(ctx, lines.join('\n'), [[{text: '🔄 重新扫描', callback_data: 'orp:rescan'}]], true)
            return
        }

        if (action === 'ask') {
            const deletable = session.candidates.filter(c => c.isOwnerCreator)
            if (!deletable.length) {
                await ctx.answerCbQuery('没有可由你作为群主删除的孤儿群。', {show_alert: true}).catch(() => undefined)
                return
            }
            const lines = [
                `<b>⚠️ 危险操作警告：即将永久解散并删除 ${deletable.length} 个孤儿群</b>`,
                '',
                '• <b>会永久删除这些 Telegram 群组及其全部 Telegram 聊天记录，无法恢复！</b>',
                '• 不会影响微信侧群聊或联系人，也不会触碰任何当前已绑定的群。',
                '• 删除前会再次逐群实时校验：仍未绑定、群成员<b>严格为 2 人（仅你和当前 Bot）</b>、且你是群主；任一条件不符会自动跳过。',
                '',
                `<b>待删除列表（共 ${deletable.length} 个）：</b>`,
                ...renderCandidateLines(deletable),
            ]
            const keyboard: InlineButton[][] = [
                [{text: `⚠️ 确认永久删除这 ${deletable.length} 个群`, callback_data: `orp:del:${token}`, style: 'danger'}],
                [{text: '返回 / 取消', callback_data: `orp:cancel:${token}`}],
            ]
            await this.replyOrEdit(ctx, lines.join('\n'), keyboard, true)
            await ctx.answerCbQuery('请仔细核对列表后再确认删除').catch(() => undefined)
            return
        }

        if (action === 'del') {
            // Single-use token: consume immediately to prevent duplicate execution.
            this.sessions.delete(token)
            const deletable = session.candidates.filter(c => c.isOwnerCreator)
            if (!deletable.length) {
                await ctx.answerCbQuery('没有可删除的孤儿群。').catch(() => undefined)
                return
            }
            await ctx.answerCbQuery('开始二次校验并清理…').catch(() => undefined)
            await this.replyOrEdit(
                ctx,
                `⏳ 正在二次校验并永久清理 <b>${deletable.length}</b> 个双人孤儿群，请稍候…`,
                [],
                true,
            )
            const res = await service.deleteOrphans(deletable.map(c => c.chatId))
            const lines = [
                '<b>🧹 孤儿群清理完成</b>',
                `• 已永久解散并删除：<b>${res.deleted.length}</b> 个`,
            ]
            if (res.skipped.length) {
                lines.push(`• 安全跳过（二次校验未通过）：<b>${res.skipped.length}</b> 个（${FormatUtils.escapeHtml(renderSkipReasons(res.skipped))}）`)
            }
            if (res.failed.length) {
                lines.push(`• 删除失败：<b>${res.failed.length}</b> 个`)
            }
            if (res.floodWaitSeconds) {
                lines.push(`• ⚠️ 触发 Telegram 限流（FloodWait ${res.floodWaitSeconds}s），剩余群未处理，请稍后重新执行 /orphans。`)
            }
            await this.replyOrEdit(ctx, lines.join('\n'), [[{text: '🔄 重新扫描', callback_data: 'orp:rescan'}]], true)
            return
        }

        await ctx.answerCbQuery().catch(() => undefined)
    }
}
