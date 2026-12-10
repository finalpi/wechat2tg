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
            isForumTopicsMode: v => ['off', 'official_only', 'categorized', 'unified'].includes(v),
            isDeletedForumError: require('../dist/service/ChatForumService').isDeletedForumError,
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

test('Bidirectional Telegram-history round-trip (Group -> Topic -> Group -> Topic), coexistence preferStandalone, zero-dup link-only mode, and brand-new topic pop-out', async t => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'forum-roundtrip-'))
    const dbFile = path.join(dir, 'bot.db')
    const ds = createBotDataSource(undefined, true, dbFile)
    await ds.initialize()
    t.after(async () => {
        if (ds.isInitialized) await ds.destroy()
        fs.rmSync(dir, {recursive: true, force: true})
    })

    const {buildTelegramChatLink} = require('../dist/util/TelegramTopicUtils')
    assert.equal(buildTelegramChatLink(-1001234567890, 88), 'https://t.me/c/1234567890/88')
    assert.equal(buildTelegramChatLink(-1001234567890, 99, 50), 'https://t.me/c/1234567890/99?thread=50')
    assert.equal(buildTelegramChatLink(-555123, 88), undefined)

    // Simulated live Telegram chat histories (bot incoming + user outgoing!)
    const vipChatId = -1001000001111
    const linkOnlyChatId = -1001000002222
    const liveHistory = new Map([
        [`${vipChatId}:0`, [10, 11, 12]], // includes user-sent msg 11 that may NOT be in SQLite!
        [`${linkOnlyChatId}:0`, [50, 51, 52]],
    ])
    const unarchivedChats = []
    const closedTopics = []
    const createdStandaloneChats = []
    let nextStandaloneChatId = -1003000001000

    const tg = createFakeForumTelegram()
    tg.unarchiveChat = async chatId => { unarchivedChats.push(chatId); return true }
    tg.closeTopic = async (chatId, threadId) => { closedTopics.push([chatId, threadId]); return true }
    tg.listMessageIds = async (chatId, opts = {}) => {
        const key = `${chatId}:${opts.threadId || 0}`
        const ids = liveHistory.get(key) || []
        const after = opts.afterMsgId || 0
        return ids.filter(id => id > after)
    }
    tg.getLatestMessageId = async (chatId, threadId) => {
        const ids = liveHistory.get(`${chatId}:${threadId || 0}`) || []
        return ids.length ? ids[ids.length - 1] : undefined
    }

    const storage = new TypeOrmChatForumStorage(() => ds)
    const forumSvc = new ChatForumService(storage, tg, async () => 'categorized', async () => undefined)
    const bgRepo = ds.getRepository(BindGroup)
    const msgRepo = ds.getRepository(Message)

    await bgRepo.save([
        Object.assign(new BindGroup(), {wxId: 'wxid_vip', chatId: vipChatId, name: 'VIP好友', type: 0, isReceive: true, isForwardOthers: false}),
        Object.assign(new BindGroup(), {wxId: 'wxid_link', chatId: linkOnlyChatId, name: '轻归档群', type: 0, isReceive: true, isForwardOthers: false}),
    ])
    await msgRepo.save([
        Object.assign(new Message(), {chatId: vipChatId, tgBotMsgId: 10, wxMsgId: 'wx_10', conversationWxId: 'wxid_vip', type: 0, content: 'hi', sender: 'VIP', senderId: 'wxid_vip', toWxid: 'me'}),
        Object.assign(new Message(), {chatId: vipChatId, tgBotMsgId: 12, wxMsgId: 'wx_12', conversationWxId: 'wxid_vip', type: 0, content: 'reply', sender: 'VIP', senderId: 'wxid_vip', toWxid: 'me'}),
    ])

    let nextCopiedId = 100
    const copyLog = []
    const migration = ForumMigrationService.fromDataSource(() => ds, {
        listLegacyGroups: async () => bgRepo.find(),
        getLegacyGroupByWxId: async wxId => (await bgRepo.findOneBy({wxId})) ?? undefined,
        saveLegacyGroup: async g => bgRepo.save(g),
        createStandaloneGroup: async topic => {
            const chatId = --nextStandaloneChatId
            createdStandaloneChats.push([topic.wxId, chatId])
            liveHistory.set(`${chatId}:0`, [])
            return bgRepo.save(Object.assign(new BindGroup(), {
                wxId: topic.wxId, chatId, name: topic.name, type: topic.type,
                isReceive: topic.isReceive, isForwardOthers: topic.isForwardOthers, preferStandalone: true,
            }))
        },
        isManagedForum: async id => forumSvc.isManagedForum(id),
        forumService: forumSvc,
        paceMs: 0,
        sleep: async () => undefined,
        telegram: {
            copyMessages: async (targetChatId, fromChatId, ids, threadId) => {
                copyLog.push({fromChatId, targetChatId, threadId: threadId ?? null, ids: [...ids]})
                const key = `${targetChatId}:${threadId || 0}`
                const arr = liveHistory.get(key) || []
                const out = ids.map(() => ++nextCopiedId)
                arr.push(...out)
                liveHistory.set(key, arr)
                return out
            },
            copyMessage: async (targetChatId, fromChatId, id, threadId) => {
                const key = `${targetChatId}:${threadId || 0}`
                const arr = liveHistory.get(key) || []
                const newId = ++nextCopiedId
                arr.push(newId)
                liveHistory.set(key, arr)
                return newId
            },
        },
    })

    // 1. Fold VIP group -> Topic (copies live Telegram messages [10, 11, 12] including user msg 11!)
    const fold1 = await migration.foldGroupToTopic('wxid_vip', {copyDelta: true, archiveGroup: true})
    assert.equal(fold1.copiedMessages, 3)
    assert.equal(fold1.archivedGroup, true)
    assert.ok(fold1.topicLink && fold1.topicLink.includes('https://t.me/c/'))
    const vipTopicKey = `${fold1.topicChatId}:${fold1.topicThreadId}`
    // Live topic now contains [101, 102, 103] copied from VIP group; simulate 2 NEW topic messages [104, 105]
    liveHistory.get(vipTopicKey).push(104, 105)
    await msgRepo.save(Object.assign(new Message(), {
        chatId: fold1.topicChatId, threadId: fold1.topicThreadId, tgBotMsgId: 105, wxMsgId: 'wx_105',
        conversationWxId: 'wxid_vip', type: 0, content: 'topic new msg', sender: 'VIP', senderId: 'wxid_vip', toWxid: 'me',
    }))

    // 2. Pop-out VIP Topic -> Standalone Group:
    //    MUST unarchive original vipChatId, copy ONLY delta [104, 105] (NEVER bounce 101..103 back!), set preferStandalone=true, close topic!
    const pop1 = await migration.popOutTopicToStandalone('wxid_vip', {copyDelta: true, closeTopic: true, setPreferStandalone: true})
    assert.equal(pop1.reusedExisting, true)
    assert.equal(pop1.groupChatId, vipChatId)
    assert.equal(pop1.unarchived, true)
    assert.equal(pop1.copiedMessages, 2)
    assert.equal(pop1.topicClosed, true)
    assert.deepEqual(copyLog.at(-1).ids, [104, 105])
    assert.equal(copyLog.at(-1).targetChatId, vipChatId)
    assert.equal(copyLog.at(-1).threadId, null)
    assert.equal((await bgRepo.findOneBy({wxId: 'wxid_vip'})).preferStandalone, true)
    // Verify DB record for wx_105 was remapped back to standalone vipChatId with threadId=null!
    const remapped105 = await msgRepo.findOneBy({wxMsgId: 'wx_105'})
    assert.equal(remapped105.chatId, vipChatId)
    assert.equal(remapped105.threadId, null)

    // 3. Simulate 1 new message sent in VIP standalone group after pop-out (msg 200)
    liveHistory.get(`${vipChatId}:0`).push(200)
    // Fold VIP back into Topic -> MUST copy ONLY [200] (NEVER re-copy 10..12 or the copied 104..105!)
    const fold2 = await migration.foldGroupToTopic('wxid_vip', {copyDelta: true, archiveGroup: true})
    assert.equal(fold2.copiedMessages, 1)
    assert.deepEqual(copyLog.at(-1).ids, [200])
    assert.equal((await bgRepo.findOneBy({wxId: 'wxid_vip'})).preferStandalone, false)

    // 4. Zero-duplication Link-Only Fold: copies 0 messages, saves anchor msgId 52 & builds deep link to archived supergroup!
    const linkFold = await migration.foldGroupToTopic('wxid_link', {copyDelta: false, archiveGroup: true})
    assert.equal(linkFold.copiedMessages, 0)
    assert.equal(linkFold.archivedGroup, true)
    assert.equal(linkFold.legacyLink, 'https://t.me/c/1000002222/52')

    // 5. Brand-new topic (never had a standalone group) -> popOutTopicToStandalone creates a new standalone group & copies topic history!
    const brandNew = await forumSvc.forWechat('wxid_fresh', '新好友', {type: 0, autoCreate: true})
    liveHistory.set(`${brandNew.chatId}:${brandNew.threadId}`, [301, 302])
    const freshPop = await migration.popOutTopicToStandalone('wxid_fresh', {copyDelta: true, closeTopic: true})
    assert.equal(freshPop.reusedExisting, false)
    assert.equal(freshPop.copiedMessages, 2)
    assert.equal(createdStandaloneChats.length, 1)
    assert.equal((await bgRepo.findOneBy({wxId: 'wxid_fresh'})).preferStandalone, true)

    // 6. Batch migrateAllTopicsToGroups syncs remaining topics back cleanly
    const batchBack = await migration.migrateAllTopicsToGroups({closeTopics: true})
    assert.equal(batchBack.direction, 'topic_to_group')
    assert.equal(batchBack.failedGroups, 0)
    assert.equal(batchBack.completedGroups, 3)
})

test('Safe anti-flood migration caps to recent 50 messages, splits time clusters, emits original send-time dividers, and uses forwardMessages', async t => {
    const {
        DEFAULT_MIGRATION_LIMIT,
        formatTimeClusterHeader,
        groupEntriesByTimeWindow,
    } = require('../dist/service/ForumMigrationService')
    assert.equal(DEFAULT_MIGRATION_LIMIT, 50)

    const t1 = Math.floor(new Date('2026-12-08T10:00:00+08:00').getTime() / 1000)
    const t2 = Math.floor(new Date('2026-12-08T10:15:00+08:00').getTime() / 1000)
    const t3 = Math.floor(new Date('2026-12-09T09:00:00+08:00').getTime() / 1000)

    const clusters = groupEntriesByTimeWindow([
        {id: 1, date: t1},
        {id: 2, date: t2},
        {id: 3, date: t3},
    ])
    assert.equal(clusters.length, 2)
    assert.deepEqual(clusters[0].map(c => c.id), [1, 2])
    assert.deepEqual(clusters[1].map(c => c.id), [3])
    assert.match(formatTimeClusterHeader(clusters[0]), /<i>🕒 2026-12-08 \d\d:\d\d ~ \d\d:\d\d<\/i>/)
    assert.match(formatTimeClusterHeader(clusters[1]), /<i>🕒 2026-12-09 \d\d:\d\d<\/i>/)

    // End-to-end test: 80 unsynced messages in a group -> capped to most recent 50,
    // emits silent time dividers, prefers forwardMessages, and advances watermark past dividers!
    const {ds} = await createTempDb(t)
    const bigChatId = -1001000009999
    const eightyEntries = Array.from({length: 80}, (_, idx) => ({
        id: idx + 1,
        date: idx < 40 ? t1 + idx * 10 : t3 + (idx - 40) * 10,
    }))
    const tg = createFakeForumTelegram()
    tg.listMessages = async (_chatId, opts = {}) => {
        const after = opts.afterMsgId || 0
        return eightyEntries.filter(e => e.id > after)
    }
    const forumSvc = new ChatForumService(new TypeOrmChatForumStorage(() => ds), tg, async () => 'unified', async () => undefined)
    const bgRepo = ds.getRepository(BindGroup)
    await bgRepo.save(Object.assign(new BindGroup(), {
        wxId: 'wxid_big', chatId: bigChatId, name: '大历史群', type: 1, isReceive: true, isForwardOthers: false,
    }))

    const dividers = []
    const forwards = []
    let nextId = 5000
    const migration = ForumMigrationService.fromDataSource(() => ds, {
        listLegacyGroups: async () => bgRepo.find(),
        getLegacyGroupByWxId: async wxId => (await bgRepo.findOneBy({wxId})) ?? undefined,
        saveLegacyGroup: async g => bgRepo.save(g),
        isManagedForum: async id => forumSvc.isManagedForum(id),
        forumService: forumSvc,
        paceMs: 0,
        sleep: async () => undefined,
        telegram: {
            sendTimeDivider: async (_target, html) => { dividers.push(html); return ++nextId },
            forwardMessages: async (_target, _from, ids) => { forwards.push([...ids]); return ids.map(() => ++nextId) },
            forwardMessage: async () => ++nextId,
            copyMessages: async () => { throw new Error('should prefer forwardMessages') },
            copyMessage: async () => ++nextId,
        },
    })

    const res = await migration.foldGroupToTopic('wxid_big', {copyDelta: true, archiveGroup: true})
    assert.equal(res.copiedMessages, 50)
    // Must take the MOST RECENT 50 messages (31..80), never 1..50!
    assert.equal(forwards[0][0], 31)
    assert.equal(forwards.at(-1).at(-1), 80)
    // Must emit time dividers for both 2026-12-08 (31..40) and 2026-12-09 (41..80)!
    assert.ok(dividers.length >= 2)
    assert.ok(dividers.some(d => d.includes('2026-12-08')))
    assert.ok(dividers.some(d => d.includes('2026-12-09')))
    // Verify topic watermark >= latest forwarded/divider ID so dividers NEVER bounce back!
    const topic = await forumSvc.getTopic('wxid_big')
    assert.equal(topic.migratedLastMsgId, 80)
    assert.equal(topic.topicLastSyncedMsgId, nextId)
})

test('official_only mode routes only official/service accounts to topics and leaves friends/groups standalone', async t => {
    const {ds} = await createTempDb(t)

    const tg = createFakeForumTelegram()
    const officialIds = new Set(['gh_news', 'gh_bank'])
    let mode = 'official_only'
    const forumSvc = new ChatForumService(
        new TypeOrmChatForumStorage(() => ds),
        tg,
        async () => mode,
        async () => undefined,
        async wxId => officialIds.has(wxId),
    )

    // 1. Official & service accounts route to 'official' forum; friends, openim, rooms stay undefined (standalone)
    assert.equal(forumSvc.resolveCategory('official_only', 'gh_news', 0, true), 'official')
    assert.equal(forumSvc.resolveCategory('official_only', 'app', 0, undefined), 'official')
    assert.equal(forumSvc.resolveCategory('official_only', 'wxid_alice', 0, false), undefined)
    assert.equal(forumSvc.resolveCategory('official_only', '2233@openim', 0, false), undefined)
    assert.equal(forumSvc.resolveCategory('official_only', '1122@chatroom', 1, false), undefined)

    const officialDest = await forumSvc.forWechat('gh_news', '科技早报', {type: 0})
    assert.equal(officialDest?.forumCategory, 'official')
    const friendDest = await forumSvc.forWechat('wxid_alice', 'Alice', {type: 0})
    assert.equal(friendDest, undefined)
    const roomDest = await forumSvc.forWechat('1122@chatroom', '工作群', {type: 1})
    assert.equal(roomDest, undefined)

    // 2. Switching from categorized -> official_only must NOT trap existing friend/group topics in topic mode
    mode = 'categorized'
    const prevFriendTopic = await forumSvc.forWechat('wxid_alice', 'Alice', {type: 0, official: false})
    assert.equal(prevFriendTopic?.forumCategory, 'contact')
    mode = 'official_only'
    assert.equal(await forumSvc.forWechat('wxid_alice', 'Alice', {type: 0, official: false}), undefined)

    // 3. Batch archiveLegacyGroupsOnly in official_only mode archives ONLY official-account legacy groups, NEVER friends/rooms!
    const bgRepo = ds.getRepository(BindGroup)
    await bgRepo.save([
        Object.assign(new BindGroup(), {wxId: 'gh_bank', chatId: -100701, name: '银行服务号', type: 0, isReceive: true, isForwardOthers: false}),
        Object.assign(new BindGroup(), {wxId: 'wxid_alice', chatId: -100702, name: 'Alice', type: 0, isReceive: true, isForwardOthers: false}),
        Object.assign(new BindGroup(), {wxId: '1122@chatroom', chatId: -100703, name: '工作群', type: 1, isReceive: true, isForwardOthers: false}),
    ])
    const migration = ForumMigrationService.fromDataSource(() => ds, {
        listLegacyGroups: async () => bgRepo.find(),
        getLegacyGroupByWxId: async wxId => (await bgRepo.findOneBy({wxId})) ?? undefined,
        saveLegacyGroup: async g => bgRepo.save(g),
        isManagedForum: async id => forumSvc.isManagedForum(id),
        forumService: forumSvc,
        paceMs: 0,
        sleep: async () => undefined,
    })
    const archRes = await migration.archiveLegacyGroupsOnly()
    assert.equal(archRes.totalGroups, 1)
    assert.equal(archRes.archivedLegacyGroups, 1)
    assert.deepEqual(tg.archivedChats, [-100701])

    // 4. Attempting to fold a regular group in official_only mode is rejected cleanly
    await assert.rejects(
        () => migration.foldGroupToTopic('1122@chatroom', {copyDelta: false, archiveGroup: true}),
        /仅公众号\/服务号话题/,
    )
})
