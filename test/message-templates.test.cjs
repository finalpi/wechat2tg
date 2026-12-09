/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const vm = require('node:vm')
const {FormatUtils} = require('../dist/util/FormatUtils')
const {MESSAGE_TEMPLATE_DEFAULTS: defaults, SENDER_LINK_URL, resolveSenderLinkPreview, formatMessageIdentity} = require('../dist/util/MessageTemplates')
const preview = require('../src/webui/public/template-preview')
const {groupApi} = require('wx2tg-puppet/dist/api/GroupApi')
const {createGroupMemberNameResolver} = require('../dist/service/GroupMemberNameService')
const {WechatAccountClassificationService} = require('../dist/service/WechatAccountClassificationService')
const {parseGroupMembers,normalizeMentions,createGroupMentionService} = require('../dist/webui/mentions')

const result = list => ({data: {Code: 0, Data: {NewChatroomData: {ChatRoomMember: list}}}})
const member = (id, displayName, nickname = '微信昵称') => ({UserName: {string: id}, DisplayName: displayName, NickName: {string: nickname}, Remark: '绝不能显示的通讯录备注'})

test('enterprise group members survive parsing and explicit mentions without allowing notify@all injection', async t => {
  const data = {NewChatroomData:{ChatRoomMember:[
    member('worker_123@openim','企微成员'),member('wxid_person','普通成员'),
    member('notify@all','不能伪装全体'),member('worker@openim,other','不能注入'),member('@openim','缺少标识'),member('other@invalid','未知后缀'),
  ]}}
  assert.deepEqual(parseGroupMembers(data).map(row=>row.wxId),['worker_123@openim','wxid_person'])
  t.mock.method(groupApi,'GetChatRoomMemberDetail',async()=>({data:{Code:0,Data:data}}))
  const service = createGroupMentionService(()=>'self')
  const resolved = await service.resolve('room@chatroom','正文',normalizeMentions({memberIds:['worker_123@openim']}))
  assert.equal(resolved.at,'worker_123@openim')
  assert.equal(resolved.text,'@企微成员\u2005正文')
  for(const id of ['notify@all','worker@openim,other','@openim','worker@openim@invalid','other@invalid','a b@openim']) {
    assert.throws(()=>normalizeMentions({memberIds:[id]}),error=>error.code === 'invalidMentions')
  }
})

test('member_name, member_tag are not confused with name, and legacy conditional wrappers keep working', () => {
  const text = FormatUtils.transformTitleStr('#[member_name]|#[member_tag]|#[name]|#[(alias)]|#[[name]]|#[alias_first]|#[topic]', '备注', '昵称', '群名', '群昵称')
  assert.equal(text, '群昵称|群昵称|昵称|(备注)|[昵称]|备注|群名')
  assert.equal(FormatUtils.transformTitleStr('#[member_name]', '备注', '昵称', '群名'), '昵称')
  assert.equal(FormatUtils.transformTitleStr('#[alias_first]#[ · <code>member_tag</code>]', '', '昵称', '群名', '昵称'), '昵称')
  assert.equal(FormatUtils.transformTitleStr('#[alias_first]#[ · <code>member_tag</code>]', '', '昵称', '群名', '群昵称'), '昵称 · <code>群昵称</code>')
  assert.equal(FormatUtils.transformTitleStr('#[alias_first]#[ · <code>member_tag</code>]', '备注', '昵称', '群名', '备注'), '备注')
  assert.equal(FormatUtils.transformTitleStr('#[(alias)]#[[name]]', '', '昵称', ''), '[昵称]')
  assert.equal(FormatUtils.transformIdentityBodyStr('#[member_name]#[br]#[body]', 'identity', '正文 😀', '<群昵称> & "名"'), '&lt;群昵称&gt; &amp; &quot;名&quot;\n正文 😀')
})

test('all seven defaults and blank-field preview match runtime, without decorative emoji', () => {
  const sample = {alias: '通讯录备注', name: '微信昵称', memberName: '自己的群昵称', topic: '微信群', official: '公众号', groupAlias: '群备注', body: '正文 😀 [微笑]'}
  for (const key of Object.keys(defaults)) {
    if (key === 'MESSAGE_DISPLAY') continue
    const group = key.startsWith('ROOM_'), official = key.startsWith('OFFICIAL_')
    const name = official ? sample.official : sample.name
    const memberName = group ? sample.memberName : name
    const identity = FormatUtils.transformTitleStr(defaults[key], official ? '' : sample.alias, name, group ? sample.topic : '', memberName)
    const expected = FormatUtils.transformIdentityBodyStr(defaults.MESSAGE_DISPLAY, identity, sample.body, memberName)
    assert.equal(preview.example(key, {[key]: undefined, MESSAGE_DISPLAY: undefined}, sample, 'group', defaults).text, expected)
    for (const value of ['', ' \n\t ']) {
      assert.equal(preview.example(key, {[key]: value, MESSAGE_DISPLAY: value}, sample, 'group', defaults).text, sample.body)
    }
    assert(!/[👤🌐📣]/u.test(expected))
    if (group) {
      assert.equal(expected, `<a href="${SENDER_LINK_URL}">通讯录备注</a>\n正文 😀 [微笑]`)
      assert(!expected.includes(sample.topic))
    } else if (official) {
      assert.equal(expected, `<a href="${SENDER_LINK_URL}">公众号</a>\n正文 😀 [微笑]`)
    } else {
      assert.equal(expected, '正文 😀 [微笑]')
    }
  }
  assert.equal(preview.example('MESSAGE_DISPLAY', {}, {...sample, alias: '', memberName: ''}, 'group', defaults).text,
    `<a href="${SENDER_LINK_URL}">微信昵称</a>\n正文 😀 [微笑]`)
  assert.equal(preview.example('MESSAGE_DISPLAY', {}, {...sample, alias: ''}, 'group', defaults).text,
    `<a href="${SENDER_LINK_URL}">自己的群昵称</a>\n正文 😀 [微笑]`)
  assert.equal(preview.example('CREATE_ROOM_NAME', {CREATE_ROOM_NAME: ''}, sample, 'group', defaults).text, '')
  assert.equal(preview.message('#[member_name]#[br]#[body]', '', sample.body, '<昵称>'),
    FormatUtils.transformIdentityBodyStr('#[member_name]#[br]#[body]', '', sample.body, '<昵称>'))
})

test('real member parsing/cache prefers each group DisplayName, then NickName, never Remark', async t => {
  const calls = []
  t.mock.method(groupApi, 'GetChatRoomMemberDetail', async request => {
    calls.push(request)
    return result([member('sender', request.QID === 'a@chatroom' ? 'A 群昵称' : 'B 群昵称'), member('plain', ''), member('unknown', '', '')])
  })
  let self = 'account-a'
  const resolve = createGroupMemberNameResolver(() => self)
  assert.deepEqual(await Promise.all(Array.from({length: 5}, () => resolve('a@chatroom', 'sender', '联系人昵称'))), Array(5).fill('A 群昵称'))
  assert.equal(calls.length, 1)
  assert.equal(await resolve('a@chatroom', 'plain', '联系人昵称'), '微信昵称')
  assert.equal(await resolve('a@chatroom', 'unknown', '联系人昵称'), '联系人昵称')
  assert.equal(await resolve('a@chatroom', 'missing', '联系人昵称'), '联系人昵称')
  assert.equal(await resolve('b@chatroom', 'sender', '联系人昵称'), 'B 群昵称')
  self = 'account-b'
  assert.equal(await resolve('a@chatroom', 'sender', '联系人昵称'), 'A 群昵称')
  assert.equal(calls.length, 3)
  assert.equal(calls.at(-1).Wxid, 'account-b')
})

test('a literal nickname survives while real absence is discarded', async t => {
  t.mock.method(groupApi, 'GetChatRoomMemberDetail', async () => result([member('blank', ''), member('literal', 'undefined'), member('empty', '', '')]))
  let self = 'account-a'
  const resolve = createGroupMemberNameResolver(() => self)
  assert.equal(await resolve('a@chatroom', 'missing', 'undefined'), 'undefined', 'a nickname may literally read undefined')
  assert.equal(await resolve('a@chatroom', 'literal', 'fallback'), 'undefined', 'the group nickname wins even when it reads undefined')
  assert.equal(await resolve('a@chatroom', 'missing', 'null'), 'null')
  assert.equal(await resolve('a@chatroom', 'blank', '微信昵称'), '微信昵称', 'a blank display name falls back to the nickname')
  assert.equal(await resolve('a@chatroom', 'empty', ''), '', 'no nickname and no fallback yields an empty name')
  assert.equal(await resolve('wxid_person', 'missing', ''), '', 'one-to-one without a nickname yields an empty name')
  self = ''
  assert.equal(await resolve('a@chatroom', 'missing', ''), '', 'signed-out accounts resolve to an empty name')
})

test('failed and hanging member enrichment falls back quickly with a per-account/group backoff', async () => {
  let now = 1000, calls = 0, self = 'account-a', mode = 'hang'
  const timers = new Map(), exports = {}
  let nextTimer = 0
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, '../dist/service/GroupMemberNameService.js'), 'utf8'), {
    exports, Date: class extends Date {static now() {return now}},
    setTimeout: (callback, delay) => {assert.equal(delay, 1500); timers.set(++nextTimer, callback); return nextTimer},
    clearTimeout: id => timers.delete(id),
    require: () => ({createGroupMentionService: () => ({members: async () => {
      calls++
      if (mode === 'hang') return new Promise(() => undefined)
      if (mode === 'fail') throw new Error('upstream unavailable')
      return [{wxId: 'sender', displayName: '恢复后的群昵称'}]
    }})}),
  })
  const resolve = exports.createGroupMemberNameResolver(() => self)
  const pending = resolve('room@chatroom', 'sender', '微信昵称')
  assert.equal(calls, 1)
  timers.values().next().value()
  assert.equal(await pending, '微信昵称')
  assert.equal(timers.size, 0)
  assert.equal(await resolve('room@chatroom', 'sender', '微信昵称'), '微信昵称')
  assert.equal(calls, 1)
  now += 60000
  mode = 'fail'
  assert.equal(await resolve('room@chatroom', 'sender', '微信昵称'), '微信昵称')
  assert.equal(calls, 2)
  self = 'account-b'
  mode = 'success'
  assert.equal(await resolve('room@chatroom', 'sender', '微信昵称'), '恢复后的群昵称')
  assert.equal(calls, 3)
  assert.equal(timers.size, 0)
})

function forwardingFixture() {
  const sent = [], exports = {}
  const bot = {sendMessage: async value => {sent.push(value); return true}}
  const configuration = {...defaults, AUTO_CREATE_GROUPS: false, WECHAT_CUSTOM_EMOJI_ENABLED: false}
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, '../dist/client/WechatClient.js'), 'utf8'), {
    exports, process: {env: {WEBUI_ENABLED: 'false'}},
    require: name => {
      if (name === '../base/BaseClient') return {AbstractClient: class {static getSpyClient() {return bot}}}
      if (name === '../config') return {config: configuration}
      if (name === '../util/FormatUtils') return {FormatUtils}
      if (name === '../util/MessageTemplates') return require('../dist/util/MessageTemplates')
      if (name === '../util/TelegramTopicUtils') return require('../dist/util/TelegramTopicUtils')
      if (name === '../service/GroupMemberNameService') return {createGroupMemberNameResolver}
      if (name === '../service/WechatAccountClassificationService') return {WechatAccountClassificationService: {getInstance:()=>new WechatAccountClassificationService({
        getSession:async()=>{throw Error('Enterprise classification must not query the server')},readFlags:async()=>{throw Error('Enterprise classification must not require VerifyFlag')},backfillFlags:async()=>undefined,
      })}}
      if (name === '../webui/message-visibility') return {isControlMessage: () => false}
      if (name === '../service/WechatFriendRemarkService') return require('../dist/service/WechatFriendRemarkService')
      if (name === '../service/ChatForumService') return {ChatForumService: {getInstance: () => ({isEnabled: async () => false, isManagedForum: async () => false})}}
      if (name === '../util/EmojiUtils') return {EmojiConverter: class {convert(value) {return value}}}
      if (name === 'wx2tg-puppet') return {Message: {Type: {Text: 1, Quote:49}, getXmlToJson:require('wx2tg-puppet').Message.getXmlToJson}}
      return {}
    },
  })
  const client = Object.create(exports.WeChatClient.prototype)
  client.loginReady = Promise.resolve()
  client.startTime = 1
  client._wxInfo = {wxid: 'self'}
  const noop = () => undefined
  client.logger = {debug: noop, info: noop, warn: noop, error: noop}
  client.messageService = {getByWxMsgId: async () => null}
  client.configurationService = {getConfig: async () => ({selfMessage: true, receivePublicAccount: true})}
  client.bindGroupService = {resolveWechat: async () => ({chatId: -123, wxId: 'room@chatroom', type: 1, isReceive: true})}
  const sender = {_wxid: 'sender', _alias: '通讯录备注', alias: async () => '通讯录备注', name: () => '微信昵称'}
  const recipient = {_wxid: 'room@chatroom', alias: async () => '错误收件人备注', name: () => '错误收件人昵称'}
  const message = {newMsgId: '1', date: () => 2, type: () => 1, text: () => '正文 😀 [微笑]', self: () => false,
    room: async () => ({chatroomId: 'room@chatroom', name: '群名称'}), from: async () => sender, to: async () => recipient, mentionSelf: async () => false}
  return {client, message, sent, sender, configuration}
}

test('enterprise incoming messages are forwarded even when official-account receiving is disabled', async () => {
  const f = forwardingFixture()
  f.sender._wxid = 'worker@openim'
  f.message.fromId = 'worker@openim'
  f.message.room = async()=>null
  f.client.configurationService.getConfig = async()=>({selfMessage:true,receivePublicAccount:false})
  f.client.bindGroupService.resolveWechat = async wxId=>({chatId:-123,wxId,type:0,isReceive:true})
  await f.client.onMessage(f.message)
  assert.equal(f.sent.length,1)
  assert.equal(f.sent[0].wxId,'worker@openim')
})

for (const selfMessage of [false, true]) {
  test(`group forwarding renders Style H primary name with group nickname tag and preserves body emoji (self=${selfMessage})`, async t => {
    t.mock.method(groupApi, 'GetChatRoomMemberDetail', async () => result([member('sender', '<群内名字> & "明"')]))
    const f = forwardingFixture()
    f.message.self = () => selfMessage
    await f.client.onMessage(f.message)
    assert.equal(f.sent.length, 1)
    assert.equal(f.sent[0].sender, `<a href="${SENDER_LINK_URL}">通讯录备注</a>`)
    assert.equal(f.sent[0].memberName, '<群内名字> & "明"')
    assert.equal(f.sent[0].content, '正文 😀 [微笑]')
    assert(!f.sent[0].sender.includes('错误收件人'))
  })
}

test('member lookup failure does not drop an incoming group message', async t => {
  t.mock.method(groupApi, 'GetChatRoomMemberDetail', async () => {throw new Error('unavailable')})
  const f = forwardingFixture()
  f.sender._alias = ''
  await f.client.onMessage(f.message)
  assert.equal(f.sent[0].sender, `<a href="${SENDER_LINK_URL}">微信昵称</a>`)
})

test('group forwarding avoids raw wxid when contact nickname is absent but group member name resolves', async t => {
  t.mock.method(groupApi, 'GetChatRoomMemberDetail', async () => result([member('sender', '群内真名')]))
  const f = forwardingFixture()
  f.sender._alias = ''
  f.sender.name = () => ''
  await f.client.onMessage(f.message)
  assert.equal(f.sent[0].sender, `<a href="${SENDER_LINK_URL}">群内真名</a>`)
})

test('literal undefined/null nicknames survive and raw wxid never leaks into member_tag when alias exists', async t => {
  t.mock.method(groupApi, 'GetChatRoomMemberDetail', async () => result([]))
  // Group default template (#[wechat_name]): literal "undefined"/"null" nickname without alias must not fall back to raw wxid.
  for (const nickname of ['undefined', 'null']) {
    const groupNoAlias = forwardingFixture()
    groupNoAlias.sender._wxid = 'wxid_synthetic_user'
    groupNoAlias.sender._alias = ''
    groupNoAlias.sender.name = () => nickname
    groupNoAlias.message.fromId = 'wxid_synthetic_user'
    await groupNoAlias.client.onMessage(groupNoAlias.message)
    assert.equal(groupNoAlias.sent[0].sender, `<a href="${SENDER_LINK_URL}">${nickname}</a>`)
  }
  // Custom Style H template with member_tag: literal "undefined" renders cleanly, and missing nickname never leaks raw wxid alongside alias.
  const styleH = `<b><a href="${SENDER_LINK_URL}">#[alias_first]</a></b>#[ · <code>member_tag</code>]`
  const groupLiteral = forwardingFixture()
  groupLiteral.configuration.ROOM_MESSAGE_GROUP = styleH
  groupLiteral.sender._wxid = 'wxid_synthetic_user'
  groupLiteral.sender._alias = '好友备注'
  groupLiteral.sender.name = () => 'undefined'
  groupLiteral.message.fromId = 'wxid_synthetic_user'
  await groupLiteral.client.onMessage(groupLiteral.message)
  assert.equal(groupLiteral.sent[0].sender, `<b><a href="${SENDER_LINK_URL}">好友备注</a></b> · <code>undefined</code>`)

  const groupMissing = forwardingFixture()
  groupMissing.configuration.ROOM_MESSAGE_GROUP = styleH
  groupMissing.sender._wxid = 'wxid_synthetic_user'
  groupMissing.sender._alias = '好友备注'
  groupMissing.sender.name = () => ''
  groupMissing.message.fromId = 'wxid_synthetic_user'
  await groupMissing.client.onMessage(groupMissing.message)
  assert.equal(groupMissing.sent[0].sender, `<b><a href="${SENDER_LINK_URL}">好友备注</a></b>`)

  const customContact = forwardingFixture()
  customContact.configuration.CONTACT_MESSAGE_GROUP = styleH
  customContact.sender._wxid = 'wxid_synthetic_user'
  customContact.sender._alias = '好友备注'
  customContact.sender.name = () => ''
  customContact.message.fromId = 'wxid_synthetic_user'
  customContact.message.room = async () => null
  customContact.client.bindGroupService.resolveWechat = async wxId => ({chatId: -123, wxId, type: 0, isReceive: true})
  await customContact.client.onMessage(customContact.message)
  assert.equal(customContact.sent[0].sender, `<b><a href="${SENDER_LINK_URL}">好友备注</a></b>`)
})

test('resolveSenderLinkPreview disables preview for synthetic sender link and preserves real body URLs', () => {
  assert.equal(resolveSenderLinkPreview('<b>张三: </b>\n你好'), undefined)
  assert.deepEqual(resolveSenderLinkPreview(`<b><a href="${SENDER_LINK_URL}">张三</a></b>\n你好`), {is_disabled: true})
  assert.deepEqual(
    resolveSenderLinkPreview(`<b><a href="${SENDER_LINK_URL}">张三</a></b>\n看看 https://example.com/a?x=1&amp;y=2`),
    {url: 'https://example.com/a?x=1&y=2'},
  )
})

test('custom group templates that do not use member_name need no enrichment RPC', async t => {
  let calls = 0
  t.mock.method(groupApi, 'GetChatRoomMemberDetail', async () => {calls++; throw new Error('Must not fetch')})
  const f = forwardingFixture()
  f.configuration.ROOM_MESSAGE_GROUP = '<b>#[name]</b>'
  await f.client.onMessage(f.message)
  assert.equal(f.sent[0].sender, '<b>微信昵称</b>')
  assert.equal(calls, 0)
})

test('native WeChat quote fallback honors the same templates, escapes XML titles and ignores unconfirmed Telegram IDs', async t => {
  t.mock.method(groupApi, 'GetChatRoomMemberDetail', async () => result([member('sender','当前群昵称')]))
  for(const type of [1,49]){
    const f = forwardingFixture()
    f.configuration.ROOM_MESSAGE_GROUP = '<u>#[member_name]</u>'
    f.configuration.MESSAGE_DISPLAY = '#[body] / #[identity]'
    f.message.type = () => 49
    f.message.refer = {svrid:'100'}
    f.client.messageService.getByWxMsgId = async id => id === '100' ? {chatId:-123,tgBotMsgId:0} : null
    const content = type === 1 ? '<b>原文</b> & [微笑]' : '<msg><appmsg><title><![CDATA[<b>原文</b> & [微笑]]]></title></appmsg></msg>'
    f.message._xml = `<msg><appmsg><refermsg><type>${type}</type><displayname><![CDATA[引用人 <&>]]></displayname><content><![CDATA[${content.replaceAll(']]>',']]]]><![CDATA[>')}]]></content></refermsg></appmsg></msg>`
    await f.client.onMessage(f.message)
    assert.equal(f.sent.length,1)
    assert.equal(f.sent[0].sender,'<u>当前群昵称</u>')
    assert.equal(f.sent[0].content,'<blockquote>&lt;b&gt;原文&lt;/b&gt; &amp; [微笑] / <u>引用人 &lt;&amp;&gt;</u></blockquote>\n正文 😀 [微笑]')
    assert.equal(f.sent[0].param?.reply_id,undefined)
  }
})

test('1-on-1 contact chat omits peer prefix by default but tags self-sent messages with sender link', () => {
  assert.equal(formatMessageIdentity(defaults, {kind: 'contact', name: '对方', self: false}), '')
  assert.equal(
    formatMessageIdentity(defaults, {kind: 'contact', name: '我自己', self: true}),
    '<a href="https://wx.invalid">我自己</a>',
  )
  assert.equal(
    formatMessageIdentity({CONTACT_MESSAGE_GROUP: '<b>#[name]</b>'}, {kind: 'contact', name: '我自己', self: true}),
    '<b>我自己</b>',
  )
})