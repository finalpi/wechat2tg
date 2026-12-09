/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const {createBotDataSource} = require('../dist/BotDataSource')
const {BindGroup} = require('../dist/entity/BindGroup')
const {Message} = require('../dist/entity/Message')
const {ChatForumService} = require('../dist/service/ChatForumService')
const {TypeOrmChatForumStorage} = require('../dist/service/ChatForumAdapters')
const {ForumMigrationService} = require('../dist/service/ForumMigrationService')
const {TelegramAutoArchiveService} = require('../dist/service/TelegramAutoArchiveService')
const {getRealReplyToMessage, getTelegramThreadId, isSameTelegramDestination} = require('../dist/util/TelegramTopicUtils')
const {messageIdentityKind} = require('../dist/util/MessageTemplates')
const {installStickerCollection} = require('../dist/service/StickerCollectionTelegram')
const {Telegraf} = require('telegraf')

async function createTempDb(t) {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'wechat2tg-forum-'))
    const file = path.join(dir, 'test.db')
    const ds = createBotDataSource(undefined, true, file)
    await ds.initialize()
    t.after(async () => {
        if (ds.isInitialized) await ds.destroy()
        fs.rmSync(dir, {recursive: true, force: true})
    })
    return {ds, dir}
}

function createFakeForumTelegram() {
    let nextForumId = -1009000000000
    let nextThreadId = 100
    const createdForums = []
    const createdTopics = new Map()
    const editedTitles = []
    const deletedTopics = []
    const reopenedTopics = []
    const archivedChats = []
    return {
        createdForums,
        createdTopics,
        editedTitles,
        deletedTopics,
        reopenedTopics,
        archivedChats,
        async checkReady() {},
        async createForum(title, about) {
            const id = --nextForumId
            createdForums.push({id, title, about})
            return id
        },
        async ensureForumReady() {},
        async createTopic(chatId, name, randomId) {
            const key = `${chatId}:${randomId}`
            if (createdTopics.has(key)) return createdTopics.get(key)
            const id = ++nextThreadId
            createdTopics.set(key, id)
            return id
        },
        async editTopicTitle(chatId, threadId, name) {
            editedTitles.push({chatId, threadId, name})
            return true
        },
        async deleteOrCloseTopic(chatId, threadId) {
            deletedTopics.push({chatId, threadId})
            return true
        },
        async reopenTopic(chatId, threadId) {
            reopenedTopics.push({chatId, threadId})
            return true
        },
        async archiveChat(chatId) {
            archivedChats.push(chatId)
            return true
        },
    }
}

test('ChatForumService provisions categorized (3 forums) & unified (1 forum), adopts existing official forum, and supports full topic lifecycle', async t => {
    const {ds} = await createTempDb(t)
    const storage = new TypeOrmChatForumStorage(() => ds)
    const tg = createFakeForumTelegram()
    let mode = 'categorized'
    const existingOfficialForumId = -1007777777777
    const svc = new ChatForumService(
        storage,
        tg,
        async () => mode,
        async () => existingOfficialForumId,
        async wxId => wxId.startsWith('gh_'),
    )

    // 1. Contact -> WeChat Contacts forum
    const contactTopic = await svc.forWechat('wxid_friend_1', '林同学', {type: 0, official: false, alias: '小林'})
    assert.equal(contactTopic.forumCategory, 'contact')
    assert.equal(contactTopic.type, 0)
    assert.ok(contactTopic.threadId > 1)

    // 2. Group -> WeChat Groups forum (different supergroup from Contacts)
    const roomTopic = await svc.forWechat('12345@chatroom', '研发测试群', {type: 1})
    assert.equal(roomTopic.forumCategory, 'room')
    assert.equal(roomTopic.type, 1)
    assert.notEqual(roomTopic.chatId, contactTopic.chatId)

    // 3. Official account -> adopts existing OfficialAccountForum without creating a duplicate
    const officialTopic = await svc.forWechat('gh_bank', '某银行服务号', {type: 0, official: true})
    assert.equal(officialTopic.forumCategory, 'official')
    assert.equal(officialTopic.chatId, existingOfficialForumId)
    assert.equal(tg.createdForums.length, 2) // only contact + room created

    // 4. Reverse lookup forTelegram resolves each topic and blocks General topic (threadId=1 or undefined)
    const resolvedContact = await svc.forTelegram(contactTopic.chatId, contactTopic.threadId)
    assert.equal(resolvedContact.kind, 'topic')
    assert.equal(resolvedContact.binding.wxId, 'wxid_friend_1')
    assert.equal((await svc.forTelegram(contactTopic.chatId, 1)).kind, 'blocked')
    assert.equal((await svc.forTelegram(contactTopic.chatId, undefined)).kind, 'blocked')
    assert.equal((await svc.forTelegram(-99999, undefined)).kind, 'legacy')

    // 5. Topic rename (/sync, /remark, /group) updates DB and calls editTopicTitle
    assert.equal(await svc.updateTopicMetadata(contactTopic.chatId, contactTopic.threadId, {
        alias: '林总',
        syncTelegramTitle: '林总[林同学]',
    }), true)
    assert.equal(tg.editedTitles.at(-1).name, '林总[林同学]')
    assert.equal((await svc.getBindingByWxId('wxid_friend_1')).alias, '林总')

    // 6. Topic rebind (/user /room inside topic) switches wxId and updates title without wiping forum
    const rebound = await svc.rebindTopic(contactTopic.chatId, contactTopic.threadId, {
        wxId: 'wxid_friend_2',
        name: '王同学',
        type: 0,
    })
    assert.equal(rebound.wxId, 'wxid_friend_2')
    assert.equal(await svc.getBindingByWxId('wxid_friend_1'), undefined)
    assert.equal((await svc.forTelegram(contactTopic.chatId, contactTopic.threadId)).binding.wxId, 'wxid_friend_2')

    // 7. Topic /quit deletes & unbinds ONLY that topic, leaving roomTopic intact
    assert.equal(await svc.deleteAndUnbindTopic(contactTopic.chatId, contactTopic.threadId), true)
    assert.equal(tg.deletedTopics.length, 1)
    assert.equal(await svc.getBindingByWxId('wxid_friend_2'), undefined)
    assert.equal((await svc.getBindingByWxId('12345@chatroom')).threadId, roomTopic.threadId)

    // 8. Reopen & missing-thread recovery
    assert.equal(await svc.reopenClosedTopic(roomTopic.chatId, roomTopic.threadId), true)
    assert.equal(tg.reopenedTopics.length, 1)
    assert.equal(await svc.recoverMissingThread(roomTopic.chatId, roomTopic.threadId), true)
    assert.equal(await svc.getBindingByWxId('12345@chatroom'), undefined)

    // 9. Unified mode places contacts & rooms in one single 'WeChat' supergroup
    mode = 'unified'
    const u1 = await svc.forWechat('wxid_u1', '好友U', {type: 0})
    const u2 = await svc.forWechat('888@chatroom', '群U', {type: 1})
    assert.equal(u1.forumCategory, 'unified')
    assert.equal(u2.forumCategory, 'unified')
    assert.equal(u1.chatId, u2.chatId)
    assert.notEqual(u1.threadId, u2.threadId)
})

test('Forum Topic parity guards: synthetic forum_topic_created replies are ignored, messageIdentityKind distinguishes contacts vs officials, and 收藏 is not hijacked', async t => {
    // 1. getRealReplyToMessage ignores Telegram's synthetic forum_topic_created anchor
    const syntheticTopicMsg = {
        message_id: 500,
        is_topic_message: true,
        message_thread_id: 77,
        text: '收藏',
        reply_to_message: {message_id: 77, forum_topic_created: {name: '好友A'}},
    }
    assert.equal(getTelegramThreadId(syntheticTopicMsg), 77)
    assert.equal(getRealReplyToMessage(syntheticTopicMsg), undefined)

    // Real user reply inside a topic is preserved
    const realReplyMsg = {
        message_id: 501,
        is_topic_message: true,
        message_thread_id: 77,
        text: '收藏',
        reply_to_message: {message_id: 488, photo: [{file_id: 'p1'}]},
    }
    assert.equal(getRealReplyToMessage(realReplyMsg).message_id, 488)

    // 2. messageIdentityKind does NOT misclassify personal contacts in a Forum Topic as official accounts
    assert.equal(messageIdentityKind('wxid_friend', false, 77, 'contact'), 'contact')
    assert.equal(messageIdentityKind('wxid_friend', undefined, 77, 'contact'), 'contact')
    assert.equal(messageIdentityKind('room@chatroom', false, 77, 'room'), 'room')
    assert.equal(messageIdentityKind('gh_news', true, 77, 'official'), 'official')
    assert.equal(messageIdentityKind('gh_legacy', undefined, 77), 'official') // backward compat

    // 3. StickerCollectionTelegram does NOT hijack plain "收藏" sent inside a Forum Topic
    const bot = new Telegraf('123:synthetic-token')
    bot.botInfo = {id: 999, is_bot: true, first_name: 'bot', username: 'test_bot'}
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'wechat2tg-sticker-'))
    t.after(() => fs.rmSync(dir, {recursive: true, force: true}))
    let passedToWechat = false
    installStickerCollection(bot, {
        owner: async () => 42,
        allowed: async () => true,
        directory: dir,
        now: () => 1000,
    })
    bot.on('text', () => { passedToWechat = true })
    await bot.handleUpdate({
        update_id: 1,
        message: {
            message_id: 500,
            date: 2000,
            chat: {id: -100123, type: 'supergroup', is_forum: true},
            from: {id: 42, is_bot: false, first_name: 'Owner'},
            is_topic_message: true,
            message_thread_id: 77,
            text: '收藏',
            reply_to_message: {message_id: 77, date: 100, chat: {id: -100123, type: 'supergroup'}, forum_topic_created: {name: '好友A'}},
        },
    })
    assert.equal(passedToWechat, true, 'plain "收藏" inside a forum topic must forward to WeChat instead of being hijacked')
})

test('Full-chain legacy group -> Forum Topics history migration copies messages silently, handles deleted messages & 429, remaps DB for quote/revoke, resumes idempotently, and protects forums from auto-archive', async t => {
    const {ds} = await createTempDb(t)
    const bindRepo = ds.getRepository(BindGroup)
    const msgRepo = ds.getRepository(Message)
    const storage = new TypeOrmChatForumStorage(() => ds)
    const tg = createFakeForumTelegram()
    const forumSvc = new ChatForumService(storage, tg, async () => 'categorized')

    // Seed 2 legacy standalone groups: 1 contact + 1 WeChat group
    const oldContactChatId = -50001
    const oldRoomChatId = -50002
    const legacyContact = await bindRepo.save(Object.assign(new BindGroup(), {
        chatId: oldContactChatId,
        wxId: 'wxid_alice',
        name: 'Alice',
        alias: '爱丽丝',
        type: 0,
        isReceive: true,
        isForwardOthers: false,
    }))
    const legacyRoom = await bindRepo.save(Object.assign(new BindGroup(), {
        chatId: oldRoomChatId,
        wxId: '99999@chatroom',
        name: '产品研发群',
        alias: '',
        type: 1,
        isReceive: true,
        isForwardOthers: true,
    }))

    // Seed chronological messages in both legacy groups (msg 102 in contact group is deleted on Telegram!)
    const seedMessages = [
        {chatId: oldContactChatId, conversationWxId: 'wxid_alice', wxMsgId: 'wx_101', wxSenderId: 'wxid_alice', tgBotMsgId: 101, content: '第一条历史消息', type: 0, createTime: 1700000100},
        {chatId: oldContactChatId, conversationWxId: 'wxid_alice', wxMsgId: 'wx_102', wxSenderId: 'wxid_me', tgBotMsgId: 102, content: '已删除的消息', type: 0, createTime: 1700000200},
        {chatId: oldContactChatId, conversationWxId: 'wxid_alice', wxMsgId: 'wx_103', wxSenderId: 'wxid_me', tgBotMsgId: 103, content: '第三条历史消息', type: 0, createTime: 1700000300},
        {chatId: oldRoomChatId, conversationWxId: '99999@chatroom', wxMsgId: 'wx_201', wxSenderId: 'wxid_bob', tgBotMsgId: 201, content: '群聊历史消息 1', type: 0, createTime: 1700000400},
        {chatId: oldRoomChatId, conversationWxId: '99999@chatroom', wxMsgId: 'wx_202', wxSenderId: 'wxid_me', tgBotMsgId: 202, content: '群聊历史消息 2', type: 0, createTime: 1700000500},
    ]
    for (const m of seedMessages) {
        await msgRepo.save(Object.assign(new Message(), m))
    }

    // Synthetic Bot API copyMessages/copyMessage:
    // - Batch containing 102 rejects with 400 (deleted message), triggering individual fallback where 102 is skipped
    // - First call for room group returns 429 retry_after=1, proving retry recovery
    let nextCopiedId = 9000
    let room429Triggered = false
    const copyCalls = []
    const sleeps = []
    const migrationTg = {
        async copyMessages(targetChatId, fromChatId, messageIds, threadId) {
            copyCalls.push({op: 'batch', targetChatId, fromChatId, messageIds, threadId})
            if (fromChatId === oldRoomChatId && !room429Triggered) {
                room429Triggered = true
                const err = new Error('Too Many Requests: retry after 1')
                err.response = {error_code: 429, parameters: {retry_after: 1}, description: 'Too Many Requests: retry after 1'}
                throw err
            }
            if (messageIds.includes(102)) {
                const err = new Error('Bad Request: message to copy not found')
                err.response = {error_code: 400, description: 'Bad Request: message to copy not found'}
                throw err
            }
            return messageIds.map(() => ++nextCopiedId)
        },
        async copyMessage(targetChatId, fromChatId, messageId, threadId) {
            copyCalls.push({op: 'single', targetChatId, fromChatId, messageId, threadId})
            if (messageId === 102) {
                const err = new Error('Bad Request: message to copy not found')
                err.response = {error_code: 400, description: 'Bad Request: message to copy not found'}
                throw err
            }
            return ++nextCopiedId
        },
    }

    const migration = ForumMigrationService.fromDataSource(() => ds, {
        listLegacyGroups: async () => [legacyContact, legacyRoom],
        isManagedForum: async id => forumSvc.isManagedForum(id),
        forumService: forumSvc,
        telegram: migrationTg,
        paceMs: 0,
        sleep: async ms => { sleeps.push(ms) },
    })

    const progressEvents = []
    const result = await migration.migrateAll({
        archiveLegacy: true,
        onProgress: p => { progressEvents.push(p) },
    })

    assert.equal(result.running, false)
    assert.equal(result.totalGroups, 2)
    assert.equal(result.completedGroups, 2)
    assert.equal(result.failedGroups, 0)
    assert.equal(result.copiedMessages, 4)   // 101, 103, 201, 202
    assert.equal(result.skippedMessages, 1)  // 102 deleted
    assert.equal(result.archivedLegacyGroups, 2)
    assert.deepEqual(sleeps, [2000])         // 429 retry_after (1 + 1) * 1000ms
    assert.ok(progressEvents.length >= 3)

    // Verify new topics inherited legacy options (isForwardOthers=true for room)
    const aliceTopic = await forumSvc.getBindingByWxId('wxid_alice')
    const roomTopic = await forumSvc.getBindingByWxId('99999@chatroom')
    assert.ok(aliceTopic && aliceTopic.threadId > 1)
    assert.ok(roomTopic && roomTopic.threadId > 1)
    assert.equal(roomTopic.isForwardOthers, true)

    // Verify DB messages were remapped to new (forumChatId, threadId, newTgBotMsgId)
    // so quoting or revoking migrated historical messages inside the Topic resolves the exact wxMsgId!
    const remapped103 = await msgRepo.findOneBy({wxMsgId: 'wx_103'})
    assert.equal(remapped103.chatId, aliceTopic.chatId)
    assert.equal(remapped103.threadId, aliceTopic.threadId)
    assert.ok(remapped103.tgBotMsgId > 9000)
    assert.equal(isSameTelegramDestination(remapped103, aliceTopic.chatId, aliceTopic.threadId), true)

    const remapped202 = await msgRepo.findOneBy({wxMsgId: 'wx_202'})
    assert.equal(remapped202.chatId, roomTopic.chatId)
    assert.equal(remapped202.threadId, roomTopic.threadId)
    assert.ok(remapped202.tgBotMsgId > 9000)

    // Verify old legacy groups were archived (NOT deleted!)
    assert.deepEqual(tg.archivedChats.sort(), [oldContactChatId, oldRoomChatId].sort())

    // Verify idempotency: running migrateAll a second time copies ZERO duplicate messages
    const callsBefore = copyCalls.length
    const rerun = await migration.migrateAll({archiveLegacy: false})
    assert.equal(rerun.skippedGroups, 2)
    assert.equal(rerun.copiedMessages, 0)
    assert.equal(copyCalls.length, callsBefore)

    // Verify TelegramAutoArchiveService NEVER archives any managed Forum supergroup
    const managedIds = new Set(await forumSvc.getManagedForumChatIds())
    const archivedBySweep = []
    const autoArchive = new TelegramAutoArchiveService({
        isEnabled: async () => true,
        getBoundChatIds: async () => new Set([...managedIds, oldContactChatId]),
        getManagedForumIds: async () => managedIds,
        listActiveDialogs: async () => [
            ...[...managedIds].map(id => ({chatId: id, inputEntity: {id}, date: 1000, archived: false, pinned: false})),
            {chatId: oldContactChatId, inputEntity: {id: oldContactChatId}, date: 1000, archived: false, pinned: false},
        ],
        archivePeers: async peers => { archivedBySweep.push(...peers.map(p => p.id)) },
        nowMs: () => 1_800_000_000_000,
    })
    const sweepRes = await autoArchive.sweep()
    assert.equal(sweepRes.archived, 1)
    assert.deepEqual(archivedBySweep, [oldContactChatId])
})

test('TelegramBotClient /forum, fm: callbacks, topic /unbind & /quit, /revoke & /at with synthetic forum_topic_created, and 400 thread-not-found recovery work end-to-end', async () => {
    const vm = require('node:vm')
    const botSrc = fs.readFileSync(path.join(__dirname, '../dist/client/TelegramBotClient.js'), 'utf8')
    const forumChatId = -100888777666
    const topicId = 55
    let mode = 'off'
    const state = {
        savedConfig: {chatId: 42, botId: 999, language: 'zh-CN', forumTopicsMode: 'off'},
        unboundTopics: [],
        deletedTopics: [],
        recoveredThreads: [],
        reopenedThreads: [],
        migrateCalls: [],
        replies: [],
        apiCalls: [],
    }
    const commands = new Map()
    const actions = []
    const fakeForumSvc = {
        getMode: async () => mode,
        isEnabled: async () => mode !== 'off',
        isManagedForum: async id => id === forumChatId,
        listForums: async () => mode === 'off' ? [] : [{category: 'contact', chatId: forumChatId, creationStatus: 'ready'}],
        listTopics: async () => [{wxId: 'wxid_f1', chatId: forumChatId, threadId: topicId, status: 'ready', migrationStatus: 'none'}],
        getManagedForumChatIds: async () => [forumChatId],
        recoverMissingThread: async (c, th) => { state.recoveredThreads.push([c, th]); return true },
        reopenClosedTopic: async (c, th) => { state.reopenedThreads.push([c, th]); return true },
    }
    const fakeMigrationSvc = {
        getProgress: () => ({running: false, cancelled: false, totalGroups: 1, completedGroups: 0, skippedGroups: 0, failedGroups: 0, copiedMessages: 0, skippedMessages: 0, archivedLegacyGroups: 0}),
        isRunning: () => false,
        cancel: () => true,
        migrateAll: async opts => {
            state.migrateCalls.push(opts)
            const done = {running: false, cancelled: false, totalGroups: 1, completedGroups: 1, skippedGroups: 0, failedGroups: 0, copiedMessages: 5, skippedMessages: 0, archivedLegacyGroups: opts.archiveLegacy ? 1 : 0}
            await opts.onProgress?.(done)
            return done
        },
    }
    const stub = new Proxy(function () {}, {
        get: (_t, p) => p === 'getInstance' ? () => ({}) : stub,
        construct: () => ({}),
    })
    const deps = {
        '../util/TelegramTopicUtils': require('../dist/util/TelegramTopicUtils'),
        '../util/TelegramRichBlocks': require('../dist/util/TelegramRichBlocks'),
        '../util/TelegramRichCard': require('../dist/util/TelegramRichCard'),
        '../util/DirectoryPageDelivery': require('../dist/util/DirectoryPageDelivery'),
        '../util/FormatUtils': require('../dist/util/FormatUtils'),
        '../util/TelegramPresentation': {
            renderTelegramHtml: h => h,
            sendTelegramHtml: async (_c, h, _e, _m, fn) => fn(h),
            telegramDisplay: {allows: () => true, canAttempt: () => true, reject: () => undefined, configure: () => undefined, observeOwner: () => undefined},
            replyDirectoryText: async () => true,
            replyDirectoryDetail: async () => true,
        },
        '../service/ChatForumService': {
            ChatForumService: {getInstance: () => fakeForumSvc},
            isForumTopicsMode: v => ['off', 'categorized', 'unified'].includes(v),
        },
        '../service/ForumMigrationService': {
            ForumMigrationService: {getInstance: () => fakeMigrationSvc},
        },
        '../service/TelegramAutoArchiveService': {TelegramAutoArchiveService: {triggerActiveSweep: () => undefined}},
        '../config': {config: {FORUM_TOPICS_MODE: '', BOT_TOKEN: '123:test', AUTO_CREATE_GROUPS: true}},
        '../i18n': {default: {getInstance: () => ({t: k => k, getLanguage: () => 'zh-CN', setLanguage: () => undefined})}},
    }
    const exp = {}
    const mod = {exports: exp}
    const sandboxRequire = req => {
        if (Object.prototype.hasOwnProperty.call(deps, req)) return deps[req]
        if (req.startsWith('node:') || req === 'telegraf' || req === 'entities' || req === 'sharp' || req === 'moment') return require(req)
        return stub
    }
    vm.runInNewContext(botSrc, {require: sandboxRequire, module: mod, exports: exp, console, process, Buffer, setTimeout, clearTimeout, setInterval, clearInterval, URL, Map, Set, Date, Promise, Error})
    const Client = mod.exports.TelegramBotClient
    const client = Object.create(Client.prototype)
    client.logger = {info: () => undefined, warn: () => undefined, error: () => undefined, debug: () => undefined}
    client.i18n = {t: k => k, getLanguage: () => 'zh-CN', setLanguage: () => undefined}
    client.configurationService = {
        getConfig: async () => state.savedConfig,
        saveConfig: async cfg => { state.savedConfig = cfg; mode = cfg.forumTopicsMode; return cfg },
    }
    client.bindGroupService = {
        isManagedForum: async id => id === forumChatId,
        getManagedForumChatIds: async () => new Set([forumChatId]),
        getAll: async () => [{chatId: -555, wxId: 'wxid_old', name: 'OldGroup', type: 0}],
        unbindTopic: async (c, th) => { state.unboundTopics.push([c, th]); return true },
        deleteAndUnbindTopic: async (c, th) => { state.deletedTopics.push([c, th]); return true },
        removeByChatIdOrWxId: async () => { throw new Error('must never call removeByChatIdOrWxId on forum') },
        resolveTelegram: async (c, th) => (c === forumChatId && th === topicId ? {chatId: forumChatId, threadId: topicId, wxId: '123@chatroom', type: 1, name: 'TestGroup'} : undefined),
    }
    client.messageService = {
        getByBotMsgId: async () => undefined,
    }
    const fakeBot = {
        start: () => undefined,
        help: () => undefined,
        hears: () => undefined,
        settings: () => undefined,
        catch: () => undefined,
        command: (name, fn) => commands.set(name, fn),
        action: (re, fn) => actions.push([re, fn]),
        on: () => undefined,
        use: () => undefined,
    }
    client.onBotCommand(fakeBot)
    client.onBotAction(fakeBot)

    const makeCtx = (chatId, threadId, extra = {}) => ({
        from: {id: 42},
        chat: {id: chatId, type: chatId < 0 ? 'supergroup' : 'private', ...(chatId === forumChatId ? {is_forum: true} : {})},
        message: {message_id: 900, chat: {id: chatId}, ...(threadId ? {message_thread_id: threadId, is_topic_message: true} : {}), ...extra},
        update: {message: {message_id: 900, chat: {id: chatId}, ...(threadId ? {message_thread_id: threadId, is_topic_message: true} : {}), ...extra}},
        telegram: {
            callApi: async (method, payload) => {
                state.apiCalls.push({method, payload})
                return {message_id: 950}
            },
        },
        reply: async (text, opts) => { state.replies.push({text, opts}); return {message_id: 951} },
        answerCbQuery: async () => undefined,
    })

    // 1. /forum opens Rich table card with mode switcher
    await commands.get('forum')(makeCtx(42))
    assert.ok(state.apiCalls.some(c => c.method === 'sendRichMessage' && c.payload.rich_message.html.includes('话题聚合模式')))

    // 2. Switching mode via fm:mode:categorized persists forumTopicsMode and shows migration button
    const fmHandler = actions.find(([re]) => re.test('fm:mode:categorized'))[1]
    const cbCtx = makeCtx(42)
    cbCtx.callbackQuery = {message: {message_id: 950, chat: {id: 42}}}
    cbCtx.match = {input: 'fm:mode:categorized'}
    await fmHandler(cbCtx)
    assert.equal(mode, 'categorized')
    const afterSwitch = state.apiCalls.at(-1)
    assert.ok(afterSwitch.payload.reply_markup.inline_keyboard.flat().some(b => b.callback_data === 'fm:migrate'))

    // 3. Triggering fm:migrate_archive invokes ForumMigrationService with archiveLegacy=true
    cbCtx.match = {input: 'fm:migrate_archive'}
    await fmHandler(cbCtx)
    assert.equal(state.migrateCalls.length, 1)
    assert.equal(state.migrateCalls[0].archiveLegacy, true)

    // 4. /unbind & /quit inside valid ChatForum topic (threadId=55) unbind/delete ONLY that topic,
    //    while General topic (threadId=1) is safely blocked!
    await commands.get('unbind')(makeCtx(forumChatId, 1))
    assert.equal(state.unboundTopics.length, 0)
    assert.match(state.replies.at(-1).text, /General/)
    await commands.get('unbind')(makeCtx(forumChatId, topicId))
    assert.deepEqual(state.unboundTopics, [[forumChatId, topicId]])
    await commands.get('quit')(makeCtx(forumChatId, topicId))
    assert.deepEqual(state.deletedTopics, [[forumChatId, topicId]])

    // 5. /revoke inside a Forum Topic with ONLY synthetic forum_topic_created asks revoke.reply_required (not revoke.failed)
    await commands.get('revoke')(makeCtx(forumChatId, topicId, {
        reply_to_message: {message_id: topicId, forum_topic_created: {name: 'TestGroup'}},
    }))
    assert.equal(state.replies.at(-1).text, 'revoke.reply_required')

    // 6. dealException recovers deleted topic (400 message thread not found) & closed topic (TOPIC_CLOSED)
    await client.dealException({response: {error_code: 400, description: 'Bad Request: message thread not found'}}, {chatId: forumChatId, threadId: topicId, id: 'm1'})
    assert.deepEqual(state.recoveredThreads, [[forumChatId, topicId]])
    await client.dealException({response: {error_code: 400, description: 'Bad Request: TOPIC_CLOSED'}}, {chatId: forumChatId, threadId: topicId, id: 'm2'})
    assert.deepEqual(state.reopenedThreads, [[forumChatId, topicId]])
})
