/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const vm = require('node:vm')
const os = require('node:os')
const {Message: WxMessage} = require('wx2tg-puppet')

const title = '#接龙\n\n周五活动 <确认> & 准时\n\n1. 张三 001\n2. 李四 [微笑]'
const xml = '<msg><appmsg><title><![CDATA[' + title + ']]></title><type>53</type><extinfo><solitaire_info><![CDATA[<solitaire><content><i><u>synthetic</u><c>001</c></i></content></solitaire>]]></solitaire_info></extinfo></appmsg></msg>'

function fixture() {
  const sent = [], exports = {}
  const bot = {sendMessage: async message => {sent.push(message); return true}}
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, '../dist/client/WechatClient.js'), 'utf8'), {
    exports, process: {env: {WEBUI_ENABLED: 'false'}},
    require: name => {
      if (name === '../base/BaseClient') return {AbstractClient: class {static getSpyClient() {return bot}}}
      if (name === '../config') return {config: {AUTO_CREATE_GROUPS: false, WECHAT_CUSTOM_EMOJI_ENABLED: true}}
      if (name === 'wx2tg-puppet') return require('wx2tg-puppet')
      if (name === '../util/FormatUtils') return {FormatUtils: {transformTitleStr: () => '<b>Sender</b>', escapeHtml: require('../dist/util/FormatUtils').FormatUtils.escapeHtml}}
      if (name === '../util/MessageTemplates') return require('../dist/util/MessageTemplates')
      if (name === '../service/GroupMemberNameService') return {createGroupMemberNameResolver: () => async (_room, _sender, fallback) => fallback}
      if (name === '../util/EmojiUtils') return {EmojiConverter: class {convert(value) {return value}}}
      if (name === '../webui/message-visibility') return require('../dist/webui/message-visibility')
      if (name === '../util/WechatFileNotice') return require('../dist/util/WechatFileNotice')
      if (name === '../util/WechatCallStatus') return require('../dist/util/WechatCallStatus')
      if (name === '../util/WechatRedPacket') return require('../dist/util/WechatRedPacket')
      if (name === '../util/RedPacketMessage') return require('../dist/util/RedPacketMessage')
      if (name === '../util/MessageTypeUtils') return require('../dist/util/MessageTypeUtils')
      if (name === '../util/TelegramTopicUtils') return require('../dist/util/TelegramTopicUtils')
      if (name === '../service/SolitaireService') return require('../dist/service/SolitaireService')
      if (name === '../i18n') return {getInstance: () => ({t: key => ({
        'solitaire.join_button': '参与接龙', 'solitaire.custom_button': '自定义参与',
      }[key] || key)})}
      if (name === '../service/WechatAccountClassificationService') return {WechatAccountClassificationService: {getInstance: () => ({isOfficialAccount: async () => false})}}
      if (name === '../service/WechatFriendRemarkService') return require('../dist/service/WechatFriendRemarkService')
      return {}
    },
  })
  const client = Object.create(exports.WeChatClient.prototype)
  client.loginReady = Promise.resolve()
  client.startTime = 1
  client._wxInfo = {wxid: 'self'}
  client.logger = {debug: () => undefined, info: () => undefined, warn: () => undefined, error: () => undefined}
  client.messageService = {getByWxMsgId: async () => null}
  client.configurationService = {getConfig: async () => ({selfMessage: true, receivePublicAccount: true, chatId: 456})}
  client.bindGroupService = {resolveWechat: async () => ({chatId: -100123, wxId: 'room@chatroom', type: 1, isReceive: true})}
  client.groupOperate = {createGroup: async () => {throw Error('Must preserve existing group')}}
  const message = new WxMessage({MsgType: 49, Content: xml, xml, MsgId: '1', NewMsgId: '9007199254740993123', FromUserName: 'sender', ToUserName: 'self', CreateTime: 2, RoomId: 'room@chatroom'})
  message.from = async () => ({_wxid: 'sender', _alias: '', alias: async () => '', name: () => 'Sender'})
  message.room = async () => ({chatroomId: 'room@chatroom', name: 'Room'})
  message.self = () => false
  return {client, message, sent}
}

test('four native call events produce only the invitation and answered status, in either arrival order',async()=>{
  const {invite,cancel,dismiss,bubble} = require('./helpers/wechat-call.cjs')
  for(const room of [true,false]){
    for(const sequence of [[invite,cancel,dismiss,bubble],[bubble,cancel,dismiss,invite]]){
      const f = fixture();let lookups = 0,bindings = 0,index = 0
      f.client.messageService.getByWxMsgId = async()=>{lookups++;return null}
      f.client.bindGroupService.resolveWechat = async()=>{bindings++;return {chatId:-100123,threadId:77,wxId:room ? 'room@chatroom' : 'sender',type:room ? 1 : 0,isReceive:true}}
      for(const content of sequence){
        const message = new WxMessage({MsgType:content === bubble ? 50 : 10002,Content:content,xml:content,MsgId:String(++index),NewMsgId:String(9000 + index),FromUserName:'sender',ToUserName:'self',CreateTime:2})
        message.from = f.message.from;message.room = async()=>room ? {chatroomId:'room@chatroom',name:'Room'} : undefined;message.self = ()=>false
        await f.client.onMessage(message)
      }
      assert.deepEqual(f.sent.map(message=>message.content),sequence.filter(content=>content === invite || content === bubble).map(content=>content === invite ? '[视频/语音]' : '[视频/语音] 已在其它设备接听'))
      assert.equal(lookups,2);assert.equal(bindings,2,'silent controls are dropped before lookup or group creation')
      assert(f.sent.every(message=>message.threadId === 77 && message.chatId === -100123 && message.source_type === 'voip'))
    }
  }
})

test('ordinary files only enqueue a download button on arrival regardless of size',async()=>{
  for(const size of [4,289403338]){
    const f = fixture(),source = `<msg><appmsg><title><![CDATA[A < B.zip]]></title><type>6</type><appattach><totallen>${size}</totallen></appattach></appmsg></msg>`
    const msg = new WxMessage({MsgType:49,Content:source,xml:source,NewMsgId:'912345678901234567',MsgId:1,CreateTime:2})
    let downloads = 0
    Object.assign(msg,{from:f.message.from,room:f.message.room,self:()=>false,toFileBox:()=>{downloads++;throw Error('must wait for click')}})
    await f.client.onMessage(msg)
    assert.equal(downloads,0);assert.equal(f.sent.length,1)
    const [card] = f.sent
    assert.equal(card.type,0);assert.equal(card.file,undefined);assert.equal(card.source_text,source)
    assert.match(card.content,/A &lt; B.zip/);assert.equal(card.param.inline_keyboard[0].callback_data,`wfd:${msg.newMsgId}`)
  }
})

test('fresh solitaire capture is visible, pending and retains subtype 49 protocol source', async t => {
  const {WebMessageStore} = require('../dist/webui/message-store')
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'solitaire-capture-'))
  const store = new WebMessageStore(path.join(directory, 'fixture.db'))
  t.after(async () => {await store.ready; await new Promise(resolve => store.db.close(resolve)); fs.rmSync(directory, {recursive: true})})
  const {message} = fixture()
  await store.observe(message)
  const row = await store.byRemoteId('room@chatroom', message.newMsgId)
  assert.equal(row.type, 'solitaire')
  assert.equal(row.body, title)
  assert.equal(row.telegramStatus, 'pending')
  assert.equal(row.hidden, 0)
  const source = JSON.parse(row.source)
  assert.equal(source.MsgType, 49)
  assert.equal(source.Content, xml)
  assert.equal(new WxMessage(source).text(), title)
})

test('solitaire still respects disabled receiving and unbound-conversation policy', async () => {
  for (const binding of [null, {chatId: -100123, wxId: 'room@chatroom', type: 1, isReceive: false}]) {
    const {client, message, sent} = fixture()
    client.bindGroupService.resolveWechat = async () => binding
    await client.onMessage(message)
    assert.equal(sent.length, 0)
  }
})

test('real SDK appmsg 53 reaches the normal group forwarding path with visible solitaire text', async () => {
  const {client, message, sent} = fixture()
  await client.onMessage(message)
  assert.equal(sent.length, 1, 'solitaire must not disappear as undefined/unknown')
  assert.equal(sent[0].chatId, -100123)
  assert.equal(sent[0].conversationWxId, 'room@chatroom')
  assert.equal(sent[0].source_type, 'solitaire')
  assert.equal(sent[0].content, title.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;'))
  assert.equal(message._xml, xml, 'raw protocol source remains unchanged')
  assert(!sent[0].content.includes('<appmsg>'))
})
test('group solitaire attaches an owner-scoped join button resolving to the real message ids', async () => {
  const {solitaireJoins} = require('../dist/service/SolitaireService')
  const {client, message, sent} = fixture()
  await client.onMessage(message)
  assert.equal(Array.isArray(sent[0].param.inline_keyboard[0]), false)
  const buttons = sent[0].param.inline_keyboard
  assert.equal(buttons.length, 2)
  assert.deepEqual(JSON.parse(JSON.stringify(buttons.map(button => button.text))), ['参与接龙', '自定义参与'])
  assert(buttons[1].callback_data.startsWith('slc:'))
  assert.match(buttons[0].callback_data, /^sl:[a-z0-9]+$/)
  assert(buttons[0].callback_data.length <= 64)
  const target = solitaireJoins.resolve(buttons[0].callback_data.slice(3), 456)
  const remembered = solitaireJoins.latest(456, 'room@chatroom')
  assert.equal(remembered.newMsgId, target.newMsgId, 'the newest solitaire is remembered for /join')
  assert.equal(remembered.toWxid, target.toWxid)
  assert.equal(target.toWxid, 'room@chatroom')
  assert.equal(target.selfId, 'self')
  assert.equal(target.msgId, '1')
  assert.equal(target.newMsgId, message.newMsgId)
  assert.equal(solitaireJoins.resolve(buttons[0].callback_data.slice(3), 999), undefined)
})

test('a one-to-one solitaire also offers the join button targeting that contact', async () => {
  const {solitaireJoins} = require('../dist/service/SolitaireService')
  const {client, message, sent} = fixture()
  client.bindGroupService.resolveWechat = async () => ({chatId: -100124, wxId: 'wxid_friend', type: 0, isReceive: true})
  message.room = async () => null
  await client.onMessage(message)
  assert.equal(sent.length, 1)
  assert.equal(Array.isArray(sent[0].param.inline_keyboard[0]), false)
  const buttons = sent[0].param.inline_keyboard
  assert.equal(buttons[0].text, '参与接龙')
  const target = solitaireJoins.resolve(buttons[0].callback_data.slice(3), 456)
  assert.equal(target.toWxid, 'sender', 'one-to-one targets the counterpart WeChat id')
  assert.equal(target.newMsgId, message.newMsgId)
})
test('an own solitaire update is forwarded even when self messages are disabled', async () => {
  const {client, message, sent} = fixture()
  client.configurationService.getConfig = async () => ({selfMessage: false, receivePublicAccount: true, chatId: 456})
  message.self = () => true
  message.to = async () => ({_wxid: 'room@chatroom', alias: async () => '', name: () => 'Room'})
  await client.onMessage(message)
  assert.equal(sent.length, 1, 'the updated list must keep flowing so joining can continue')
  assert.equal(sent[0].source_type, 'solitaire')
  assert.equal(sent[0].param.inline_keyboard.length, 2)
})

test('red-packet SDK messages and legacy unknown placeholders retain group/topic routing without exposing payment XML', async () => {
  for(const legacy of [false,true]){
    const f = fixture()
    const xml = '<msg><appmsg><type>2001</type><wcpayinfo><nativeurl>private-payment-url</nativeurl></wcpayinfo></appmsg></msg>'
    const packet = new WxMessage({MsgType:49,Content:xml,xml,MsgId:'2',NewMsgId:'9007199254740993999',FromUserName:'sender',ToUserName:'self',CreateTime:2,RoomId:'room@chatroom'})
    assert.equal(packet.type(),'red_packet')
    if(legacy){packet.type = ()=>'unknown';packet.text = ()=>'收到红包，请在手机上查看'}
    packet.from = f.message.from;packet.room = f.message.room;packet.self = ()=>false
    f.client.bindGroupService.resolveWechat = async()=>({chatId:-100123,threadId:77,wxId:'room@chatroom',type:1,isReceive:true})
    await f.client.onMessage(packet)
    assert.equal(f.sent.length,1)
    assert.equal(f.sent[0].content,legacy ? '🧧 收到红包，请在微信客户端查看。' : '🧧 <b>微信红包</b>')
    assert.equal(f.sent[0].source_type,'red_packet');assert.equal(f.sent[0].threadId,77);assert.equal(f.sent[0].chatId,-100123)
    assert(!f.sent[0].content.includes('private-payment-url'))
  }
})

test('self-sent group red packet wrapped in sysmsg paymsg PayMsgType=14 routes to tousername room', async () => {
  const f = fixture()
  const innerXml = '<msg><appmsg><type><![CDATA[2001]]></type><wcpayinfo><receivertitle><![CDATA[恭喜发财，大吉大利]]></receivertitle><nativeurl><![CDATA[wxpay://c2cbizmessagehandler/hongbao/receivehongbao?sendid=180000889620261207&sign=secret]]></nativeurl><paymsgid><![CDATA[180000889620261207]]></paymsgid></wcpayinfo></appmsg></msg>'
  const sysmsgXml = `<sysmsg type="paymsg"><paymsg><PayMsgType>14</PayMsgType><appmsgcontent><![CDATA[${encodeURIComponent(innerXml)}]]></appmsgcontent><fromusername><![CDATA[self]]></fromusername><tousername><![CDATA[48375430841@chatroom]]></tousername><msgsvrid><![CDATA[5119288738455409463]]></msgsvrid></paymsg></sysmsg>`
  const msg = new WxMessage({MsgType: 0, Content: sysmsgXml, xml: sysmsgXml, MsgId: '675008461', NewMsgId: '221018419146490638', FromUserName: 'self', ToUserName: 'self', CreateTime: 2})
  msg.from = async () => ({_wxid: 'self', _alias: '', alias: async () => '', name: () => 'Me'})
  msg.to = async () => ({_wxid: 'self', _alias: '', alias: async () => '', name: () => 'Me'})
  msg.room = async () => undefined
  msg.self = () => true
  f.client.bindGroupService.resolveWechat = async wxId => wxId === '48375430841@chatroom'
    ? ({chatId: -100999, threadId: 0, wxId: '48375430841@chatroom', type: 1, isReceive: true})
    : undefined
  await f.client.onMessage(msg)
  assert.equal(f.sent.length, 1)
  assert.equal(f.sent[0].chatId, -100999)
  assert.equal(f.sent[0].wxId, '48375430841@chatroom')
  assert.equal(f.sent[0].id, '5119288738455409463')
  assert.equal(f.sent[0].source_type, 'red_packet')
  assert.equal(f.sent[0].content, '🧧 <b>恭喜发财，大吉大利</b>')
  assert(!f.sent[0].content.includes('secret'))
})

test('ordinary own messages stay filtered when self messages are disabled', async () => {
  const {client, sent} = fixture()
  client.configurationService.getConfig = async () => ({selfMessage: false, receivePublicAccount: true, chatId: 456})
  const text = new WxMessage({MsgType: 1, Content: 'hi', MsgId: '9', NewMsgId: '9000000000000000099',
    FromUserName: 'self', ToUserName: 'room@chatroom', CreateTime: 3, RoomId: 'room@chatroom'})
  text.self = () => true
  text.room = async () => ({chatroomId: 'room@chatroom', name: 'Room'})
  text.from = async () => ({_wxid: 'self', _alias: '', alias: async () => '', name: () => 'Me'})
  text.to = async () => ({_wxid: 'room@chatroom', alias: async () => '', name: () => 'Room'})
  await client.onMessage(text)
  assert.equal(sent.length, 0)
})