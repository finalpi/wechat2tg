/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const vm = require('node:vm')
const {Markup} = require('telegraf')

const {
  isEditableRoomWxId,
  setWechatGroupRemark,
  setWechatGroupName,
  setWechatGroupSelfNickname,
  GroupManageError,
} = require('../dist/service/WechatGroupManageService')

const {
  parseInlineQuery,
  resolveInlineTargetRooms,
  buildGroupManageInlineResults,
  buildMentionInlineResults,
  buildInlineGroupShortcuts,
  extractInlineActionFromMessage,
} = require('../dist/service/TelegramInlineService')

test('WechatGroupManageService validates room wxid and calls SetChatRoomRemarks / SetChatRoomName / SetNickname', async () => {
  assert.equal(isEditableRoomWxId('48375430841@chatroom'), true)
  assert.equal(isEditableRoomWxId('wxid_friend'), false)
  assert.equal(isEditableRoomWxId('gh_official'), false)

  const calls = []
  const ok = async body => {
    calls.push(body)
    return {data: {Success: true, Code: 0, Data: {OplogRet: {Ret: [0]}}}}
  }
  const deps = {
    getWxid: async () => 'wxid_me',
    setChatRoomRemarks: ok,
    setChatRoomName: ok,
    setNickname: ok,
  }

  assert.deepEqual(await setWechatGroupRemark('100@chatroom', '核心研发群', deps), {roomWxId: '100@chatroom', remark: '核心研发群'})
  assert.deepEqual(await setWechatGroupRemark('100@chatroom', '-', deps), {roomWxId: '100@chatroom', remark: ''})
  assert.deepEqual(await setWechatGroupName('100@chatroom', '后端技术群', deps), {roomWxId: '100@chatroom', name: '后端技术群'})
  assert.deepEqual(await setWechatGroupSelfNickname('100@chatroom', '老王', deps), {roomWxId: '100@chatroom', nickname: '老王'})
  assert.deepEqual(await setWechatGroupSelfNickname('100@chatroom', 'clear', deps), {roomWxId: '100@chatroom', nickname: ''})

  assert.deepEqual(calls, [
    {Wxid: 'wxid_me', QID: '100@chatroom', Content: '核心研发群'},
    {Wxid: 'wxid_me', QID: '100@chatroom', Content: ''},
    {Wxid: 'wxid_me', QID: '100@chatroom', Content: '后端技术群'},
    {Wxid: 'wxid_me', QID: '100@chatroom', Content: '老王'},
    {Wxid: 'wxid_me', QID: '100@chatroom', Content: ''},
  ])

  await assert.rejects(() => setWechatGroupName('100@chatroom', '   ', deps), GroupManageError)
  await assert.rejects(() => setWechatGroupRemark('wxid_friend', '测试', deps), GroupManageError)
  await assert.rejects(
    () => setWechatGroupName('100@chatroom', '失败测试', {
      getWxid: async () => 'wxid_me',
      setChatRoomName: async () => ({data: {Success: false, Code: -1, Message: '无权限修改群名称'}}),
    }),
    /无权限修改群名称/,
  )
  await assert.rejects(
    () => setWechatGroupSelfNickname('100@chatroom', '测试', {
      getWxid: async () => 'wxid_me',
      setNickname: async () => {throw new SyntaxError('Unexpected token \'<\', "\n<!DOCTYPE "... is not valid JSON')},
    }),
    /未提供 \/Group\/SetNickname 接口/,
  )
})

test('TelegramInlineService parses #groupRef queries, builds mention/manage cards, and round-trips via_bot entities', () => {
  assert.deepEqual(parseInlineQuery('#12 张 帮我看下'), {kind: 'mention', groupRef: '12', rawText: '张 帮我看下'})
  assert.deepEqual(parseInlineQuery('#12 备注 核心群'), {kind: 'group_remark', groupRef: '12', value: '核心群'})
  assert.deepEqual(parseInlineQuery('#12 群名 新群聊'), {kind: 'group_name', groupRef: '12', value: '新群聊'})
  assert.deepEqual(parseInlineQuery('#12 群昵称 小明'), {kind: 'group_nick', groupRef: '12', value: '小明'})
  assert.deepEqual(parseInlineQuery('备注 -'), {kind: 'group_remark', groupRef: undefined, value: '-'})
  assert.deepEqual(parseInlineQuery('all 下午开会'), {kind: 'mention', groupRef: undefined, rawText: 'all 下午开会'})

  const rooms = [
    {id: 10, chatId: -10010, wxId: '10@chatroom', name: '产品群', alias: ''},
    {id: 12, chatId: -10012, wxId: '12@chatroom', name: '研发群', alias: '核心研发'},
  ]
  assert.deepEqual(resolveInlineTargetRooms(rooms, '12').map(r => r.wxId), ['12@chatroom'])
  assert.deepEqual(resolveInlineTargetRooms(rooms, undefined, -10012).map(r => r.wxId), ['12@chatroom', '10@chatroom'])
  // Map of chatId -> timestamp sorts strictly by most recent chat activity descending
  assert.deepEqual(
    resolveInlineTargetRooms(rooms, undefined, new Map([[-10010, 2000], [-10012, 1000]])).map(r => r.wxId),
    ['10@chatroom', '12@chatroom'],
  )
  assert.deepEqual(
    resolveInlineTargetRooms(rooms, undefined, new Map([[-10010, 1000], [-10012, 5000]])).map(r => r.wxId),
    ['12@chatroom', '10@chatroom'],
  )

  const shortcuts = buildInlineGroupShortcuts(12, '12@chatroom')
  assert.equal(shortcuts[0][0].switch_inline_query_current_chat, '#12 ')
  assert.equal(shortcuts[0][1].switch_inline_query_current_chat, '#12 备注 ')
  assert.equal(shortcuts[1][0].switch_inline_query_current_chat, '#12 群名 ')
  assert.equal(shortcuts[1][1].switch_inline_query_current_chat, '#12 群昵称 ')

  // Mention card with attached body & round-trip entity extraction
  const members = [
    {wxId: 'wxid_z1', name: '张伟', nickname: '阿伟', displayName: '张伟', hasAvatar: false},
    {wxId: 'wxid_ls', name: '李四', nickname: '李四', displayName: '李四', hasAvatar: false},
  ]
  const mentionResults = buildMentionInlineResults([{room: rooms[1], members}], '张 帮我看下', 'wxid_me', true)
  assert.equal(mentionResults.length, 1)
  assert.equal(mentionResults[0].title, '@张伟 帮我看下')
  const mentionHref = mentionResults[0].input_message_content.message_text.match(/href="([^"]+)"/)[1]
  assert.deepEqual(
    extractInlineActionFromMessage({text: '@张伟 帮我看下', entities: [{type: 'text_link', url: mentionHref}]}),
    {kind: 'mention', targetWxId: 'wxid_z1', roomWxId: '12@chatroom', text: '@张伟 帮我看下', mentionLabel: '@张伟', body: '帮我看下'},
  )

  // Bare @mention without body sets body="" so bot waits for message text
  const bareMentionResults = buildMentionInlineResults([{room: rooms[1], members}], '', 'wxid_me', true)
  const bareHref = bareMentionResults.find(r => r.title === '@张伟').input_message_content.message_text.match(/href="([^"]+)"/)[1]
  assert.deepEqual(
    extractInlineActionFromMessage({text: '@张伟', entities: [{type: 'text_link', offset: 0, length: 3, url: bareHref}]}),
    {kind: 'mention', targetWxId: 'wxid_z1', roomWxId: '12@chatroom', text: '@张伟', mentionLabel: '@张伟', body: ''},
  )

  // Group remark card & round-trip entity extraction
  const remarkResults = buildGroupManageInlineResults('group_remark', [rooms[1]], '新备注名称', '12')
  assert.equal(remarkResults.length, 1)
  assert.match(remarkResults[0].title, /修改「核心研发」群备注 → 新备注名称/)
  const remarkHref = remarkResults[0].input_message_content.message_text.match(/href="([^"]+)"/)[1]
  assert.deepEqual(
    extractInlineActionFromMessage({text: '✏️ 修改「核心研发」群备注 → 新备注名称', entities: [{type: 'text_link', url: remarkHref}]}),
    {kind: 'group_remark', roomWxId: '12@chatroom', value: '新备注名称'},
  )
})

test('TelegramBotClient handles owner-only inline_query and executes via_bot @mention & group remark/name actions without forwarding', async () => {
  const noop = () => undefined
  const forwarded = []
  const manageCalls = []
  const savedBindings = []
  const answered = []
  const sent = []

  const roomBinding = {id: 12, chatId: -10012, wxId: '12@chatroom', name: '研发群', alias: '', type: 1, isReceive: true, isForwardOthers: true}
  const wxClient = {
    hasReady: true,
    hasLogin: true,
    wxInfo: {wxid: 'wxid_me'},
    sendMessage: async m => {forwarded.push(m); return true},
    client: {Room: {find: async () => null}},
  }
  const telegram = new Proxy({}, {
    get: (_, method) => async (...args) => {
      sent.push({method, args})
      return {message_id: 900}
    },
  })

  const exports = {}
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, '../dist/client/TelegramBotClient.js'), 'utf8'), {
    exports, console, Buffer, process, setTimeout, clearTimeout, setInterval, clearInterval, URL,
    require: name => ({
      telegraf: {Markup},
      'telegraf/filters': {message: kind => `message:${kind}`},
      '../base/BaseClient': {AbstractClient: class {static getSpyClient(k) {return k === 'wxClient' ? wxClient : k === 'botClient' ? {client: {telegram}} : undefined}}},
      '../util/TelegramTopicUtils': require('../dist/util/TelegramTopicUtils'),
      '../util/TelegramPresentation': require('./helpers/telegram-presentation')(),
      '../util/TelegramRichCard': require('../dist/util/TelegramRichCard'),
      '../service/WechatVoiceButton': {voiceClickHandler: () => noop},
      '../util/FormatUtils': require('../dist/util/FormatUtils'),
      '../util/SafeError': {safeErrorDetails: e => String(e)},
      '../service/TelegramGroupMentionService': require('../dist/service/TelegramGroupMentionService'),
      '../service/TelegramInlineService': require('../dist/service/TelegramInlineService'),
      '../service/WechatGroupManageService': {
        GroupManageError,
        isEditableRoomWxId,
        setWechatGroupRemark: async (roomWxId, raw) => {manageCalls.push(['remark', roomWxId, raw]); return {roomWxId, remark: raw === '-' ? '' : raw}},
        setWechatGroupName: async (roomWxId, raw) => {manageCalls.push(['name', roomWxId, raw]); return {roomWxId, name: raw}},
        setWechatGroupSelfNickname: async (roomWxId, raw) => {manageCalls.push(['nick', roomWxId, raw]); return {roomWxId, nickname: raw}},
      },
      '../service/WechatFriendRemarkService': require('../dist/service/WechatFriendRemarkService'),
      '../webui/mentions': {
        createGroupMentionService: () => ({
          members: async () => [
            {wxId: 'wxid_z1', name: '张伟', nickname: '阿伟', displayName: '张伟', hasAvatar: false},
            {wxId: 'wxid_ls', name: '李四', nickname: '李四', displayName: '李四', hasAvatar: false},
          ],
        }),
      },
      '../webui/message-events': {messageEvents: {publish: noop}},
      '../i18n': {getInstance: () => ({t: k => k, getLanguage: () => 'zh-CN'})},
    }[name] || {}),
  })

  const client = Object.create(exports.TelegramBotClient.prototype)
  Object.assign(client, {
    i18n: {t: k => k, getLanguage: () => 'zh-CN'},
    logger: {info: noop, warn: noop, error: noop, debug: noop},
    configurationService: {getConfig: async () => ({chatId: 777})},
    bindGroupService: {
      getAll: async () => [roomBinding],
      getByWxId: async id => (id === '12@chatroom' ? roomBinding : undefined),
      resolveTelegram: async chatId => (chatId === -10012 ? roomBinding : undefined),
      createOrUpdate: async b => {savedBindings.push({...b})},
      isManagedForum: async () => false,
    },
    client: {telegram},
  })

  const handlers = new Map()
  const bot = {
    on: (ev, fn) => handlers.set(ev, fn),
    action: noop,
  }
  client.onMessage(bot)

  // 1. Non-owner inline_query returns empty results (no data leak)
  assert.ok(handlers.has('inline_query'), 'inline_query handler must be registered')
  client.inlineQuerySeq = 0
  await client.handleInlineQuery({
    from: {id: 999},
    inlineQuery: {query: '#12 张'},
    answerInlineQuery: async (results, opts) => {answered.push({results, opts})},
  })
  assert.equal(answered[0].results.length, 0)
  assert.equal(answered[0].opts.is_personal, true)

  // 2. Owner inline_query for #12 张 帮我看下 returns exact member card
  await client.handleInlineQuery({
    from: {id: 777},
    inlineQuery: {query: '#12 张 帮我看下'},
    answerInlineQuery: async (results, opts) => {answered.push({results, opts})},
  })
  assert.equal(answered[1].results.length, 1)
  assert.equal(answered[1].results[0].title, '@张伟 帮我看下')
  const mentionUrl = answered[1].results[0].input_message_content.message_text.match(/href="([^"]+)"/)[1]

  // 3. Owner via_bot inline @ message sends real WeChat mention with At=wxid_z1 and no duplicate forwarding
  await handlers.get('message:text')({
    from: {id: 777},
    chat: {id: -10012, type: 'supergroup'},
    botInfo: {id: 100},
    telegram,
    message: {
      message_id: 501,
      text: '@张伟 帮我看下',
      via_bot: {id: 100},
      entities: [{type: 'text_link', url: mentionUrl}],
    },
    reply: async text => sent.push({method: 'reply', args: [text]}),
  })
  assert.equal(forwarded.length, 1)
  assert.equal(forwarded[0].content, '@张伟 帮我看下')
  assert.equal(forwarded[0].param.at, 'wxid_z1')
  assert.equal(forwarded[0].param.mentionReactionMessageId, 501)

  // 4. Owner inline_query for group remark & group name -> via_bot executes API and never forwards to WeChat
  await client.handleInlineQuery({
    from: {id: 777},
    inlineQuery: {query: '#12 备注 核心研发群'},
    answerInlineQuery: async results => {answered.push({results})},
  })
  const remarkUrl = answered[2].results[0].input_message_content.message_text.match(/href="([^"]+)"/)[1]
  await handlers.get('message:text')({
    from: {id: 777},
    chat: {id: -10012, type: 'supergroup'},
    botInfo: {id: 100},
    telegram,
    message: {
      message_id: 502,
      text: '✏️ 修改「研发群」群备注 → 核心研发群',
      via_bot: {id: 100},
      entities: [{type: 'text_link', url: remarkUrl}],
    },
    reply: async text => sent.push({method: 'reply', args: [text]}),
  })

  await client.handleInlineQuery({
    from: {id: 777},
    inlineQuery: {query: '#12 群名 后端核心群'},
    answerInlineQuery: async results => {answered.push({results})},
  })
  const nameUrl = answered[3].results[0].input_message_content.message_text.match(/href="([^"]+)"/)[1]
  await handlers.get('message:text')({
    from: {id: 777},
    chat: {id: -10012, type: 'supergroup'},
    botInfo: {id: 100},
    telegram,
    message: {
      message_id: 503,
      text: '🏷 修改「核心研发群」群实际名称 → 后端核心群',
      via_bot: {id: 100},
      entities: [{type: 'text_link', url: nameUrl}],
    },
    reply: async text => sent.push({method: 'reply', args: [text]}),
  })

  assert.deepEqual(manageCalls, [
    ['remark', '12@chatroom', '核心研发群'],
    ['name', '12@chatroom', '后端核心群'],
  ])
  assert.equal(forwarded.length, 1, 'inline group management messages must never be forwarded to WeChat')
  assert.equal(savedBindings.at(-1).alias, '核心研发群')
  assert.equal(savedBindings.at(-1).name, '后端核心群')

  // 5. Bare "#" lists bound rooms immediately without fetching WeChat members
  await client.handleInlineQuery({
    from: {id: 777},
    inlineQuery: {query: '#'},
    answerInlineQuery: async results => {answered.push({results})},
  })
  assert.match(answered.at(-1).results[0].title, /^#12 /)

  // 6. Bare inline @ selection opens 1-tap multi-select picker already armed; tapping another member & sending text works with ZERO Confirm tap!
  const actionHandlers = []
  bot.action = (pattern, fn) => actionHandlers.push({pattern, fn})
  client.onBotAction(bot)
  const toggleAction = actionHandlers.find(h => typeof h.pattern?.test === 'function' && h.pattern.test('atm:t1:0'))
  assert.ok(toggleAction, 'atm:* toggle handler must be registered')

  await client.handleInlineQuery({
    from: {id: 777},
    inlineQuery: {query: '#12'},
    answerInlineQuery: async results => {answered.push({results})},
  })
  const bareZhangUrl = answered.at(-1).results.find(r => r.title === '@张伟').input_message_content.message_text.match(/href="([^"]+)"/)[1]
  await handlers.get('message:text')({
    from: {id: 777},
    chat: {id: -10012, type: 'supergroup'},
    botInfo: {id: 100},
    telegram,
    message: {
      message_id: 510,
      text: '@张伟',
      via_bot: {id: 100},
      entities: [{type: 'text_link', offset: 0, length: 3, url: bareZhangUrl}],
    },
    reply: async (text, opts) => {sent.push({method: 'reply', args: [text, opts]}); return {message_id: 910}},
  })
  assert.equal(forwarded.length, 1, 'bare inline @ must not immediately send empty mention to WeChat')
  const pickerSend = sent.findLast(s => s.method === 'callApi' && (s.args[0] === 'sendMessage' || s.args[0] === 'sendRichMessage'))
  assert.ok(pickerSend, 'bare inline @ should open multi-select picker card')
  const pickerMarkup = pickerSend.args[1].reply_markup.inline_keyboard
  const liSiBtn = pickerMarkup.flat().find(b => String(b.text || '').includes('李四'))
  assert.ok(liSiBtn, 'other group member should be 1-tap clickable directly on the picker card')

  // 1-tap 李四 right on the card -> immediately armed with @张伟 @李四 (no Confirm button click!)
  const matchToggle = liSiBtn.callback_data.match(/^atm:([a-z0-9]+):(\d+)$/)
  await toggleAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: matchToggle,
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async () => undefined,
  })
  assert.equal(forwarded.length, 1, 'toggling second member must still wait for message text')

  // Directly type and send message body (zero Confirm tap!) -> sends combined @张伟 @李四 with both At wxIds
  client.restoreIncomingEmoji = async t => t
  await handlers.get('message:text')({
    from: {id: 777},
    chat: {id: -10012, type: 'supergroup'},
    botInfo: {id: 100},
    telegram,
    message: {
      message_id: 512,
      text: '明天上午 10 点开会',
    },
    reply: async text => sent.push({method: 'reply', args: [text]}),
  })
  assert.equal(forwarded.length, 2)
  assert.equal(forwarded[1].content, '@张伟 @李四 明天上午 10 点开会')
  assert.equal(forwarded[1].param.at, 'wxid_z1,wxid_ls')
})

test('TelegramBotClient /group unified rich-text panel supports inline @ shortcut and in-place remark/name/nick editing', async () => {
  const noop = () => undefined
  const forwarded = []
  const manageCalls = []
  const savedBindings = []
  const apiCalls = []

  const roomBinding = {id: 12, chatId: -10012, wxId: '12@chatroom', name: '研发群', alias: '旧备注', type: 1, isReceive: true, isForwardOthers: true}
  const friendBinding = {id: 15, chatId: -10015, wxId: 'wxid_alice', name: 'Alice', alias: '阿丽', type: 0, isReceive: true, isForwardOthers: true}
  const wxClient = {
    hasReady: true,
    hasLogin: true,
    wxInfo: {wxid: 'wxid_me'},
    sendMessage: async m => {forwarded.push(m); return true},
    client: {Room: {find: async () => null}},
  }
  const telegram = {
    callApi: async (method, payload) => {
      apiCalls.push({method, payload})
      return {message_id: payload.message_id || 900}
    },
  }

  const richCardExports = {}
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, '../dist/util/TelegramRichCard.js'), 'utf8'), {
    exports: richCardExports, console, Buffer, process,
    require: name => ({
      './TelegramPresentation': {telegramDisplay: {allows: () => true}},
      './TelegramArticleMessage': require('../dist/util/TelegramArticleMessage'),
      './DirectoryPageDelivery': require('../dist/util/DirectoryPageDelivery'),
    }[name] || require(name)),
  })

  const exports = {}
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, '../dist/client/TelegramBotClient.js'), 'utf8'), {
    exports, console, Buffer, process, setTimeout, clearTimeout, setInterval, clearInterval, URL,
    require: name => ({
      telegraf: {Markup},
      'telegraf/filters': {message: kind => `message:${kind}`},
      '../base/BaseClient': {AbstractClient: class {static getSpyClient(k) {return k === 'wxClient' ? wxClient : k === 'botClient' ? {client: {telegram}} : undefined}}},
      '../util/TelegramTopicUtils': require('../dist/util/TelegramTopicUtils'),
      '../util/TelegramPresentation': {telegramDisplay: {allows: () => true}},
      '../util/TelegramRichCard': richCardExports,
      '../service/WechatVoiceButton': {voiceClickHandler: () => noop},
      '../util/FormatUtils': require('../dist/util/FormatUtils'),
      '../util/SafeError': {safeErrorDetails: e => String(e)},
      '../service/TelegramGroupMentionService': require('../dist/service/TelegramGroupMentionService'),
      '../service/TelegramInlineService': require('../dist/service/TelegramInlineService'),
      '../service/TelegramCommandHelper': {setCommand: noop, setSimpleCommandHandler: noop},
      '../service/WechatGroupManageService': {
        GroupManageError,
        isEditableRoomWxId,
        setWechatGroupRemark: async (roomWxId, raw) => {manageCalls.push(['remark', roomWxId, raw]); return {roomWxId, remark: raw === '-' ? '' : raw}},
        setWechatGroupName: async (roomWxId, raw) => {manageCalls.push(['name', roomWxId, raw]); return {roomWxId, name: raw}},
        setWechatGroupSelfNickname: async (roomWxId, raw) => {manageCalls.push(['nick', roomWxId, raw]); return {roomWxId, nickname: raw === '-' ? '' : raw}},
      },
      '../service/WechatFriendRemarkService': require('../dist/service/WechatFriendRemarkService'),
      '../repository/WxRoomRepository': {WxRoomRepository: {getInstance: () => ({getAll: async () => []})}},
      '../webui/mentions': {
        createGroupMentionService: () => ({
          members: async () => [{wxId: 'wxid_me', name: 'Me', nickname: 'Me', displayName: '群主昵称', hasAvatar: false}],
        }),
      },
      '../webui/message-events': {messageEvents: {publish: noop}},
      '../i18n': {getInstance: () => ({t: k => k, getLanguage: () => 'zh-CN'})},
    }[name] || {}),
  })

  const client = Object.create(exports.TelegramBotClient.prototype)
  Object.assign(client, {
    i18n: {t: k => k, getLanguage: () => 'zh-CN'},
    logger: {info: noop, warn: noop, error: noop, debug: noop},
    configurationService: {getConfig: async () => ({chatId: 777})},
    bindGroupService: {
      getAll: async () => [roomBinding, friendBinding],
      getByWxId: async id => (id === '12@chatroom' ? roomBinding : undefined),
      resolveTelegram: async chatId => (chatId === -10012 ? roomBinding : chatId === -10015 ? friendBinding : undefined),
      createOrUpdate: async b => {savedBindings.push({...b})},
      isManagedForum: async () => false,
    },
    resolveFriendDisplayName: async () => 'Alice',
    client: {telegram},
  })

  const messageHandlers = new Map()
  const actionHandlers = []
  const bot = {
    on: (ev, fn) => messageHandlers.set(ev, fn),
    action: (pattern, fn) => actionHandlers.push({pattern, fn}),
  }
  client.onMessage(bot)
  client.onBotAction(bot)
  const gmAction = actionHandlers.find(h => typeof h.pattern?.test === 'function' && h.pattern.test('gm:remark'))
  assert.ok(gmAction, 'gm:* callback handler must be registered')

  // 1. /group renders native rich_message panel with inline @ button & gm:* buttons
  await client.handleGroupPanelCommand({
    chat: {id: -10012, type: 'supergroup'},
    message: {message_id: 10},
    telegram,
    reply: async () => ({message_id: 11}),
  }, '')
  assert.equal(apiCalls[0].method, 'sendRichMessage')
  assert.match(apiCalls[0].payload.rich_message.html, /旧备注 · 微信群管理/)
  assert.match(apiCalls[0].payload.rich_message.html, /群主昵称/)
  const kb = apiCalls[0].payload.reply_markup.inline_keyboard
  assert.equal(kb[0][0].callback_data, 'gm:at')
  assert.equal(kb[0][1].switch_inline_query_current_chat, '#12 ')
  assert.deepEqual(Array.from(kb[1], b => b.callback_data), ['gm:remark', 'gm:name'])
  assert.deepEqual(Array.from(kb[2], b => b.callback_data), ['gm:nick', 'gm:refresh'])

  // 2. Click gm:remark -> edits same card in-place with cancel button; gm:cancel restores panel
  const cbAnswers = []
  await gmAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: ['gm:remark', 'remark'],
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async text => cbAnswers.push(text),
  })
  assert.equal(apiCalls[1].method, 'editMessageText')
  assert.equal(apiCalls[1].payload.message_id, 900)
  assert.match(apiCalls[1].payload.rich_message.html, /修改群备注/)
  assert.equal(apiCalls[1].payload.reply_markup.inline_keyboard[0][0].callback_data, 'gm:cancel')

  await gmAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: ['gm:cancel', 'cancel'],
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async text => cbAnswers.push(text),
  })
  assert.equal(apiCalls[2].method, 'editMessageText')
  assert.match(apiCalls[2].payload.rich_message.html, /微信群管理/)

  // 3. Click gm:name and send plain text -> calls SetChatRoomName, updates panel in-place, never forwards to WeChat
  await gmAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: ['gm:name', 'name'],
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async text => cbAnswers.push(text),
  })
  await messageHandlers.get('message:text')({
    from: {id: 777},
    chat: {id: -10012, type: 'supergroup'},
    botInfo: {id: 100},
    telegram,
    message: {message_id: 905, text: '新核心群名'},
    reply: async () => ({message_id: 906}),
  })
  assert.deepEqual(manageCalls, [['name', '12@chatroom', '新核心群名']])
  assert.equal(forwarded.length, 0, 'group manage prompt reply must never forward to WeChat')
  assert.equal(savedBindings.at(-1).name, '新核心群名')
  const updatedPanelCall = apiCalls.at(-1)
  assert.equal(updatedPanelCall.method, 'editMessageText')
  assert.equal(updatedPanelCall.payload.message_id, 900)
  assert.match(updatedPanelCall.payload.rich_message.html, /群实际名称已更新为/)
  assert.match(updatedPanelCall.payload.rich_message.html, /新核心群名/)

  // 4. /group in a 1-on-1 friend chat shows rich friend remark card
  await client.handleGroupPanelCommand({
    chat: {id: -10015, type: 'supergroup'},
    message: {message_id: 20},
    telegram,
    reply: async () => ({message_id: 21}),
  }, '')
  const friendCard = apiCalls.at(-1)
  assert.equal(friendCard.method, 'sendRichMessage')
  assert.match(friendCard.payload.rich_message.html, /Alice · 好友管理/)
  assert.match(friendCard.payload.reply_markup.inline_keyboard[0][0].callback_data, /^rmk:/)
})
