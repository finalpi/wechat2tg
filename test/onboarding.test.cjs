/* eslint-disable @typescript-eslint/no-var-requires */
const test = require('node:test')
const assert = require('node:assert/strict')

const {TelegramOnboardingHandler} = require('../dist/service/TelegramOnboardingHandler')

function createHarness(initial = {}) {
    let cfg = {
        id: 1,
        chatId: 0,
        botId: 999,
        compression: true,
        useFileHelper: true,
        receivePublicAccount: true,
        emojiPicture: false,
        selfMessage: true,
        syncWechat: true,
        deleteAvatarNotices: false,
        deleteTitleNotices: false,
        autoTranscript: true,
        botUiEmoji: true,
        autoArchive: false,
        forumTopicsMode: 'off',
        onboardingCompleted: false,
        onlyReceiveOfficialNotify: false,
        language: 'zh-CN',
        aiContextLimit: 20,
        ...initial.cfg,
    }
    const state = {
        envLocked: Boolean(initial.envLocked),
        tgUserLoggedIn: Boolean(initial.tgUserLoggedIn),
        wxLoggedIn: Boolean(initial.wxLoggedIn),
        stats: {bindingsCount: 0, topicsCount: 0, blacklistCount: 0, ...(initial.stats || {})},
        ownerBound: [],
        miniAppConfigured: [],
        langs: [],
        startedTgLogin: 0,
        startedWxLogin: 0,
        openedPanels: [],
        apiCalls: [],
        replies: [],
        cbAnswers: [],
    }
    const handler = new TelegramOnboardingHandler({
        getConfig: async () => cfg,
        saveConfig: async next => { cfg = {...next}; return cfg },
        isEnvModeLocked: () => state.envLocked,
        getEffectiveForumMode: async () => cfg.forumTopicsMode,
        getLoginStatus: () => ({tgUserLoggedIn: state.tgUserLoggedIn, wxLoggedIn: state.wxLoggedIn}),
        getStats: async () => ({...state.stats}),
        configureMiniAppMenu: async id => { state.miniAppConfigured.push(id) },
        setLanguage: lang => { state.langs.push(lang) },
        onOwnerBound: id => { state.ownerBound.push(id) },
        startTgUserLogin: () => { state.startedTgLogin++ },
        startWechatLogin: () => { state.startedWxLogin++ },
        openSubPanel: async (_ctx, panel) => { state.openedPanels.push(panel) },
    })
    const makeCtx = (opts = {}) => {
        const chatId = opts.chatId ?? 42
        const chatType = opts.chatType ?? 'private'
        const userId = opts.userId ?? 42
        const msgId = opts.messageId ?? 800
        return {
            chat: {id: chatId, type: chatType},
            from: {id: userId},
            message: opts.isCallback ? undefined : {message_id: msgId},
            callbackQuery: opts.isCallback ? {message: {message_id: msgId, chat: {id: chatId}}} : undefined,
            telegram: {
                callApi: async (method, payload) => {
                    state.apiCalls.push({method, payload})
                    return {message_id: payload.message_id || msgId}
                },
            },
            reply: async text => { state.replies.push(text); return {message_id: 801} },
            answerCbQuery: async text => { state.cbAnswers.push(text || '') },
        }
    }
    const lastHtml = () => {
        const last = state.apiCalls.at(-1)
        return last?.payload?.rich_message?.html || last?.payload?.text || ''
    }
    const lastButtons = () => state.apiCalls.at(-1)?.payload?.reply_markup?.inline_keyboard?.flat() || []
    return {handler, state, getCfg: () => cfg, makeCtx, lastHtml, lastButtons}
}

test('First-time user /start wizard guides mode choice, preferences, owner binding, and chained TG -> WeChat login', async () => {
    const h = createHarness()

    // 1. /start in group chat is rejected politely
    await h.handler.handleStart(h.makeCtx({chatId: -1001, chatType: 'supergroup'}))
    assert.match(h.state.replies.at(-1), /私聊/)

    // 2. Fresh user /start shows welcome card with 3-step checklist & primary CTA ob:start
    await h.handler.handleStart(h.makeCtx())
    assert.match(h.lastHtml(), /欢迎使用 WeChat2TG/)
    assert.ok(h.lastButtons().some(b => b.callback_data === 'ob:start' && b.style === 'primary'))
    assert.equal(h.getCfg().chatId, 0)

    // 3. Language toggle works seamlessly before login
    await h.handler.handleCallback(h.makeCtx({isCallback: true}), 'ob:lang')
    assert.equal(h.getCfg().language, 'en-US')
    assert.match(h.lastHtml(), /Welcome to WeChat2TG/)
    await h.handler.handleCallback(h.makeCtx({isCallback: true}), 'ob:lang')
    assert.equal(h.getCfg().language, 'zh-CN')

    // 4. Clicking ob:start binds owner chatId, configures MiniApp menu, and opens Step 1 (Mode choice)
    await h.handler.handleCallback(h.makeCtx({isCallback: true}), 'ob:start')
    assert.equal(h.getCfg().chatId, 42)
    assert.deepEqual(h.state.ownerBound, [42])
    assert.deepEqual(h.state.miniAppConfigured, [42])
    assert.match(h.lastHtml(), /选择聊天收纳模式/)

    // 5. Non-owner is blocked once owner is bound
    await h.handler.handleStart(h.makeCtx({chatId: 99, userId: 99}))
    assert.match(h.state.replies.at(-1), /已绑定管理员/)

    // 6. Select categorized 3-forum mode in Step 1
    await h.handler.handleCallback(h.makeCtx({isCallback: true}), 'ob:mode:categorized')
    assert.equal(h.getCfg().forumTopicsMode, 'categorized')
    assert.ok(h.lastButtons().some(b => b.callback_data === 'ob:mode:categorized' && b.text.startsWith('✓')))

    // 7. Step 2: toggle preferences (enable 7-day auto-archive, disable official messages)
    await h.handler.handleCallback(h.makeCtx({isCallback: true}), 'ob:step:2')
    assert.match(h.lastHtml(), /常用偏好设置/)
    await h.handler.handleCallback(h.makeCtx({isCallback: true}), 'ob:tog:autoArchive')
    await h.handler.handleCallback(h.makeCtx({isCallback: true}), 'ob:tog:receivePublicAccount')
    assert.equal(h.getCfg().autoArchive, true)
    assert.equal(h.getCfg().receivePublicAccount, false)

    // 8. Step 3: shows TG User Bot login CTA first, then triggers login & marks onboardingCompleted
    await h.handler.handleCallback(h.makeCtx({isCallback: true}), 'ob:step:3')
    assert.ok(h.lastButtons().some(b => b.callback_data === 'ob:login:tg' && b.style === 'primary'))
    await h.handler.handleCallback(h.makeCtx({isCallback: true}), 'ob:login:tg')
    assert.equal(h.state.startedTgLogin, 1)
    assert.equal(h.getCfg().onboardingCompleted, true)

    // 9. Once TG is logged in, Step 3 switches CTA to WeChat QR code
    h.state.tgUserLoggedIn = true
    await h.handler.handleCallback(h.makeCtx({isCallback: true}), 'ob:step:3')
    assert.ok(h.lastButtons().some(b => b.callback_data === 'ob:login:wx' && b.style === 'primary'))
    await h.handler.handleCallback(h.makeCtx({isCallback: true}), 'ob:login:wx')
    assert.equal(h.state.startedWxLogin, 1)
})

test('Returning users see Control Center dashboard on /start; fresh /login bypass still gets quick mode card after WeChat connects', async () => {
    // 1. Fresh user bypassed /start via /login directly (onboardingCompleted=false, 0 bindings)
    const fresh = createHarness({cfg: {chatId: 42, onboardingCompleted: false}, tgUserLoggedIn: true, wxLoggedIn: true})
    const readyCard = await fresh.handler.renderWechatLoginReadyCard()
    assert.match(readyCard.html, /首次使用可顺手选一下/)
    assert.ok(readyCard.reply_markup.inline_keyboard.flat().some(b => b.callback_data === 'ob:quickmode:categorized'))

    // Clicking quick mode saves mode, marks onboardingCompleted=true, and shows Control Center
    await fresh.handler.handleCallback(fresh.makeCtx({isCallback: true}), 'ob:quickmode:categorized')
    assert.equal(fresh.getCfg().forumTopicsMode, 'categorized')
    assert.equal(fresh.getCfg().onboardingCompleted, true)
    assert.match(fresh.lastHtml(), /运行状态/)

    // 2. Returning user with existing bindings gets concise WeChat connected card on interactive QR re-login
    const returning = createHarness({
        cfg: {chatId: 42, onboardingCompleted: false, forumTopicsMode: 'unified'},
        tgUserLoggedIn: true,
        wxLoggedIn: true,
        stats: {bindingsCount: 12, topicsCount: 10, blacklistCount: 2},
    })
    const conciseCard = await returning.handler.renderWechatLoginReadyCard({interactive: true})
    assert.match(conciseCard.html, /单一总群/)
    assert.ok(!conciseCard.reply_markup.inline_keyboard.flat().some(b => b.callback_data?.startsWith('ob:quickmode:')))

    // 3. Automatic restart/reconnect (interactive=false) sends a quiet 1-line status without button spam or mode suffix
    const reconnectCard = await returning.handler.renderWechatLoginReadyCard({interactive: false})
    assert.match(reconnectCard.html, /服务已重新上线/)
    assert.doesNotMatch(reconnectCard.html, /单一总群/)
    assert.equal(reconnectCard.reply_markup, undefined)

    await returning.handler.handleStart(returning.makeCtx())
    assert.match(returning.lastHtml(), /12 个会话 · 10 个话题 · 2 项黑名单/)
    await returning.handler.handleCallback(returning.makeCtx({isCallback: true}), 'ob:open:blacklist')
    assert.deepEqual(returning.state.openedPanels, ['blacklist'])
})
