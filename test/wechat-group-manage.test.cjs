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
    /未提供 \/Group\/SetNickname 接口.*v6\.0\.42/,
  )
})

test('TelegramBotClient /group rich panel supports in-place remark/name/nick editing and zero-confirm multi-select @', async () => {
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
      '../util/BotUiEmoji': require('../dist/util/BotUiEmoji'),
      '../service/WechatVoiceButton': {voiceClickHandler: () => noop},
      '../util/FormatUtils': require('../dist/util/FormatUtils'),
      '../util/SafeError': {safeErrorDetails: e => String(e)},
      '../service/TelegramGroupMentionService': require('../dist/service/TelegramGroupMentionService'),
      '../service/TelegramCommandHelper': {setCommand: noop, setSimpleCommandHandler: noop},
      '../service/ChatForumService': {ChatForumService: {getInstance: () => ({getMode: async () => 'off', isEnabled: async () => false, isManagedForum: async () => false})}, isForumTopicsMode: v => ['off', 'categorized', 'unified'].includes(v)},
      '../service/ForumMigrationService': {ForumMigrationService: {getInstance: () => ({getProgress: () => ({running: false}), isRunning: () => false})}},
      '../service/TelegramAutoArchiveService': {TelegramAutoArchiveService: {triggerActiveSweep: noop}},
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
          members: async () => [
            {wxId: 'wxid_me', name: 'Me', nickname: 'Me', displayName: '群主昵称', hasAvatar: false},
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
      getAll: async () => [roomBinding, friendBinding],
      getAllBindings: async () => [roomBinding, friendBinding],
      getByWxId: async id => (id === '12@chatroom' ? roomBinding : undefined),
      getBindingByWxId: async id => (id === '12@chatroom' ? roomBinding : undefined),
      resolveTelegram: async chatId => (chatId === -10012 ? roomBinding : chatId === -10015 ? friendBinding : undefined),
      createOrUpdate: async b => {savedBindings.push({...b})},
      isManagedForum: async () => false,
    },
    resolveFriendDisplayName: async () => 'Alice',
    restoreIncomingEmoji: async t => t,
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
  assert.equal(messageHandlers.has('inline_query'), false, 'inline_query must be completely removed')

  const gmAction = actionHandlers.find(h => typeof h.pattern?.test === 'function' && h.pattern.test('gm:remark'))
  const toggleAction = actionHandlers.find(h => typeof h.pattern?.test === 'function' && h.pattern.test('atm:t1:0'))
  assert.ok(gmAction, 'gm:* callback handler must be registered')
  assert.ok(toggleAction, 'atm:* toggle handler must be registered')

  // 1. /group renders clean native rich_message panel with gm:at / gm:remark / gm:name / gm:nick / gm:refresh (no inline button)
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
  assert.deepEqual(Array.from(kb[0], b => b.callback_data), ['gm:at'])
  assert.deepEqual(Array.from(kb[1], b => b.callback_data), ['gm:remark', 'gm:name'])
  assert.deepEqual(Array.from(kb[2], b => b.callback_data), ['gm:nick', 'gm:refresh'])

  // 2. Click gm:remark -> edits in-place; gm:cancel restores panel
  await gmAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: ['gm:remark', 'remark'],
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async () => undefined,
  })
  assert.equal(apiCalls[1].method, 'editMessageText')
  assert.equal(apiCalls[1].payload.reply_markup.inline_keyboard[0][0].callback_data, 'gm:cancel')

  await gmAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: ['gm:cancel', 'cancel'],
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async () => undefined,
  })
  assert.match(apiCalls[2].payload.rich_message.html, /微信群管理/)

  // 3. Click gm:name and send plain text -> updates WeChat, edits panel in-place, never forwards to WeChat
  await gmAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: ['gm:name', 'name'],
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async () => undefined,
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
  assert.equal(forwarded.length, 0)
  assert.equal(savedBindings.at(-1).name, '新核心群名')
  assert.match(apiCalls.at(-1).payload.rich_message.html, /新核心群名/)

  // 4. Click gm:at -> 1-tap select 2 members -> directly send text WITHOUT Confirm button!
  await gmAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: ['gm:at', 'at'],
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async () => undefined,
  })
  const atPickerKb = apiCalls.at(-1).payload.reply_markup.inline_keyboard
  assert.equal(atPickerKb[0][0].text, '@所有人')
  assert.equal(atPickerKb[atPickerKb.length - 1][0].text, '下一步')
  const memberBtn0 = atPickerKb[1][0].callback_data
  const memberBtn1 = atPickerKb[1][1].callback_data
  await toggleAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: memberBtn0.match(/^atm:([a-z0-9]+):(\d+)$/),
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async () => undefined,
  })
  const afterFirstToggleKb = apiCalls.at(-1).payload.reply_markup.inline_keyboard
  assert.equal(afterFirstToggleKb[1][0].text, '✓ 张伟')
  assert.equal(afterFirstToggleKb[afterFirstToggleKb.length - 1][0].text, '下一步（已选 1 人）')
  await toggleAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: memberBtn1.match(/^atm:([a-z0-9]+):(\d+)$/),
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async () => undefined,
  })
  await messageHandlers.get('message:text')({
    from: {id: 777},
    chat: {id: -10012, type: 'supergroup'},
    botInfo: {id: 100},
    telegram,
    message: {message_id: 907, text: '明天上午开会'},
    reply: async () => ({message_id: 908}),
  })
  assert.equal(forwarded.length, 1)
  assert.equal(forwarded[0].content, '@张伟\u2005@李四\u2005明天上午开会')
  assert.equal(forwarded[0].param.at, 'wxid_z1,wxid_ls')

  // 4b. Clicking @所有人 shows inline ❌ 取消 button and clicking it clears pendingAtPrompts
  await gmAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: ['gm:at', 'at'],
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async () => undefined,
  })
  const selectAllCb = apiCalls.at(-1).payload.reply_markup.inline_keyboard[0][0].callback_data
  const selectAllAction = actionHandlers.find(a => typeof a.pattern?.test === 'function' && a.pattern.test(selectAllCb))
  await selectAllAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: selectAllCb.match(/^ata:/),
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async () => undefined,
  })
  const afterSelectAll = apiCalls.at(-1).payload
  const cancelBtn = afterSelectAll.reply_markup?.inline_keyboard?.[0]?.[0]
  assert.equal(cancelBtn?.text, '❌ 取消')
  assert.match(cancelBtn?.callback_data || '', /^atx:/)
  const cancelAction = actionHandlers.find(a => typeof a.pattern?.test === 'function' && a.pattern.test(cancelBtn.callback_data))
  await cancelAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: cancelBtn.callback_data.match(/^atx:/),
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async () => undefined,
  })
  assert.equal(client.pendingAtPrompts.size, 0)

  // 5. /group in a 1-on-1 friend chat shows rich friend remark card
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
