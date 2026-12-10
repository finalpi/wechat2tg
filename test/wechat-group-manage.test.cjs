/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const vm = require('node:vm')
const {Markup} = require('telegraf')

const {
  CHATROOM_ADMIN_FLAG,
  isEditableRoomWxId,
  getWechatRoomManagementInfo,
  assertWechatRoomAdmin,
  setWechatGroupRemark,
  setWechatGroupName,
  setWechatGroupAnnouncement,
  setWechatGroupSelfNickname,
  createWechatGroup,
  inviteWechatGroupMembers,
  quitWechatGroup,
  GroupManageError,
} = require('../dist/service/WechatGroupManageService')
const {
  isDeletableFriendWxId,
  deleteWechatFriend,
  FriendRemarkError,
} = require('../dist/service/WechatFriendRemarkService')
const {TelegramGroupActionHandler} = require('../dist/service/TelegramGroupActionHandler')
const {createWebUIServer} = require('../dist/webui/server')

function makeRoomInfoDeps({selfWxId = 'wxid_me', ownerWxId = 'wxid_me', selfFlag = 0, memberCount = 12, announcement = '旧公告'} = {}) {
  return {
    getWxid: async () => selfWxId,
    getChatRoomInfo: async () => ({
      data: {
        Success: true,
        Code: 0,
        Data: {
          ContactList: [{
            NickName: {string: '测试核心群'},
            ChatRoomOwner: ownerWxId,
            NewChatroomData: {
              MemberCount: memberCount,
              ChatRoomMember: [{UserName: selfWxId, ChatroomMemberFlag: selfFlag}],
            },
          }],
        },
      },
    }),
    getChatRoomMemberDetail: async () => ({
      data: {
        Success: true,
        Code: 0,
        Data: {
          NewChatroomData: {
            MemberCount: memberCount,
            ChatRoomMember: [{UserName: selfWxId, ChatroomMemberFlag: selfFlag}],
          },
        },
      },
    }),
    getChatRoomInfoDetail: async () => ({
      data: {
        Success: true,
        Code: 0,
        Data: {
          Announcement: announcement,
          AnnouncementEditor: ownerWxId,
          AnnouncementPublishTime: 1700000000,
        },
      },
    }),
  }
}

test('WechatGroupManageService enforces owner/admin permission on rename & announcement and validates inputs', async () => {
  assert.equal(isEditableRoomWxId('48375430841@chatroom'), true)
  assert.equal(isEditableRoomWxId('wxid_friend'), false)
  assert.equal(isEditableRoomWxId('gh_official'), false)

  const calls = []
  const ok = async body => {
    calls.push(body)
    return {data: {Success: true, Code: 0, Data: {OplogRet: {Ret: [0]}}}}
  }

  // 1. Owner can rename and set/clear announcement
  const ownerDeps = {
    ...makeRoomInfoDeps({selfWxId: 'wxid_me', ownerWxId: 'wxid_me', selfFlag: 0}),
    setChatRoomRemarks: ok,
    setChatRoomName: ok,
    setChatRoomAnnouncement: ok,
    setNickname: ok,
  }
  const ownerInfo = await getWechatRoomManagementInfo('100@chatroom', ownerDeps)
  assert.equal(ownerInfo.isOwner, true)
  assert.equal(ownerInfo.isAdmin, true)
  assert.equal(ownerInfo.announcement, '旧公告')

  assert.deepEqual(await setWechatGroupRemark('100@chatroom', '核心研发群', ownerDeps), {roomWxId: '100@chatroom', remark: '核心研发群'})
  assert.deepEqual(await setWechatGroupRemark('100@chatroom', '-', ownerDeps), {roomWxId: '100@chatroom', remark: ''})
  assert.deepEqual(await setWechatGroupName('100@chatroom', '后端技术群', ownerDeps), {roomWxId: '100@chatroom', name: '后端技术群'})
  assert.deepEqual(await setWechatGroupAnnouncement('100@chatroom', '周五晚发布', ownerDeps), {roomWxId: '100@chatroom', announcement: '周五晚发布'})
  assert.deepEqual(await setWechatGroupAnnouncement('100@chatroom', '-', ownerDeps), {roomWxId: '100@chatroom', announcement: ''})
  assert.deepEqual(await setWechatGroupSelfNickname('100@chatroom', '老王', ownerDeps), {roomWxId: '100@chatroom', nickname: '老王'})
  assert.deepEqual(await setWechatGroupSelfNickname('100@chatroom', 'clear', ownerDeps), {roomWxId: '100@chatroom', nickname: ''})

  assert.deepEqual(calls, [
    {Wxid: 'wxid_me', QID: '100@chatroom', Content: '核心研发群'},
    {Wxid: 'wxid_me', QID: '100@chatroom', Content: ''},
    {Wxid: 'wxid_me', QID: '100@chatroom', Content: '后端技术群'},
    {Wxid: 'wxid_me', QID: '100@chatroom', Content: '周五晚发布'},
    {Wxid: 'wxid_me', QID: '100@chatroom', Content: ''},
    {Wxid: 'wxid_me', QID: '100@chatroom', Content: '老王'},
    {Wxid: 'wxid_me', QID: '100@chatroom', Content: ''},
  ])

  // 2. Group Admin (not owner, but ChatroomMemberFlag & 2048) is allowed
  const adminDeps = {
    ...makeRoomInfoDeps({selfWxId: 'wxid_me', ownerWxId: 'wxid_boss', selfFlag: CHATROOM_ADMIN_FLAG}),
    setChatRoomName: ok,
    setChatRoomAnnouncement: ok,
  }
  const adminInfo = await assertWechatRoomAdmin('100@chatroom', '修改群名', adminDeps)
  assert.equal(adminInfo.isOwner, false)
  assert.equal(adminInfo.isAdmin, true)
  assert.deepEqual(await setWechatGroupName('100@chatroom', '管理员改名', adminDeps), {roomWxId: '100@chatroom', name: '管理员改名'})
  assert.deepEqual(await setWechatGroupAnnouncement('100@chatroom', '管理员公告', adminDeps), {roomWxId: '100@chatroom', announcement: '管理员公告'})

  // 3. Regular member (not owner, flag=0) is strictly blocked from renaming or editing announcement
  const memberDeps = {
    ...makeRoomInfoDeps({selfWxId: 'wxid_me', ownerWxId: 'wxid_boss', selfFlag: 0}),
    setChatRoomName: async () => {throw new Error('must not be called')},
    setChatRoomAnnouncement: async () => {throw new Error('must not be called')},
  }
  await assert.rejects(
    () => setWechatGroupName('100@chatroom', '普通成员尝试改名', memberDeps),
    err => err instanceof GroupManageError && err.code === 'notRoomAdmin',
  )
  await assert.rejects(
    () => setWechatGroupAnnouncement('100@chatroom', '普通成员尝试发公告', memberDeps),
    err => err instanceof GroupManageError && err.code === 'notRoomAdmin',
  )

  await assert.rejects(() => setWechatGroupName('100@chatroom', '   ', ownerDeps), GroupManageError)
  await assert.rejects(() => setWechatGroupRemark('wxid_friend', '测试', ownerDeps), GroupManageError)
  await assert.rejects(
    () => setWechatGroupSelfNickname('100@chatroom', '测试', {
      getWxid: async () => 'wxid_me',
      setNickname: async () => {throw new SyntaxError('Unexpected token \'<\', "\n<!DOCTYPE "... is not valid JSON')},
    }),
    /未提供 \/Group\/SetNickname 接口.*v6\.0\.42/,
  )
})

test('createWechatGroup, inviteWechatGroupMembers, quitWechatGroup, and deleteWechatFriend work with full validation', async () => {
  // 1. Create group with optional initial name
  const createdCalls = []
  const created = await createWechatGroup(['wxid_a', 'wxid_b', 'wxid_me', 'wxid_a'], '项目攻坚群', {
    getWxid: async () => 'wxid_me',
    createChatRoom: async body => {
      createdCalls.push(['create', body])
      return {data: {Success: true, Code: 0, Data: {ChatRoomName: {string: '888@chatroom'}, Topic: {string: ''}}}}
    },
    setChatRoomName: async body => {
      createdCalls.push(['rename', body])
      return {data: {Success: true, Code: 0, Data: {OplogRet: {Ret: [0]}}}}
    },
  })
  assert.deepEqual(created, {roomWxId: '888@chatroom', name: '项目攻坚群', memberWxIds: ['wxid_a', 'wxid_b']})
  assert.deepEqual(createdCalls, [
    ['create', {Wxid: 'wxid_me', ToWxids: 'wxid_a,wxid_b'}],
    ['rename', {Wxid: 'wxid_me', QID: '888@chatroom', Content: '项目攻坚群'}],
  ])
  await assert.rejects(
    () => createWechatGroup(['wxid_only_one'], '', {getWxid: async () => 'wxid_me'}),
    err => err instanceof GroupManageError && err.code === 'tooFewMembers',
  )

  // 2. Invite members: <=40 uses AddChatRoomMember
  const addedCalls = []
  const added = await inviteWechatGroupMembers('100@chatroom', ['wxid_c'], {
    ...makeRoomInfoDeps({memberCount: 15}),
    addChatRoomMember: async body => {addedCalls.push(['add', body]); return {data: {Success: true, Code: 0, Data: {}}}},
    inviteChatRoomMember: async () => {throw new Error('should not call invite')},
  })
  assert.deepEqual(added, {roomWxId: '100@chatroom', memberWxIds: ['wxid_c'], mode: 'added'})
  assert.equal(addedCalls.length, 1)

  // 3. Invite members: >=40 goes directly to InviteChatRoomMember
  const invitedCalls = []
  const invited = await inviteWechatGroupMembers('100@chatroom', ['wxid_d'], {
    ...makeRoomInfoDeps({memberCount: 45}),
    addChatRoomMember: async () => {throw new Error('should not call add for >=40')},
    inviteChatRoomMember: async body => {invitedCalls.push(['invite', body]); return {data: {Success: true, Code: 0, Data: {}}}},
  })
  assert.deepEqual(invited, {roomWxId: '100@chatroom', memberWxIds: ['wxid_d'], mode: 'invited'})
  assert.equal(invitedCalls.length, 1)

  // 4. Invite members: AddChatRoomMember failure falls back smoothly to InviteChatRoomMember
  const fallbackCalls = []
  const fallback = await inviteWechatGroupMembers('100@chatroom', ['wxid_e'], {
    ...makeRoomInfoDeps({memberCount: 20}),
    addChatRoomMember: async () => ({data: {Success: false, Code: -1, Message: '需群主确认'}}),
    inviteChatRoomMember: async body => {fallbackCalls.push(body); return {data: {Success: true, Code: 0, Data: {}}}},
  })
  assert.deepEqual(fallback, {roomWxId: '100@chatroom', memberWxIds: ['wxid_e'], mode: 'invited'})
  assert.equal(fallbackCalls.length, 1)

  // 5. Quit group
  const quitCalls = []
  const quitRes = await quitWechatGroup('100@chatroom', {
    getWxid: async () => 'wxid_me',
    quitChatRoom: async body => {quitCalls.push(body); return {data: {Success: true, Code: 0, Data: {OplogRet: {Ret: [0]}}}}},
  })
  assert.deepEqual(quitRes, {roomWxId: '100@chatroom'})
  assert.deepEqual(quitCalls, [{Wxid: 'wxid_me', QID: '100@chatroom'}])

  // 6. Delete friend
  assert.equal(isDeletableFriendWxId('wxid_friend', 'wxid_me'), true)
  assert.equal(isDeletableFriendWxId('wxid_me', 'wxid_me'), false)
  assert.equal(isDeletableFriendWxId('filehelper', 'wxid_me'), false)
  assert.equal(isDeletableFriendWxId('100@chatroom', 'wxid_me'), false)
  assert.equal(isDeletableFriendWxId('gh_123', 'wxid_me'), false)

  const delCalls = []
  const delRes = await deleteWechatFriend('wxid_friend', {
    getWxid: async () => 'wxid_me',
    deleteFriend: async body => {delCalls.push(body); return {data: {Success: true, Code: 0, Data: {OplogRet: {Ret: [0]}}}}},
  })
  assert.deepEqual(delRes, {wxId: 'wxid_friend'})
  assert.deepEqual(delCalls, [{Wxid: 'wxid_me', ToWxid: 'wxid_friend'}])
  await assert.rejects(
    () => deleteWechatFriend('wxid_me', {getWxid: async () => 'wxid_me'}),
    err => err instanceof FriendRemarkError && err.code === 'invalidFriend',
  )
})

test('TelegramGroupActionHandler handles multi-select create group, invite members, and delete friend confirmation', async () => {
  const apiCalls = []
  const telegram = {
    callApi: async (method, payload) => {
      apiCalls.push({method, payload})
      return {message_id: payload.message_id || 500}
    },
  }
  const createdEvents = []
  const deletedEvents = []
  const handler = new TelegramGroupActionHandler({
    isWechatLoggedIn: () => true,
    getSelfWxId: () => 'wxid_me',
    listInvitableFriends: async () => [
      {wxId: 'wxid_a', name: '张三', searchText: '张三'},
      {wxId: 'wxid_b', name: '李四', searchText: '李四'},
      {wxId: 'wxid_c', name: '王五', searchText: '王五'},
    ],
    createGroup: async (ids, name) => ({roomWxId: '999@chatroom', name: name || '新群', memberWxIds: ids}),
    deleteFriend: async wxId => ({wxId}),
    onGroupCreated: async (roomWxId, name) => {createdEvents.push([roomWxId, name])},
    onFriendDeleted: async wxId => {deletedEvents.push(wxId)},
  })

  const baseCtx = {chat: {id: 777}, from: {id: 777}, telegram, reply: async () => ({message_id: 501}), answerCbQuery: async () => undefined}
  await handler.openCreateGroupPicker(baseCtx, '周末爬山群')
  const pickerKb = apiCalls.at(-1).payload.reply_markup.inline_keyboard
  const cb0 = pickerKb[0][0].callback_data // ga:t:<sid>:0
  const cb1 = pickerKb[0][1].callback_data // ga:t:<sid>:1
  const sid = cb0.split(':')[2]

  const cbCtx = {...baseCtx, callbackQuery: {message: {message_id: 500, chat: {id: 777}}}}
  await handler.handleCallback(cbCtx, 't', sid, '0')
  await handler.handleCallback(cbCtx, 't', sid, '1')
  await handler.handleCallback(cbCtx, 'go', sid)
  assert.deepEqual(createdEvents, [['999@chatroom', '周末爬山群']])

  // Delete friend requires 2-step confirmation
  const delCb = handler.createDeleteFriendCallback(777, 'wxid_a', '张三')
  assert.match(delCb, /^ga:df:/)
  const delSid = delCb.split(':')[2]
  await handler.handleCallback(cbCtx, 'df', delSid)
  assert.equal(deletedEvents.length, 0)
  await handler.handleCallback(cbCtx, 'dfc', delSid)
  assert.deepEqual(deletedEvents, ['wxid_a'])
})

test('TelegramBotClient /group rich panel shows admin controls only for admins, supports announce & quit confirm, and friend delete', async () => {
  const noop = () => undefined
  const forwarded = []
  const manageCalls = []
  const savedBindings = []
  const removedBindings = []
  const apiCalls = []
  let currentIsAdmin = true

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
      '../service/TelegramGroupActionHandler': {TelegramGroupActionHandler},
      '../service/TelegramCommandHelper': {setCommand: noop, setSimpleCommandHandler: noop},
      '../service/ChatForumService': {ChatForumService: {getInstance: () => ({getMode: async () => 'off', isEnabled: async () => false, isManagedForum: async () => false})}, isForumTopicsMode: v => ['off', 'categorized', 'unified'].includes(v)},
      '../service/ForumMigrationService': {ForumMigrationService: {getInstance: () => ({getProgress: () => ({running: false}), isRunning: () => false})}},
      '../service/TelegramAutoArchiveService': {TelegramAutoArchiveService: {triggerActiveSweep: noop}},
      '../service/WechatGroupManageService': {
        GroupManageError,
        isEditableRoomWxId,
        isInvitableMemberWxId: require('../dist/service/WechatGroupManageService').isInvitableMemberWxId,
        getWechatRoomManagementInfo: async roomWxId => ({
          roomWxId,
          selfWxId: 'wxid_me',
          name: '研发群',
          ownerWxId: currentIsAdmin ? 'wxid_me' : 'wxid_boss',
          isOwner: currentIsAdmin,
          isAdmin: currentIsAdmin,
          memberCount: 3,
          announcement: '初始群公告',
          announcementEditor: 'wxid_me',
          announcementPublishTime: 0,
        }),
        assertWechatRoomAdmin: async (roomWxId, label) => {
          if (!currentIsAdmin) throw new GroupManageError('notRoomAdmin', `权限不足：仅群主或群管理员可以${label}`)
          return {roomWxId, selfWxId: 'wxid_me', isAdmin: true, isOwner: true}
        },
        setWechatGroupRemark: async (roomWxId, raw) => {manageCalls.push(['remark', roomWxId, raw]); return {roomWxId, remark: raw === '-' ? '' : raw}},
        setWechatGroupName: async (roomWxId, raw) => {manageCalls.push(['name', roomWxId, raw]); return {roomWxId, name: raw}},
        setWechatGroupAnnouncement: async (roomWxId, raw) => {manageCalls.push(['announce', roomWxId, raw]); return {roomWxId, announcement: raw === '-' ? '' : raw}},
        setWechatGroupSelfNickname: async (roomWxId, raw) => {manageCalls.push(['nick', roomWxId, raw]); return {roomWxId, nickname: raw === '-' ? '' : raw}},
        quitWechatGroup: async roomWxId => {manageCalls.push(['quit', roomWxId]); return {roomWxId}},
      },
      '../service/WechatFriendRemarkService': require('../dist/service/WechatFriendRemarkService'),
      '../repository/WxRoomRepository': {WxRoomRepository: {getInstance: () => ({getAll: async () => [], deleteByChatroomId: async () => undefined})}},
      '../repository/WxContactRepository': {WxContactRepository: {getInstance: () => ({getAll: async () => [], deleteByUserName: async () => undefined})}},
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
      removeByChatIdOrWxId: async (chatId, wxId) => {removedBindings.push([chatId, wxId])},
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

  const gmAction = actionHandlers.find(h => typeof h.pattern?.test === 'function' && h.pattern.test('gm:remark'))
  assert.ok(gmAction, 'gm:* callback handler must be registered')

  // 1. Admin sees rename + announce buttons
  await client.handleGroupPanelCommand({
    chat: {id: -10012, type: 'supergroup'},
    message: {message_id: 10},
    telegram,
    reply: async () => ({message_id: 11}),
  }, '')
  const kbAdmin = apiCalls.at(-1).payload.reply_markup.inline_keyboard.flat().map(b => b.callback_data)
  assert(kbAdmin.includes('gm:name'))
  assert(kbAdmin.includes('gm:announce'))
  assert(kbAdmin.includes('gm:invite'))
  assert(kbAdmin.includes('gm:quit'))

  // 2. Non-admin does NOT see gm:name or gm:announce and callback rejects with alert
  currentIsAdmin = false
  await client.handleGroupPanelCommand({
    chat: {id: -10012, type: 'supergroup'},
    message: {message_id: 12},
    telegram,
    reply: async () => ({message_id: 13}),
  }, '')
  const kbMember = apiCalls.at(-1).payload.reply_markup.inline_keyboard.flat().map(b => b.callback_data)
  assert(!kbMember.includes('gm:name'))
  assert(!kbMember.includes('gm:announce'))
  let alertMsg = ''
  await gmAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: ['gm:announce', 'announce'],
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async msg => {alertMsg = msg},
  })
  assert.match(alertMsg, /仅群主或群管理员/)

  // 3. Admin edits announcement via panel prompt
  currentIsAdmin = true
  await gmAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: ['gm:announce', 'announce'],
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async () => undefined,
  })
  await messageHandlers.get('message:text')({
    from: {id: 777},
    chat: {id: -10012, type: 'supergroup'},
    botInfo: {id: 100},
    telegram,
    message: {message_id: 905, text: '新群公告内容'},
    reply: async () => ({message_id: 906}),
  })
  assert.deepEqual(manageCalls.at(-1), ['announce', '12@chatroom', '新群公告内容'])
  assert.equal(forwarded.length, 0)

  // 4. Quit group requires confirmation then cleans up binding
  await gmAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: ['gm:quit', 'quit'],
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async () => undefined,
  })
  assert.equal(removedBindings.length, 0)
  await gmAction.fn({
    chat: {id: -10012, type: 'supergroup'},
    match: ['gm:quit_confirm', 'quit_confirm'],
    callbackQuery: {message: {message_id: 900, chat: {id: -10012}}},
    telegram,
    answerCbQuery: async () => undefined,
  })
  assert.deepEqual(manageCalls.at(-1), ['quit', '12@chatroom'])
  assert.deepEqual(removedBindings, [[-10012, '12@chatroom']])

  // 5. /group in 1-on-1 friend chat shows both Remark and Delete Friend buttons
  await client.handleGroupPanelCommand({
    chat: {id: -10015, type: 'supergroup'},
    message: {message_id: 20},
    telegram,
    reply: async () => ({message_id: 21}),
  }, '')
  const friendButtons = apiCalls.at(-1).payload.reply_markup.inline_keyboard[0].map(b => b.callback_data)
  assert(friendButtons.some(cb => cb.startsWith('rmk:')))
  assert(friendButtons.some(cb => cb.startsWith('ga:df:')))
})

test('WebUI group & friend management endpoints validate payloads, require confirm, and return 403 for non-admins', async () => {
  const {MessageCenterError} = require('../dist/webui/messages')
  const token = 'test-token-1234567890'
  const server = createWebUIServer({
    token,
    environment: {},
    messages: {
      status: async () => ({available: true, wechatOnline: true, directoryAvailable: true}),
      contacts: async () => ({contacts: [], hasMore: false, offset: 0, directoryAvailable: true}),
      history: async () => ({messages: [], hasMore: false, before: 0, serverTime: 0}),
      locate: async () => ({messages: [], hasMore: false, before: 0, serverTime: 0, targetId: 0, hasNewer: false}),
      send: async () => ({}),
      groupMembers: async () => ({members: [], hasMore: false, offset: 0, total: 0}),
      revoke: async () => ({}),
      conversations: async () => ({}),
      newMessages: async () => ({}),
      sendStatus: async () => ({}),
      groupInfo: async wxId => ({roomWxId: wxId, isOwner: false, isAdmin: false, name: '测试群', memberCount: 5, announcement: ''}),
      createGroup: async (ids, name) => ({roomWxId: '777@chatroom', name, memberWxIds: ids}),
      inviteGroupMembers: async (wxId, ids) => ({roomWxId: wxId, memberWxIds: ids, mode: 'added'}),
      renameGroup: async () => {throw new MessageCenterError('notRoomAdmin', 403, '仅群主或群管理员可以修改群名称')},
      setGroupAnnouncement: async () => {throw new MessageCenterError('notRoomAdmin', 403, '仅群主或群管理员可以修改群公告')},
      quitGroup: async wxId => ({roomWxId: wxId}),
      deleteFriend: async wxId => ({wxId}),
    },
  })

  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
  const port = server.address().port
  const call = (method, p, body) => fetch(`http://127.0.0.1:${port}${p}`, {
    method,
    headers: {Authorization: `Bearer ${token}`, ...(body !== undefined ? {'Content-Type': 'application/json'} : {})},
    ...(body !== undefined ? {body: JSON.stringify(body)} : {}),
  })
  try {
    const infoRes = await call('GET', '/api/groups/info?wxId=100@chatroom')
    assert.equal(infoRes.status, 200)
    assert.equal((await infoRes.json()).isAdmin, false)

    const createRes = await call('POST', '/api/groups/create', {memberWxIds: ['wxid_a', 'wxid_b'], name: '新群'})
    assert.equal(createRes.status, 200)
    assert.equal((await createRes.json()).roomWxId, '777@chatroom')

    const inviteRes = await call('POST', '/api/groups/invite', {wxId: '100@chatroom', memberWxIds: ['wxid_c']})
    assert.equal(inviteRes.status, 200)
    assert.equal((await inviteRes.json()).mode, 'added')

    // Non-admin rename & announcement return HTTP 403 notRoomAdmin
    const renameRes = await call('PATCH', '/api/groups/name', {wxId: '100@chatroom', name: '非法改名'})
    assert.equal(renameRes.status, 403)
    assert.equal((await renameRes.json()).error, 'notRoomAdmin')

    const annRes = await call('PATCH', '/api/groups/announcement', {wxId: '100@chatroom', announcement: '非法公告'})
    assert.equal(annRes.status, 403)
    assert.equal((await annRes.json()).error, 'notRoomAdmin')

    // Quit & delete require confirm: true
    assert.equal((await call('POST', '/api/groups/quit', {wxId: '100@chatroom'})).status, 400)
    assert.equal((await call('POST', '/api/groups/quit', {wxId: '100@chatroom', confirm: true})).status, 200)
    assert.equal((await call('POST', '/api/contacts/delete', {wxId: 'wxid_a'})).status, 400)
    assert.equal((await call('POST', '/api/contacts/delete', {wxId: 'wxid_a', confirm: true})).status, 200)
  } finally {
    await new Promise(resolve => server.close(resolve))
  }
})
