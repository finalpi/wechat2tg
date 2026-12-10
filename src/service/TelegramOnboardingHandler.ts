import type {Context} from 'telegraf'
import type {Configuration} from '../entity/Configuration'
import type {Language} from '../i18n'
import type {ForumTopicsMode} from './ChatForumService'
import {FormatUtils} from '../util/FormatUtils'
import {buildRichTableCardHtml, type RichTableRow} from '../util/TelegramRichBlocks'
import {deliverRichCard, dismissRichCard} from '../util/TelegramRichCard'

export type OnboardingToggleKey = 'receivePublicAccount' | 'autoTranscript' | 'selfMessage' | 'autoArchive'

export interface OnboardingHost {
    getConfig: () => Promise<Configuration>
    saveConfig: (cfg: Configuration) => Promise<Configuration>
    isEnvModeLocked: () => boolean
    getEffectiveForumMode: () => Promise<ForumTopicsMode>
    getLoginStatus: () => {tgUserLoggedIn: boolean; wxLoggedIn: boolean}
    getStats: () => Promise<{bindingsCount: number; topicsCount: number; blacklistCount: number}>
    configureMiniAppMenu: (chatId: number) => Promise<void>
    setLanguage: (lang: Language) => void
    onOwnerBound: (chatId: number) => void
    startTgUserLogin: () => void
    startWechatLogin: () => void
    openSubPanel: (ctx: Context, panel: 'forum' | 'settings' | 'blacklist' | 'help') => Promise<void>
}

type InlineButton = {text: string; callback_data: string; style?: 'primary' | 'success' | 'danger'}

function modeDisplay(mode: ForumTopicsMode, en: boolean): string {
    if (en) {
        if (mode === 'categorized') return '3 Categorized Forums (Recommended)'
        if (mode === 'unified') return 'Single Unified Forum'
        return 'Standalone Private Groups'
    }
    if (mode === 'categorized') return '分类 3 话题群（推荐）'
    if (mode === 'unified') return '单一总群'
    return '独立私人群组'
}

function modeShort(mode: ForumTopicsMode, en: boolean): string {
    if (en) {
        if (mode === 'categorized') return '3 Forums'
        if (mode === 'unified') return '1 Forum'
        return 'Groups'
    }
    if (mode === 'categorized') return '分类 3 群'
    if (mode === 'unified') return '单一总群'
    return '独立群模式'
}

export class TelegramOnboardingHandler {
    constructor(private readonly host: OnboardingHost) {}

    private async isAuthorized(ctx: Context): Promise<{ok: boolean; cfg: Configuration; reason?: string}> {
        const cfg = await this.host.getConfig()
        const chatId = Number(ctx.chat?.id || 0)
        const fromId = Number(ctx.from?.id || 0)
        if (ctx.chat?.type !== 'private') {
            return {ok: false, cfg, reason: 'private_only'}
        }
        if (cfg.chatId && cfg.chatId > 0 && fromId && fromId !== cfg.chatId) {
            return {ok: false, cfg, reason: 'not_owner'}
        }
        if (cfg.chatId && cfg.chatId > 0 && chatId && chatId !== cfg.chatId) {
            return {ok: false, cfg, reason: 'not_owner'}
        }
        return {ok: true, cfg}
    }

    private async ensureOwnerBound(ctx: Context, cfg: Configuration): Promise<Configuration> {
        const chatId = Number(ctx.chat?.id || 0)
        if ((!cfg.chatId || cfg.chatId === 0) && chatId > 0) {
            cfg.chatId = chatId
            await this.host.saveConfig(cfg)
            this.host.onOwnerBound(chatId)
            await this.host.configureMiniAppMenu(chatId).catch(() => undefined)
        }
        return cfg
    }

    async handleStart(ctx: Context): Promise<void> {
        const auth = await this.isAuthorized(ctx)
        if (!auth.ok) {
            const en = auth.cfg.language === 'en-US'
            const msg = auth.reason === 'private_only'
                ? (en ? 'Please send /start in a private chat with the bot to open setup & status.' : '请在机器人私聊中发送 /start 打开初始化向导与状态面板。')
                : (en ? 'This bot is already bound to another owner.' : '此机器人已绑定管理员，无法重复初始化。')
            await ctx.reply(msg).catch(() => undefined)
            return
        }

        const cfg = auth.cfg
        if (cfg.chatId > 0 && ctx.from?.id === cfg.chatId) {
            await this.host.configureMiniAppMenu(cfg.chatId).catch(() => undefined)
        }

        const status = this.host.getLoginStatus()
        const card = status.tgUserLoggedIn && status.wxLoggedIn
            ? await this.renderStatusDashboard(cfg)
            : await this.renderWelcomeCard(cfg)
        await deliverRichCard(ctx, card)
    }

    async renderWelcomeCard(cfg: Configuration) {
        const en = cfg.language === 'en-US'
        const status = this.host.getLoginStatus()
        const mode = await this.host.getEffectiveForumMode()
        const ownerBound = Boolean(cfg.chatId && cfg.chatId > 0)

        const rows: RichTableRow[] = [
            {
                label: en ? '1. Chat Layout' : '1. 收纳模式',
                value: cfg.onboardingCompleted || ownerBound
                    ? modeDisplay(mode, en)
                    : (en ? 'Pick in Step 1 (Topics / Groups)' : '下一步可选（话题群 / 独立群）'),
            },
            {
                label: en ? '2. Telegram Account' : '2. Telegram 账号',
                value: status.tgUserLoggedIn
                    ? (en ? '✓ Connected' : '✓ 已登录')
                    : (en ? '○ Pending (User Bot)' : '○ 待登录（用于建群与收发大图）'),
            },
            {
                label: en ? '3. WeChat Account' : '3. 微信账号',
                value: status.wxLoggedIn
                    ? (en ? '✓ Connected' : '✓ 已登录')
                    : (en ? '○ Pending QR Scan' : '○ 待扫码登录'),
            },
        ]

        const title = en ? 'Welcome to WeChat2TG' : '欢迎使用 WeChat2TG'
        const subtitle = en ? '3-step guided setup' : '3 步完成初始化配置'
        const footer = ownerBound
            ? (en ? 'Tap below to configure your preferred layout and finish signing in.' : '点击下方开始向导，先选好聊天收纳方式再登录，随时可重新调整。')
            : (en ? 'Starting setup binds you as the sole owner of this bot.' : '点击「开始初始化向导」即绑定你为本机器人管理员。')

        const richHtml = buildRichTableCardHtml(rows, {title, subtitle, footer})
        const html = [
            `<b>${FormatUtils.escapeHtml(title)}</b> · ${FormatUtils.escapeHtml(subtitle)}`,
            '',
            ...rows.map(r => `${FormatUtils.escapeHtml(r.label)}：${FormatUtils.escapeHtml(r.value)}`),
            '',
            FormatUtils.escapeHtml(footer),
        ].join('\n')

        const keyboard: InlineButton[][] = [
            [{text: en ? 'Start Guided Setup' : '开始初始化向导', callback_data: 'ob:start', style: 'primary'}],
            [
                {text: en ? '中文 / Language' : 'Language · English', callback_data: 'ob:lang'},
                {text: en ? 'Help' : '命令帮助', callback_data: 'ob:open:help'},
            ],
        ]
        return {html, richHtml, reply_markup: {inline_keyboard: keyboard}}
    }

    async renderStatusDashboard(cfg: Configuration) {
        const en = cfg.language === 'en-US'
        const status = this.host.getLoginStatus()
        const mode = await this.host.getEffectiveForumMode()
        const stats = await this.host.getStats()

        const rows: RichTableRow[] = [
            {
                label: en ? 'Connections' : '连接状态',
                value: en
                    ? `TG ${status.tgUserLoggedIn ? '✓' : '○'} · WeChat ${status.wxLoggedIn ? '✓' : '○'}`
                    : `Telegram ${status.tgUserLoggedIn ? '✓ 已连' : '○ 未连'} · 微信 ${status.wxLoggedIn ? '✓ 在线' : '○ 离线'}`,
            },
            {
                label: en ? 'Chat Layout' : '收纳模式',
                value: modeDisplay(mode, en),
            },
            {
                label: en ? 'Overview' : '会话概览',
                value: en
                    ? `${stats.bindingsCount} chats · ${stats.topicsCount} topics · ${stats.blacklistCount} blocked`
                    : `${stats.bindingsCount} 个会话 · ${stats.topicsCount} 个话题 · ${stats.blacklistCount} 项黑名单`,
            },
        ]

        const title = en ? 'WeChat2TG Control Center' : 'WeChat2TG 运行状态'
        const subtitle = en ? 'Online & Ready' : '一切就绪'
        const footer = en
            ? 'Tip: Use /popout inside a topic or /fold inside a group to switch individual chats.'
            : '提示：话题内发 /popout 可单独提取独立群，独立群发 /fold 可收入话题。'

        const richHtml = buildRichTableCardHtml(rows, {title, subtitle, footer})
        const html = [
            `<b>${FormatUtils.escapeHtml(title)}</b> · ${FormatUtils.escapeHtml(subtitle)}`,
            '',
            ...rows.map(r => `${FormatUtils.escapeHtml(r.label)}：${FormatUtils.escapeHtml(r.value)}`),
            '',
            FormatUtils.escapeHtml(footer),
        ].join('\n')

        const keyboard: InlineButton[][] = [
            [
                {text: en ? 'Forum & Migration' : '话题模式与迁移', callback_data: 'ob:open:forum', style: 'primary'},
                {text: en ? 'Settings' : '程序设置', callback_data: 'ob:open:settings'},
            ],
            [
                {text: en ? 'Blacklist' : '黑名单管理', callback_data: 'ob:open:blacklist'},
                {text: en ? 'Re-run Setup' : '重新运行引导', callback_data: 'ob:step:1'},
            ],
            [{text: en ? 'Close' : '关闭', callback_data: 'ob:close'}],
        ]
        return {html, richHtml, reply_markup: {inline_keyboard: keyboard}}
    }

    async renderStep1ModeCard(cfg: Configuration) {
        const en = cfg.language === 'en-US'
        const mode = await this.host.getEffectiveForumMode()
        const locked = this.host.isEnvModeLocked()

        const lines = en
            ? [
                '<b>Step 1 / 3 · Choose Chat Layout</b>',
                '',
                '• <b>3 Categorized Forums (Recommended)</b> — Auto-organizes Contacts, Groups, and Official Accounts into 3 tidy forum supergroups. VIP chats can still pop out via /popout.',
                '• <b>Single Unified Forum</b> — Puts every WeChat conversation inside 1 "WeChat" forum.',
                '• <b>Standalone Private Groups</b> — Classic 1 Telegram group per WeChat chat (pairs nicely with 7-day auto-archive).',
                '',
                `Current: <b>${FormatUtils.escapeHtml(modeDisplay(mode, true))}</b>${locked ? ' (locked by FORUM_TOPICS_MODE)' : ''}`,
            ]
            : [
                '<b>第 1 / 3 步 · 选择聊天收纳模式</b>',
                '',
                '• <b>分类 3 话题群（推荐）</b> — 自动建「联系人 / 微信群 / 公众号」3 个总群，侧边栏干净不刷屏；重要聊天随时可用 /popout 拎成独立群共存。',
                '• <b>单一总群</b> — 所有好友、群聊、公众号全部收进 1 个「WeChat」话题群，极致精简。',
                '• <b>独立私人群组</b> — 经典模式，每个微信会话建一个独立 TG 群（可配合 7 天自动归档）。',
                '',
                `当前已选：<b>${FormatUtils.escapeHtml(modeDisplay(mode, false))}</b>${locked ? '（由环境变量 FORUM_TOPICS_MODE 锁定）' : ''}`,
            ]

        const keyboard: InlineButton[][] = []
        if (!locked) {
            keyboard.push([
                {
                    text: `${mode === 'categorized' ? '✓ ' : ''}${en ? '3 Categorized Forums (Recommended)' : '分类 3 话题群（推荐）'}`,
                    callback_data: 'ob:mode:categorized',
                },
            ])
            keyboard.push([
                {
                    text: `${mode === 'unified' ? '✓ ' : ''}${en ? 'Single Forum' : '单一总群'}`,
                    callback_data: 'ob:mode:unified',
                },
                {
                    text: `${mode === 'off' ? '✓ ' : ''}${en ? 'Standalone Groups' : '独立私人群组'}`,
                    callback_data: 'ob:mode:off',
                },
            ])
        }
        keyboard.push([
            {text: en ? 'Next: Preferences ›' : '下一步：常用偏好 ›', callback_data: 'ob:step:2', style: 'primary'},
            {text: en ? 'Skip to Login' : '直接去登录', callback_data: 'ob:step:3'},
        ])

        return {html: lines.join('\n'), reply_markup: {inline_keyboard: keyboard}}
    }

    async renderStep2PreferencesCard(cfg: Configuration) {
        const en = cfg.language === 'en-US'
        const items: Array<{key: OnboardingToggleKey; label: string; enabled: boolean}> = [
            {key: 'receivePublicAccount', label: en ? 'Official Msgs' : '接收公众号', enabled: Boolean(cfg.receivePublicAccount)},
            {key: 'autoTranscript', label: en ? 'Voice to Text' : '语音转文字', enabled: Boolean(cfg.autoTranscript)},
            {key: 'selfMessage', label: en ? 'Self Messages' : '转发自己消息', enabled: Boolean(cfg.selfMessage)},
            {key: 'autoArchive', label: en ? '7d Auto-Archive' : '7天自动归档', enabled: Boolean(cfg.autoArchive)},
        ]

        const lines = en
            ? [
                '<b>Step 2 / 3 · Common Preferences</b>',
                'Tap any toggle below to switch immediately. More options are always available in /settings.',
            ]
            : [
                '<b>第 2 / 3 步 · 常用偏好设置</b>',
                '点击下方开关即时生效，其余细节随时可发 /settings 调整。',
            ]

        const btn = (item: {key: OnboardingToggleKey; label: string; enabled: boolean}): InlineButton => ({
            text: `${item.enabled ? '✓' : '○'} ${item.label}`,
            callback_data: `ob:tog:${item.key}`,
        })

        const keyboard: InlineButton[][] = [
            [btn(items[0]), btn(items[1])],
            [btn(items[2]), btn(items[3])],
            [
                {text: en ? '‹ Back' : '‹ 上一步', callback_data: 'ob:step:1'},
                {text: en ? 'Next: Sign In ›' : '下一步：登录账号 ›', callback_data: 'ob:step:3', style: 'primary'},
            ],
        ]
        return {html: lines.join('\n'), reply_markup: {inline_keyboard: keyboard}}
    }

    async renderStep3LoginCard(cfg: Configuration) {
        const en = cfg.language === 'en-US'
        const status = this.host.getLoginStatus()
        const mode = await this.host.getEffectiveForumMode()

        const rows: RichTableRow[] = [
            {label: en ? 'Selected Mode' : '已选收纳模式', value: modeDisplay(mode, en)},
            {
                label: en ? 'Preferences' : '常用偏好',
                value: en
                    ? `Official ${cfg.receivePublicAccount ? 'On' : 'Off'} · Voice ${cfg.autoTranscript ? 'On' : 'Off'} · Auto-Archive ${cfg.autoArchive ? 'On' : 'Off'}`
                    : `公众号 ${cfg.receivePublicAccount ? '开' : '关'} · 语音转文字 ${cfg.autoTranscript ? '开' : '关'} · 7天归档 ${cfg.autoArchive ? '开' : '关'}`,
            },
            {
                label: en ? 'Telegram User Bot' : 'Telegram 账号',
                value: status.tgUserLoggedIn ? (en ? '✓ Logged in' : '✓ 已登录') : (en ? '○ Not logged in' : '○ 待登录'),
            },
            {
                label: en ? 'WeChat Account' : '微信账号',
                value: status.wxLoggedIn ? (en ? '✓ Logged in' : '✓ 已登录') : (en ? '○ Waiting QR scan' : '○ 待扫码登录'),
            },
        ]

        const title = en ? 'Step 3 / 3 · Connect Accounts' : '第 3 / 3 步 · 登录账号'
        const subtitle = status.tgUserLoggedIn && status.wxLoggedIn
            ? (en ? 'All connected' : '全部就绪')
            : !status.tgUserLoggedIn
                ? (en ? 'Next: Telegram sign-in' : '下一步：登录 Telegram 账号')
                : (en ? 'Next: WeChat QR scan' : '下一步：微信扫码登录')
        const footer = !status.tgUserLoggedIn
            ? (en ? 'After Telegram signs in, the WeChat QR code will appear automatically.' : 'Telegram 登录完成后会自动弹出微信登录二维码，全程无需重复输命令。')
            : !status.wxLoggedIn
                ? (en ? 'Tap below to receive your WeChat login QR code.' : '点击下方即可获取微信登录二维码。')
                : (en ? 'Both accounts are online — tap Finish to start chatting!' : '双端已在线，点击完成即可开始使用。')

        const richHtml = buildRichTableCardHtml(rows, {title, subtitle, footer})
        const html = [
            `<b>${FormatUtils.escapeHtml(title)}</b> · ${FormatUtils.escapeHtml(subtitle)}`,
            '',
            ...rows.map(r => `${FormatUtils.escapeHtml(r.label)}：${FormatUtils.escapeHtml(r.value)}`),
            '',
            FormatUtils.escapeHtml(footer),
        ].join('\n')

        const keyboard: InlineButton[][] = []
        if (!status.tgUserLoggedIn) {
            keyboard.push([{text: en ? 'Sign In to Telegram Account' : '开始登录 Telegram 账号', callback_data: 'ob:login:tg', style: 'primary'}])
        } else if (!status.wxLoggedIn) {
            keyboard.push([{text: en ? 'Get WeChat Login QR Code' : '获取微信登录二维码', callback_data: 'ob:login:wx', style: 'primary'}])
        } else {
            keyboard.push([{text: en ? 'Finish Setup' : '完成初始化', callback_data: 'ob:done', style: 'primary'}])
        }
        keyboard.push([
            {text: en ? '‹ Change Mode' : '‹ 修改模式', callback_data: 'ob:step:1'},
            {text: en ? 'Preferences' : '偏好设置', callback_data: 'ob:step:2'},
        ])

        return {html, richHtml, reply_markup: {inline_keyboard: keyboard}}
    }

    /**
     * Post-WeChat-login completion card:
     * - Brand-new users (onboardingCompleted=false & 0 bindings): full 1-tap mode selection card.
     * - Already-configured users after interactive QR re-login (interactive=true): concise welcome card with quick actions.
     * - Automatic session reconnect on container restart (interactive=false): quiet 1-line status without repeating buttons.
     */
    async renderWechatLoginReadyCard(options: {interactive?: boolean} = {}) {
        const interactive = options.interactive !== false
        const cfg = await this.host.getConfig()
        const en = cfg.language === 'en-US'
        const mode = await this.host.getEffectiveForumMode()
        const stats = await this.host.getStats()
        const locked = this.host.isEnvModeLocked()
        const freshUnconfigured = !cfg.onboardingCompleted && stats.bindingsCount === 0 && stats.topicsCount === 0

        if (freshUnconfigured && !locked) {
            const lines = en
                ? [
                    '<b>WeChat Connected!</b>',
                    'Pick how new WeChat chats should be organized in Telegram (you can change or migrate anytime via /forum):',
                    '',
                    `Current: <b>${FormatUtils.escapeHtml(modeDisplay(mode, true))}</b>`,
                ]
                : [
                    '<b>微信客户端登录成功！</b>',
                    '首次使用可顺手选一下新消息的收纳模式（随时可在 /forum 切换与双向迁移）：',
                    '',
                    `当前模式：<b>${FormatUtils.escapeHtml(modeDisplay(mode, false))}</b>`,
                ]
            const keyboard: InlineButton[][] = [
                [
                    {
                        text: `${mode === 'categorized' ? '✓ ' : ''}${en ? '3 Forums (Rec.)' : '分类 3 话题群（推荐）'}`,
                        callback_data: 'ob:quickmode:categorized',
                        ...(mode === 'off' ? {style: 'primary' as const} : {}),
                    },
                ],
                [
                    {text: `${mode === 'unified' ? '✓ ' : ''}${en ? 'Single Forum' : '单一总群'}`, callback_data: 'ob:quickmode:unified'},
                    {text: `${mode === 'off' ? '✓ ' : ''}${en ? 'Standalone Groups' : '独立私人群组'}`, callback_data: 'ob:quickmode:off'},
                ],
                [
                    {text: en ? 'Settings' : '程序设置', callback_data: 'ob:open:settings'},
                    {text: en ? 'Done' : '保持当前并关闭', callback_data: 'ob:done'},
                ],
            ]
            return {html: lines.join('\n'), reply_markup: {inline_keyboard: keyboard}}
        }

        if (!interactive) {
            const html = en
                ? `🟢 <b>Service reconnected</b> · WeChat &amp; Telegram online (${FormatUtils.escapeHtml(modeShort(mode, true))})`
                : `🟢 <b>服务已重新上线</b> · 微信与 Telegram 已恢复连接（${FormatUtils.escapeHtml(modeShort(mode, false))}）`
            return {html}
        }

        const lines = en
            ? [
                '<b>WeChat Connected!</b>',
                `Chat layout: <b>${FormatUtils.escapeHtml(modeShort(mode, true))}</b>`,
            ]
            : [
                '<b>微信客户端登录成功！</b>',
                `当前收纳模式：<b>${FormatUtils.escapeHtml(modeShort(mode, false))}</b>`,
            ]
        const keyboard: InlineButton[][] = [
            [
                {text: en ? 'Forum & Migration' : '话题模式', callback_data: 'ob:open:forum'},
                {text: en ? 'Settings' : '设置', callback_data: 'ob:open:settings'},
                {text: en ? 'Blacklist' : '黑名单', callback_data: 'ob:open:blacklist'},
            ],
        ]
        return {html: lines.join('\n'), reply_markup: {inline_keyboard: keyboard}}
    }

    async handleCallback(ctx: Context, data: string): Promise<void> {
        const auth = await this.isAuthorized(ctx)
        if (!auth.ok) {
            await ctx.answerCbQuery('仅机器人管理员可操作。', {show_alert: true}).catch(() => undefined)
            return
        }
        const cfg = auth.cfg
        const en = cfg.language === 'en-US'
        const action = String(data || '').slice(3)

        if (action === 'close') {
            await ctx.answerCbQuery().catch(() => undefined)
            await dismissRichCard(ctx)
            return
        }

        if (action === 'start') {
            await this.ensureOwnerBound(ctx, cfg)
            const card = await this.renderStep1ModeCard(cfg)
            await deliverRichCard(ctx, card, {edit: true})
            await ctx.answerCbQuery(en ? 'Setup started' : '已绑定管理员，请选择模式').catch(() => undefined)
            return
        }

        if (action === 'lang') {
            const nextLang: Language = cfg.language === 'en-US' ? 'zh-CN' : 'en-US'
            cfg.language = nextLang
            await this.host.saveConfig(cfg)
            this.host.setLanguage(nextLang)
            const status = this.host.getLoginStatus()
            const card = status.tgUserLoggedIn && status.wxLoggedIn
                ? await this.renderStatusDashboard(cfg)
                : await this.renderWelcomeCard(cfg)
            await deliverRichCard(ctx, card, {edit: true})
            await ctx.answerCbQuery(nextLang === 'en-US' ? 'Switched to English' : '已切换为中文').catch(() => undefined)
            return
        }

        if (action === 'step:1') {
            await this.ensureOwnerBound(ctx, cfg)
            const card = await this.renderStep1ModeCard(cfg)
            await deliverRichCard(ctx, card, {edit: true})
            await ctx.answerCbQuery().catch(() => undefined)
            return
        }

        if (action === 'step:2') {
            await this.ensureOwnerBound(ctx, cfg)
            const card = await this.renderStep2PreferencesCard(cfg)
            await deliverRichCard(ctx, card, {edit: true})
            await ctx.answerCbQuery().catch(() => undefined)
            return
        }

        if (action === 'step:3') {
            await this.ensureOwnerBound(ctx, cfg)
            const card = await this.renderStep3LoginCard(cfg)
            await deliverRichCard(ctx, card, {edit: true})
            await ctx.answerCbQuery().catch(() => undefined)
            return
        }

        if (action.startsWith('mode:') || action.startsWith('quickmode:')) {
            const isQuick = action.startsWith('quickmode:')
            const nextMode = action.slice(isQuick ? 10 : 5) as ForumTopicsMode
            if (!['off', 'categorized', 'unified'].includes(nextMode)) {
                await ctx.answerCbQuery('无效模式').catch(() => undefined)
                return
            }
            if (this.host.isEnvModeLocked()) {
                await ctx.answerCbQuery(en ? 'Locked by FORUM_TOPICS_MODE' : '当前由环境变量 FORUM_TOPICS_MODE 锁定', {show_alert: true}).catch(() => undefined)
                return
            }
            await this.ensureOwnerBound(ctx, cfg)
            cfg.forumTopicsMode = nextMode
            if (isQuick) cfg.onboardingCompleted = true
            await this.host.saveConfig(cfg)
            if (isQuick) {
                const card = await this.renderStatusDashboard(cfg)
                await deliverRichCard(ctx, card, {edit: true})
                await ctx.answerCbQuery(en ? `Mode saved: ${modeShort(nextMode, true)}` : `已设为${modeShort(nextMode, false)}`).catch(() => undefined)
            } else {
                const card = await this.renderStep1ModeCard(cfg)
                await deliverRichCard(ctx, card, {edit: true})
                await ctx.answerCbQuery(en ? `Selected ${modeShort(nextMode, true)}` : `已选择${modeShort(nextMode, false)}`).catch(() => undefined)
            }
            return
        }

        if (action.startsWith('tog:')) {
            const field = action.slice(4) as OnboardingToggleKey
            if (!['receivePublicAccount', 'autoTranscript', 'selfMessage', 'autoArchive'].includes(field)) {
                await ctx.answerCbQuery().catch(() => undefined)
                return
            }
            await this.ensureOwnerBound(ctx, cfg)
            cfg[field] = !cfg[field]
            await this.host.saveConfig(cfg)
            const card = await this.renderStep2PreferencesCard(cfg)
            await deliverRichCard(ctx, card, {edit: true})
            await ctx.answerCbQuery(cfg[field] ? (en ? 'Enabled' : '已开启') : (en ? 'Disabled' : '已关闭')).catch(() => undefined)
            return
        }

        if (action === 'login:tg') {
            await this.ensureOwnerBound(ctx, cfg)
            cfg.onboardingCompleted = true
            await this.host.saveConfig(cfg)
            await deliverRichCard(ctx, {
                html: en
                    ? '<b>Step 3 / 3 · Signing in to Telegram…</b>\nFollow the prompt below to enter your phone number and verification code. Your WeChat login QR code will appear automatically once Telegram connects.'
                    : '<b>第 3 / 3 步 · 正在启动 Telegram 账号登录…</b>\n请按下方提示依次输入手机号与验证码（若开启两步验证再输入密码）；登录成功后会自动弹出微信扫码二维码。',
                reply_markup: {inline_keyboard: []},
            }, {edit: true})
            await ctx.answerCbQuery(en ? 'Starting Telegram login…' : '正在启动 Telegram 登录…').catch(() => undefined)
            this.host.startTgUserLogin()
            return
        }

        if (action === 'login:wx') {
            await this.ensureOwnerBound(ctx, cfg)
            cfg.onboardingCompleted = true
            await this.host.saveConfig(cfg)
            await deliverRichCard(ctx, {
                html: en
                    ? '<b>Step 3 / 3 · Fetching WeChat QR Code…</b>\nPlease open WeChat on your phone and scan the QR code that appears below.'
                    : '<b>第 3 / 3 步 · 正在获取微信登录二维码…</b>\n请打开手机微信扫描下方即将发送的二维码确认登录。',
                reply_markup: {inline_keyboard: []},
            }, {edit: true})
            await ctx.answerCbQuery(en ? 'Fetching WeChat QR…' : '正在获取微信二维码…').catch(() => undefined)
            this.host.startWechatLogin()
            return
        }

        if (action === 'done') {
            await this.ensureOwnerBound(ctx, cfg)
            cfg.onboardingCompleted = true
            await this.host.saveConfig(cfg)
            const card = await this.renderStatusDashboard(cfg)
            await deliverRichCard(ctx, card, {edit: true})
            await ctx.answerCbQuery(en ? 'Setup completed!' : '初始化完成！').catch(() => undefined)
            return
        }

        if (action.startsWith('open:')) {
            const panel = action.slice(5) as 'forum' | 'settings' | 'blacklist' | 'help'
            await ctx.answerCbQuery().catch(() => undefined)
            await this.host.openSubPanel(ctx, panel)
            return
        }

        await ctx.answerCbQuery().catch(() => undefined)
    }
}
