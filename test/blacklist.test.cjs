/* eslint-disable @typescript-eslint/no-var-requires */
const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const vm = require('node:vm')

const {createBotDataSource} = require('../dist/BotDataSource')
const {BindGroup} = require('../dist/entity/BindGroup')
const {ChatTopic} = require('../dist/entity/ChatTopic')
const {OfficialAccountTopic} = require('../dist/entity/OfficialAccountTopic')
const {Blacklist} = require('../dist/entity/Blacklist')
const {
    BlacklistService,
    TypeOrmBlacklistStorage,
    inferBlacklistType,
    isLikelyRawWxId,
} = require('../dist/service/BlacklistService')
const {TelegramBlacklistCommandHandler} = require('../dist/service/TelegramBlacklistCommandHandler')

test('BlacklistService SQLite CRUD and bidirectional sync with BindGroup, ChatTopic, and OfficialAccountTopic', async t => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'blacklist-sqlite-'))
    const dbFile = path.join(dir, 'bot.db')
    const ds = createBotDataSource(undefined, true, dbFile)
    await ds.initialize()
    t.after(async () => {
        if (ds.isInitialized) await ds.destroy()
        fs.rmSync(dir, {recursive: true, force: true})
    })

    // Seed pre-existing muted bindings across standalone group, Forum Topic, and Official Account Topic
    await ds.getRepository(BindGroup).save([
        Object.assign(new BindGroup(), {
            wxId: '1001@chatroom', chatId: -1001, name: '广告通知群', alias: '', type: 1, isReceive: false, isForwardOthers: false,
        }),
        Object.assign(new BindGroup(), {
            wxId: '2002@chatroom', chatId: -2002, name: '正常交流群', alias: '', type: 1, isReceive: true, isForwardOthers: false,
        }),
    ])
    await ds.getRepository(ChatTopic).save([
        Object.assign(new ChatTopic(), {
            wxId: 'wxid_noisy_friend', category: 'contact', chatId: -100999, threadId: 12,
            type: 0, name: '话痨好友', alias: '老张', status: 'ready', randomId: 'r1', isReceive: false, isForwardOthers: false,
        }),
        Object.assign(new ChatTopic(), {
            wxId: 'wxid_normal_friend', category: 'contact', chatId: -100999, threadId: 13,
            type: 0, name: '普通好友', alias: '', status: 'ready', randomId: 'r2', isReceive: true, isForwardOthers: false,
        }),
    ])
    await ds.getRepository(OfficialAccountTopic).save(Object.assign(new OfficialAccountTopic(), {
        wxId: 'gh_spam_news', chatId: -100888, threadId: 5, name: '营销号', status: 'ready', randomId: 'o1', isReceive: false, isForwardOthers: false,
    }))

    let clock = 1_700_000_000_000
    const service = new BlacklistService(new TypeOrmBlacklistStorage(() => ds), () => (clock += 1000))

    // 1. Query: all 3 pre-muted bindings automatically appear in Blacklist!
    const initial = await service.list({filter: 'all', page: 1, pageSize: 10})
    assert.equal(initial.counts.total, 3)
    assert.equal(initial.counts.rooms, 1)
    assert.equal(initial.counts.contacts, 1)
    assert.equal(initial.counts.officials, 1)
    assert.equal(await service.isBlocked('1001@chatroom'), true)
    assert.equal(await service.isBlocked('wxid_noisy_friend'), true)
    assert.equal(await service.isBlocked('gh_spam_news'), true)
    assert.equal(await service.isBlocked('2002@chatroom'), false)
    assert.equal(initial.items.find(i => i.wxId === '1001@chatroom').source, 'group')

    // 2. Add: blocking an active bound group flips BindGroup.isReceive = false; blocking an unbound chat creates entry without binding
    const addedBound = await service.addOrUpdate({wxId: '2002@chatroom', name: '正常交流群', type: 1, note: '临时屏蔽'})
    assert.equal(addedBound.created, true)
    assert.equal(addedBound.syncedBindings, 1)
    assert.equal((await ds.getRepository(BindGroup).findOneBy({wxId: '2002@chatroom'})).isReceive, false)
    assert.equal(await service.isBlocked('2002@chatroom'), true)

    const addedUnbound = await service.addOrUpdate({wxId: '3003@chatroom', name: '未建群垃圾群', note: '广告'})
    assert.equal(addedUnbound.created, true)
    assert.equal(addedUnbound.entry.type, 1)
    assert.equal(addedUnbound.syncedBindings, 0)
    assert.equal(await service.isBlocked('3003@chatroom'), true)

    // 3. Filter & Search & Pagination
    const roomsOnly = await service.list({filter: 'room', page: 1, pageSize: 2})
    assert.equal(roomsOnly.filteredTotal, 3)
    assert.equal(roomsOnly.totalPages, 2)
    assert.equal(roomsOnly.items.length, 2)

    const searchByNote = await service.list({filter: 'all', query: '临时屏蔽'})
    assert.equal(searchByNote.filteredTotal, 1)
    assert.equal(searchByNote.items[0].wxId, '2002@chatroom')

    // 4. Edit (改): update note and name
    const edited = await service.updateEntry(addedBound.entry.id, {name: '核心群（已静音）', note: '周末免打扰'})
    assert.equal(edited.name, '核心群（已静音）')
    assert.equal(edited.note, '周末免打扰')
    const clearedNote = await service.updateEntry(addedBound.entry.id, {note: ''})
    assert.equal(clearedNote.note, '')

    // 5. Remove (删): removing from blacklist restores isReceive = true on BindGroup, ChatTopic, and OfficialAccountTopic
    const rm1 = await service.remove('1001@chatroom')
    assert.equal(rm1.removed, true)
    assert.equal(rm1.syncedBindings, 1)
    assert.equal((await ds.getRepository(BindGroup).findOneBy({wxId: '1001@chatroom'})).isReceive, true)
    assert.equal(await service.isBlocked('1001@chatroom'), false)

    const rm2 = await service.remove('wxid_noisy_friend')
    assert.equal(rm2.removed, true)
    assert.equal((await ds.getRepository(ChatTopic).findOneBy({wxId: 'wxid_noisy_friend'})).isReceive, true)

    const rm3 = await service.remove('gh_spam_news')
    assert.equal(rm3.removed, true)
    assert.equal((await ds.getRepository(OfficialAccountTopic).findOneBy({wxId: 'gh_spam_news'})).isReceive, true)

    // 6. Bidirectional syncReceiveState (from /message toggle inside group/topic)
    await service.syncReceiveState({wxId: 'wxid_normal_friend', name: '普通好友', type: 0, isReceive: false, forumCategory: 'contact'})
    assert.equal(await service.isBlocked('wxid_normal_friend'), true)
    assert.equal((await ds.getRepository(ChatTopic).findOneBy({wxId: 'wxid_normal_friend'})).isReceive, false)

    await service.syncReceiveState({wxId: 'wxid_normal_friend', name: '普通好友', type: 0, isReceive: true, forumCategory: 'contact'})
    assert.equal(await service.isBlocked('wxid_normal_friend'), false)
    assert.equal((await ds.getRepository(ChatTopic).findOneBy({wxId: 'wxid_normal_friend'})).isReceive, true)
    assert.equal(await ds.getRepository(Blacklist).countBy({wxId: 'wxid_normal_friend'}), 0)
})

test('WechatClient.onMessage blocks blacklisted unbound chat before creating Telegram group or topic', async () => {
    const blockedSet = new Set(['9999@chatroom'])
    const createdGroups = []
    const sentToTg = []
    const exports = {}
    vm.runInNewContext(fs.readFileSync(path.join(__dirname, '../dist/client/WechatClient.js'), 'utf8'), {
        exports, process: {env: {WEBUI_ENABLED: 'false'}}, console, Buffer, setTimeout, clearTimeout,
        require: name => {
            if (name === '../base/BaseClient') return {AbstractClient: class {static getSpyClient() {return {sendMessage: async m => {sentToTg.push(m); return true}}}}}
            if (name === '../entity/BindGroup') return {BindGroup}
            if (name === '../config') return {config: {AUTO_CREATE_GROUPS: true, WECHAT_CUSTOM_EMOJI_ENABLED: false, OFFICIAL_ACCOUNT_TOPICS_ENABLED: false}}
            if (name === '../service/BlacklistService') return {BlacklistService: {getInstance: () => ({isBlocked: async id => blockedSet.has(id)})}}
            if (name === '../service/ChatForumService') return {ChatForumService: {getInstance: () => ({isEnabled: async () => false})}}
            if (name === '../service/WechatAccountClassificationService') return {WechatAccountClassificationService: {getInstance: () => ({isOfficialAccount: async () => false})}}
            if (name === '../service/GroupMemberNameService') return {createGroupMemberNameResolver: () => async (_r, _s, fb) => fb || ''}
            if (name === '../util/FormatUtils') return require('../dist/util/FormatUtils')
            if (name === '../util/MessageTemplates') return require('../dist/util/MessageTemplates')
            if (name === '../util/TelegramTopicUtils') return require('../dist/util/TelegramTopicUtils')
            if (name === '../util/EmojiUtils') return {EmojiConverter: class {convert(v) {return v}}}
            if (name === '../webui/message-visibility') return {isControlMessage: () => false}
            if (name === 'wx2tg-puppet') return {Message: {Type: {Text: 1}, getXmlToJson: () => ({})}}
            return {}
        },
    })
    const client = Object.create(exports.WeChatClient.prototype)
    client.loginReady = Promise.resolve()
    client.startTime = 1
    client._wxInfo = {wxid: 'wxid_self'}
    client.creatingGroups = new Map()
    const noop = () => undefined
    client.logger = {debug: noop, info: noop, warn: noop, error: noop}
    client.messageService = {getByWxMsgId: async () => null}
    client.configurationService = {getConfig: async () => ({selfMessage: true, receivePublicAccount: true})}
    client.bindGroupService = {
        resolveWechat: async wxId => {
            createdGroups.push(`resolve:${wxId}`)
            return undefined
        },
        getByWxId: async () => undefined,
    }
    client.groupOperate = {
        createGroup: async bg => {
            createdGroups.push(`create:${bg.wxId}`)
            return Object.assign(bg, {chatId: -555})
        },
    }

    const fakeMsg = {
        _newMsgId: 'msg-1',
        _createTime: Math.floor(Date.now() / 1000) + 10,
        date: () => Math.floor(Date.now() / 1000) + 10,
        fromId: '9999@chatroom',
        toId: 'wxid_self',
        type: () => 1,
        text: () => '广告消息',
        self: () => false,
        room: async () => ({chatroomId: '9999@chatroom', name: '广告群', remark: '', avatar: async () => ({url: ''})}),
        from: async () => ({_wxid: 'wxid_spammer', name: () => '广告员', alias: async () => '', avatar: async () => ''}),
        to: async () => null,
    }

    // Blocked: must return BEFORE resolveWechat / createGroup!
    await client.onMessage(fakeMsg)
    assert.equal(createdGroups.length, 0)
    assert.equal(sentToTg.length, 0)

    // Unblocked: proceeds to resolveWechat & createGroup
    blockedSet.delete('9999@chatroom')
    await client.onMessage(fakeMsg)
    assert.ok(createdGroups.includes('resolve:9999@chatroom'))
    assert.ok(createdGroups.includes('create:9999@chatroom'))
})

test('TelegramBlacklistCommandHandler supports full interactive CRUD (add/list/search/filter/edit/delete) and group quick toggle', async () => {
    // In-memory BlacklistStorage for fast UI testing
    const rows = new Map()
    let nextId = 1
    const bindings = new Map([
        ['111@chatroom', {wxId: '111@chatroom', name: '技术讨论群', alias: '', type: 1, isReceive: true, threadId: 77}],
        ['222@chatroom', {wxId: '222@chatroom', name: '推送广告群', alias: '', type: 1, isReceive: false}],
    ])
    const storage = {
        listAll: async () => [...rows.values()].sort((a, b) => (b.updatedAt - a.updatedAt) || (b.id - a.id)),
        getById: async id => [...rows.values()].find(r => r.id === id),
        getByWxId: async wxId => rows.get(wxId),
        save: async entry => {
            if (!entry.id) entry.id = nextId++
            rows.set(entry.wxId, Object.assign(new Blacklist(), entry))
            return rows.get(entry.wxId)
        },
        deleteByWxId: async wxId => rows.delete(wxId),
        listMutedBindings: async () => [...bindings.values()]
            .filter(b => !b.isReceive)
            .map(b => ({wxId: b.wxId, name: b.alias || b.name, type: b.type})),
        setBindingsReceive: async (wxId, isReceive) => {
            const b = bindings.get(wxId)
            if (!b) return 0
            b.isReceive = isReceive
            return 1
        },
    }
    const service = new BlacklistService(storage)
    const directory = [
        {wxId: '111@chatroom', name: '技术讨论群', type: 1},
        {wxId: '222@chatroom', name: '推送广告群', type: 1},
        {wxId: 'wxid_bob', name: 'Bob', type: 0},
        {wxId: 'gh_daily', name: '每日资讯', type: 2},
    ]

    const handler = new TelegramBlacklistCommandHandler({
        getOwnerId: async () => 42,
        getService: () => service,
        resolveCurrentBinding: async (chatId, threadId) => {
            if (chatId === -10077 && threadId === 77) return bindings.get('111@chatroom')
            return undefined
        },
        getBindingStatus: async wxId => {
            const b = bindings.get(wxId)
            if (!b) return 'none'
            return b.threadId ? 'topic' : 'group'
        },
        searchDirectoryCandidates: async (query, cat = 'all') => {
            const q = String(query || '').toLowerCase()
            return directory.filter(d => {
                if (cat === 'room' && d.type !== 1) return false
                if (cat === 'contact' && d.type !== 0) return false
                if (cat === 'official' && d.type !== 2) return false
                return !q || d.name.toLowerCase().includes(q) || d.wxId.toLowerCase().includes(q)
            })
        },
    })

    const apiCalls = []
    const cbAnswers = []
    const makeCtx = (overrides = {}) => {
        const chatId = overrides.chatId ?? 42
        const chatType = overrides.chatType ?? 'private'
        const threadId = overrides.threadId
        const userId = overrides.userId ?? 42
        const msgId = overrides.messageId ?? 500
        return {
            chat: {id: chatId, type: chatType},
            from: {id: userId},
            message: overrides.isCallback ? undefined : {message_id: msgId, ...(threadId ? {message_thread_id: threadId} : {})},
            callbackQuery: overrides.isCallback ? {message: {message_id: msgId, chat: {id: chatId}, ...(threadId ? {message_thread_id: threadId} : {})}} : undefined,
            telegram: {
                callApi: async (method, payload) => {
                    apiCalls.push({method, payload})
                    return {message_id: payload.message_id || 500}
                },
            },
            reply: async text => { apiCalls.push({method: 'reply', payload: {text}}); return {message_id: 501} },
            answerCbQuery: async text => { cbAnswers.push(text || '') },
        }
    }
    const lastHtml = () => {
        const last = apiCalls.at(-1)
        return last?.payload?.rich_message?.html || last?.payload?.text || ''
    }
    const lastButtons = () => apiCalls.at(-1)?.payload?.reply_markup?.inline_keyboard?.flat() || []

    // 0. Non-owner is blocked
    await handler.handleCommand(makeCtx({userId: 999}))
    assert.match(lastHtml(), /仅管理员/)

    // 1. Private chat /blacklist lists pre-muted group 222@chatroom
    await handler.handleCommand(makeCtx())
    assert.match(lastHtml(), /黑名单管理/)
    assert.match(lastHtml(), /共 <b>1<\/b> 项/)
    const mutedBtn = lastButtons().find(b => b.text.includes('推送广告群'))
    assert.ok(mutedBtn && mutedBtn.callback_data.startsWith('bl:v:'))

    // 2. Click add -> type "Bob" -> intercepted by consumePendingText -> click candidate -> blocked!
    await handler.handleCallback(makeCtx({isCallback: true}), 'bl:a')
    assert.match(lastHtml(), /添加黑名单/)
    const consumedAdd = await handler.consumePendingText(makeCtx(), 'Bob')
    assert.equal(consumedAdd, true)
    const bobBtn = lastButtons().find(b => b.text.includes('Bob'))
    assert.ok(bobBtn && bobBtn.callback_data.startsWith('bl:p:'))
    await handler.handleCallback(makeCtx({isCallback: true}), bobBtn.callback_data)
    assert.equal(await service.isBlocked('wxid_bob'), true)
    assert.match(lastHtml(), /Bob/)

    // 3. Edit note & edit name on Bob
    const bobEntry = await service.getByWxId('wxid_bob')
    await handler.handleCallback(makeCtx({isCallback: true}), `bl:n:${bobEntry.id}`)
    assert.equal(await handler.consumePendingText(makeCtx(), '经常发推销'), true)
    assert.equal((await service.getByWxId('wxid_bob')).note, '经常发推销')
    assert.match(lastHtml(), /经常发推销/)

    // Clear note with '-'
    await handler.handleCallback(makeCtx({isCallback: true}), `bl:n:${bobEntry.id}`)
    assert.equal(await handler.consumePendingText(makeCtx(), '-'), true)
    assert.equal((await service.getByWxId('wxid_bob')).note, '')

    // Edit display name
    await handler.handleCallback(makeCtx({isCallback: true}), `bl:m:${bobEntry.id}`)
    assert.equal(await handler.consumePendingText(makeCtx(), '推销员 Bob'), true)
    assert.equal((await service.getByWxId('wxid_bob')).name, '推销员 Bob')

    // 4. Search & category filter
    await handler.handleCallback(makeCtx({isCallback: true}), 'bl:s')
    assert.equal(await handler.consumePendingText(makeCtx(), '推销员'), true)
    assert.match(lastHtml(), /命中 1 项/)
    await handler.handleCallback(makeCtx({isCallback: true}), 'bl:sc')
    assert.match(lastHtml(), /共 <b>2<\/b> 项/)

    // 5. CLI shortcut: /blacklist add & /blacklist del
    await handler.handleCommand(makeCtx(), 'add gh_daily 营销公众号')
    assert.equal(await service.isBlocked('gh_daily'), true)
    assert.equal((await service.getByWxId('gh_daily')).note, '营销公众号')
    await handler.handleCommand(makeCtx(), 'del gh_daily')
    assert.equal(await service.isBlocked('gh_daily'), false)

    // 6. Group / Forum Topic quick card: block & unblock current topic
    await handler.handleCommand(makeCtx({chatId: -10077, chatType: 'supergroup', threadId: 77}))
    assert.match(lastHtml(), /正常接收消息/)
    await handler.handleCallback(makeCtx({chatId: -10077, chatType: 'supergroup', threadId: 77, isCallback: true}), 'bl:cur:add')
    assert.equal(await service.isBlocked('111@chatroom'), true)
    assert.equal(bindings.get('111@chatroom').isReceive, false)
    await handler.handleCallback(makeCtx({chatId: -10077, chatType: 'supergroup', threadId: 77, isCallback: true}), 'bl:cur:del')
    assert.equal(await service.isBlocked('111@chatroom'), false)
    assert.equal(bindings.get('111@chatroom').isReceive, true)

    // 7. Delete from detail card restores binding isReceive = true
    const adEntry = await service.getByWxId('222@chatroom')
    await handler.handleCallback(makeCtx({isCallback: true}), `bl:d:${adEntry.id}`)
    assert.equal(await service.isBlocked('222@chatroom'), false)
    assert.equal(bindings.get('222@chatroom').isReceive, true)

    // 8. Helper sanity
    assert.equal(inferBlacklistType('123@chatroom'), 1)
    assert.equal(inferBlacklistType('gh_abc'), 2)
    assert.equal(inferBlacklistType('wxid_abc'), 0)
    assert.equal(isLikelyRawWxId('12345@chatroom'), true)
    assert.equal(isLikelyRawWxId('普通中文群名'), false)
})
