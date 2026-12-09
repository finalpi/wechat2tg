/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const vm = require('node:vm')
const {Markup} = require('telegraf')

const {
  syncWechatContacts,
  syncSingleWechatRoom,
  syncAllWechatDirectory,
} = require('../dist/service/WechatSyncService')

test('WechatSyncService syncs personal contacts, room metadata, and all room members (including @openim fallback)', async () => {
  const upsertedContacts = new Map()
  const upsertedRooms = new Map()
  const detailCalls = []

  const deps = {
    getWxid: async () => 'wxid_me',
    getContractList: async ({CurrentWxcontactSeq}) => {
      if (CurrentWxcontactSeq === 0) {
        return {
          data: {
            Success: true,
            Code: 0,
            Data: {
              ContactUsernameList: ['wxid_alice', '100@chatroom'],
              CurrentWxcontactSeq: 10,
              CurrentChatRoomContactSeq: 0,
              CountinueFlag: 1,
            },
          },
        }
      }
      return {
        data: {
          Success: true,
          Code: 0,
          Data: {
            ContactUsernameList: ['wxid_bob'],
            CurrentWxcontactSeq: 20,
            CurrentChatRoomContactSeq: 0,
            CountinueFlag: 0,
          },
        },
      }
    },
    getContractDetail: async ({Towxids, ChatRoom}) => {
      detailCalls.push({Towxids, ChatRoom})
      const ids = Towxids.split(',')
      const ContactList = ids
        .filter(id => !id.endsWith('@openim'))
        .map(id => ({
          UserName: {string: id},
          NickName: {string: `Nick_${id}`},
          Remark: {string: id === 'wxid_alice' ? '阿丽' : ''},
          Alias: `alias_${id}`,
          VerifyFlag: 0,
          SmallHeadImgUrl: `https://img.example/${id}.jpg`,
          BigHeadImgUrl: `https://img.example/${id}_hd.jpg`,
        }))
      return {data: {Success: true, Code: 0, Data: {ContactList}}}
    },
    getChatRoomInfo: async ({QID}) => ({
      data: {
        Success: true,
        Code: 0,
        Data: {
          ContactList: [{
            UserName: {string: QID},
            NickName: {string: `群名_${QID}`},
            Remark: {string: QID === '100@chatroom' ? '核心群备注' : ''},
            ChatRoomOwner: 'wxid_alice',
            SmallHeadImgUrl: `https://img.example/${QID}.jpg`,
            NewChatroomData: {
              ChatRoomMember: [{UserName: 'wxid_alice'}, {UserName: 'wxid_charlie'}, {UserName: '999@openim'}],
            },
          }],
        },
      },
    }),
    getChatRoomMemberDetail: async ({QID}) => ({
      data: {
        Success: true,
        Code: 0,
        Data: {
          NewChatroomData: {
            ChatRoomMember: [
              {UserName: 'wxid_alice', NickName: 'Alice', DisplayName: '群里阿丽', SmallHeadImgUrl: 'https://img.example/a.jpg'},
              {UserName: 'wxid_charlie', NickName: 'Charlie', DisplayName: '老查', SmallHeadImgUrl: 'https://img.example/c.jpg'},
              {UserName: '999@openim', NickName: '企微成员', DisplayName: '企微成员', SmallHeadImgUrl: 'https://wework.qpic.cn/test/0'},
            ],
          },
        },
      },
    }),
    upsertContact: async (userName, data) => {upsertedContacts.set(userName, data); return data},
    getStoredContact: async userName => upsertedContacts.get(userName) || null,
    upsertRoom: async (chatroomId, data) => {upsertedRooms.set(chatroomId, data); return data},
  }

  // 1. Single room sync updates room info + all 3 members (including @openim fallback)
  const single = await syncSingleWechatRoom('100@chatroom', deps)
  assert.equal(single.room.nickName, '群名_100@chatroom')
  assert.equal(single.room.remark, '核心群备注')
  assert.equal(single.members.memberCount, 3)
  assert.equal(single.members.contactsSynced, 3)
  assert.equal(single.members.contactsFailed, 0)
  assert.equal(upsertedContacts.get('wxid_charlie').nickName, 'Nick_wxid_charlie')
  assert.equal(upsertedContacts.get('999@openim').nickName, '企微成员')
  assert.equal(upsertedRooms.get('100@chatroom').remark, '核心群备注')

  // 2. Full sync paginates GetContractList, merges extra bound room 200@chatroom, and deduplicates already-synced member detail fetches
  upsertedContacts.clear()
  upsertedRooms.clear()
  detailCalls.length = 0
  const full = await syncAllWechatDirectory({extraRoomWxIds: ['200@chatroom']}, deps)
  assert.equal(full.contactsTotal, 2)
  assert.equal(full.contactsSynced, 2)
  assert.equal(full.roomsTotal, 2)
  assert.equal(full.roomsSynced, 2)
  assert.equal(full.roomMembersTotal, 6)
  assert.equal(full.roomMembersSynced, 6)
  assert.ok(upsertedRooms.has('100@chatroom'))
  assert.ok(upsertedRooms.has('200@chatroom'))
  assert.ok(upsertedContacts.has('wxid_alice'))
  assert.ok(upsertedContacts.has('wxid_bob'))
  assert.ok(upsertedContacts.has('wxid_charlie'))
  assert.ok(upsertedContacts.has('999@openim'))

  // 3. Direct contact sync
  const cRes = await syncWechatContacts(['wxid_alice'], {}, deps)
  assert.equal(cRes.synced.length, 1)
  assert.equal(cRes.synced[0].remark, '阿丽')
})

test('WechatSyncService preserves existing @openim profile on degraded responses and parses OpenIMContactList', async () => {
  const openImId = '25984981846857729@openim'
  const storedContacts = new Map([
    [openImId, {
      userName: openImId,
      nickName: '熊子涵',
      remark: '同事备注',
      smallHeadImgUrl: 'https://wework.qpic.cn/avatar/140',
      bigHeadImgUrl: 'https://wework.qpic.cn/avatar/0',
    }],
  ])

  // Case A: GetChatRoomMemberDetail & GetContractDetail both return blank NickName for @openim ->
  // must NEVER overwrite stored nickName/remark/avatar with "no name" or raw @openim ID!
  const degradedDeps = {
    getWxid: async () => 'wxid_me',
    getContractDetail: async () => ({
      data: {
        Success: true,
        Code: 0,
        Data: {
          ContactList: [{UserName: {string: openImId}, NickName: {string: ''}, Remark: {string: ''}}],
        },
      },
    }),
    getChatRoomInfo: async ({QID}) => ({
      data: {
        Success: true,
        Code: 0,
        Data: {
          ContactList: [{
            UserName: {string: QID},
            NickName: {string: '企微测试群'},
            NewChatroomData: {ChatRoomMember: [{UserName: openImId}]},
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
            ChatRoomMember: [{UserName: openImId, NickName: '', DisplayName: ''}],
          },
        },
      },
    }),
    upsertContact: async (userName, data) => {storedContacts.set(userName, data); return data},
    getStoredContact: async userName => storedContacts.get(userName) || null,
    upsertRoom: async (_id, data) => data,
  }

  const single = await syncSingleWechatRoom('48375430841@chatroom', degradedDeps)
  assert.equal(storedContacts.get(openImId).nickName, '熊子涵')
  assert.equal(storedContacts.get(openImId).remark, '同事备注')
  assert.equal(storedContacts.get(openImId).smallHeadImgUrl, 'https://wework.qpic.cn/avatar/140')
  assert.equal(single.members.members[0].name, '熊子涵')

  // Case B: ContactList omits @openim, but OpenIMContactList carries the real nickname/avatar
  storedContacts.clear()
  const openImOnlyDeps = {
    ...degradedDeps,
    getContractDetail: async () => ({
      data: {
        Success: true,
        Code: 0,
        Data: {
          ContactList: [],
          OpenIMContactList: [{
            tpUserName: openImId,
            nickname: '熊子涵',
            remark: '企微好友',
            smallHeadimg: 'https://wework.qpic.cn/wwpic3az/a/140',
            bigHeadimg: 'https://wework.qpic.cn/wwpic3az/a/0',
            nicknamePyinit: 'XZH',
            nicknameQuanpin: 'xiongzihan',
            sex: 1,
          }],
        },
      },
    }),
  }
  const cRes = await syncWechatContacts([openImId], {}, openImOnlyDeps)
  assert.equal(cRes.synced.length, 1)
  assert.equal(cRes.synced[0].nickName, '熊子涵')
  assert.equal(storedContacts.get(openImId).nickName, '熊子涵')
  assert.equal(storedContacts.get(openImId).remark, '企微好友')
})

test('createGroupMentionService enriches unnamed @openim members from cache/OpenIMContactList instead of exposing raw ID', async t => {
  const {groupApi} = require('wx2tg-puppet/dist/api/GroupApi')
  const {friendApi} = require('wx2tg-puppet/dist/api/FriendApi')
  const {contactService} = require('wx2tg-puppet/dist/services/contact.service')
  const {createGroupMentionService} = require('../dist/webui/mentions')
  const openImId = '25984981846857729@openim'

  t.mock.method(contactService, 'getByUserName', async () => null)
  t.mock.method(groupApi, 'GetChatRoomMemberDetail', async () => ({
    data: {
      Code: 0,
      Data: {
        NewChatroomData: {
          ChatRoomMember: [
            {UserName: 'wxid_a', NickName: 'Hayek', DisplayName: 'leat_b'},
            {UserName: openImId, NickName: '', DisplayName: ''},
          ],
        },
      },
    },
  }))
  t.mock.method(friendApi, 'GetContractDetail', async () => ({
    data: {
      Code: 0,
      Data: {
        ContactList: [],
        OpenIMContactList: [{tpUserName: openImId, nickname: '熊子涵', smallHeadimg: 'https://wework.qpic.cn/a/140'}],
      },
    },
  }))

  const svc = createGroupMentionService(() => 'wxid_me')
  const members = await svc.members('48375430841@chatroom', true)
  const openIm = members.find(m => m.wxId === openImId)
  assert.equal(openIm.name, '熊子涵')
  assert.equal(openIm.nickname, '熊子涵')
})

test('TelegramBotClient /sync command syncs group + members in group chat, personal contact in 1-on-1 chat, and full directory in private chat', async () => {
  const noop = () => undefined
  const apiCalls = []
  const savedBindings = []
  const syncCalls = []
  const refreshedMemberRooms = []

  const roomBinding = {id: 12, chatId: -10012, wxId: '12@chatroom', name: '旧群名', alias: '', type: 1}
  const friendBinding = {id: 15, chatId: -10015, wxId: 'wxid_alice', name: '旧昵称', alias: '', type: 0}
  const wxClient = {hasReady: true, hasLogin: true, wxInfo: {wxid: 'wxid_me'}}
  const telegram = {
    callApi: async (method, payload) => {
      apiCalls.push({method, payload})
      return {message_id: payload.message_id || 800}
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
      '../service/WechatGroupManageService': require('../dist/service/WechatGroupManageService'),
      '../service/WechatFriendRemarkService': require('../dist/service/WechatFriendRemarkService'),
      '../service/WechatSyncService': {
        WechatSyncError: class extends Error {},
        syncSingleWechatRoom: async roomWxId => {
          syncCalls.push(['room', roomWxId])
          return {
            room: {chatroomId: roomWxId, nickName: '新群名', remark: '新备注', chatRoomOwner: 'wxid_me', smallHeadImgUrl: '', memberWxIds: ['wxid_a', 'wxid_b']},
            members: {roomWxId, memberCount: 2, contactsSynced: 2, contactsFailed: 0, members: []},
          }
        },
        syncWechatContacts: async ids => {
          syncCalls.push(['contacts', ids])
          return {
            synced: [{userName: ids[0], nickName: 'Alice新', remark: '阿丽备注', alias: 'alice_id', smallHeadImgUrl: '', bigHeadImgUrl: ''}],
            failedWxIds: [],
          }
        },
        syncAllWechatDirectory: async opts => {
          syncCalls.push(['all', opts])
          return {
            contactsTotal: 10, contactsSynced: 10, contactsFailed: 0,
            roomsTotal: 3, roomsSynced: 3, roomsFailed: 0,
            roomMembersTotal: 25, roomMembersSynced: 25, roomMembersFailed: 0,
            durationMs: 1200,
          }
        },
      },
      '../repository/WxRoomRepository': {WxRoomRepository: {getInstance: () => ({getAll: async () => []})}},
      '../repository/WxContactRepository': {WxContactRepository: {getInstance: () => ({getAll: async () => []})}},
      '../webui/mentions': {
        createGroupMentionService: () => ({
          members: async (roomId, refresh) => {refreshedMemberRooms.push([roomId, refresh]); return []},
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
      getBindingByWxId: async id => (id === '12@chatroom' ? roomBinding : id === 'wxid_alice' ? friendBinding : undefined),
      resolveTelegram: async chatId => (chatId === -10012 ? roomBinding : chatId === -10015 ? friendBinding : undefined),
      createOrUpdate: async b => {savedBindings.push({...b})},
      isManagedForum: async () => false,
    },
    client: {telegram},
  })

  // 1. /sync in bound WeChat group
  await client.handleSyncCommand({chat: {id: -10012, type: 'supergroup'}, message: {message_id: 1}, telegram, reply: async () => ({})}, '')
  assert.deepEqual(syncCalls[0], ['room', '12@chatroom'])
  assert.deepEqual(refreshedMemberRooms[0], ['12@chatroom', true])
  assert.equal(savedBindings.at(-1).name, '新群名')
  assert.equal(savedBindings.at(-1).alias, '新备注')
  assert.match(apiCalls.at(-1).payload.rich_message.html, /微信群信息同步完成/)
  assert.match(apiCalls.at(-1).payload.rich_message.html, /共 2 人/)

  // 2. /sync in bound 1-on-1 friend chat
  await client.handleSyncCommand({chat: {id: -10015, type: 'supergroup'}, message: {message_id: 2}, telegram, reply: async () => ({})}, '')
  assert.deepEqual(JSON.parse(JSON.stringify(syncCalls[1])), ['contacts', ['wxid_alice']])
  assert.equal(savedBindings.at(-1).name, 'Alice新')
  assert.equal(savedBindings.at(-1).alias, '阿丽备注')
  assert.match(apiCalls.at(-1).payload.rich_message.html, /微信联系人同步完成/)

  // 3. /sync in private chat -> full directory sync (contacts + rooms + room members)
  await client.handleSyncCommand({chat: {id: 777, type: 'private'}, message: {message_id: 3}, telegram, reply: async () => ({})}, '')
  assert.equal(syncCalls[2][0], 'all')
  assert.deepEqual(JSON.parse(JSON.stringify(syncCalls[2][1])), {extraContactWxIds: ['wxid_alice'], extraRoomWxIds: ['12@chatroom']})
  assert.match(apiCalls.at(-1).payload.rich_message.html, /微信资料全量同步完成/)
  assert.match(apiCalls.at(-1).payload.rich_message.html, /25 \/ 25/)
})
