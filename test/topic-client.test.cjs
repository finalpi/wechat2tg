/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const vm = require('node:vm')
const ts = require('typescript')
const {HTMLParser} = require('telegram/extensions/html')
const {Api} = require('telegram')
const {returnBigInt} = require('telegram/Helpers')
const {Markup} = require('telegraf')
const topics = require('../dist/util/TelegramTopicUtils')
const textUtils = require('../dist/util/TelegramTextUtils')
const locationUtils = require('../dist/util/WechatLocation')
const chatId = -10012345
const noop = () => undefined

const compiled = new Map()
function load(file, dependencies) {
  if (!compiled.has(file)) {
    const source = fs.readFileSync(path.join(__dirname, '../src', file.replace(/\.js$/, '.ts')), 'utf8')
    compiled.set(file, ts.transpileModule(source, {
      compilerOptions: {target: ts.ScriptTarget.ES2021, module: ts.ModuleKind.CommonJS, esModuleInterop: true, experimentalDecorators: true},
      fileName: file.replace(/\.js$/, '.ts'),
    }).outputText)
  }
  const exports = {}
  vm.runInNewContext(compiled.get(file), {
    exports, console, Buffer, process: {env: {WEBUI_ENABLED: 'false'}},
    setTimeout: () => 1, clearTimeout: noop,
    require: name => dependencies[name] || {},
  })
  return exports
}

const emojiData = load('util/WechatCustomEmojiData.js', {})
const emojiHtml = load('util/WechatCustomEmoji.js', {
  './WechatCustomEmojiData': emojiData,
  htmlparser2: require('htmlparser2'),
  entities: require('entities'),
})
const [emojiAlias, customEmoji] = Object.entries(emojiData.WECHAT_CUSTOM_EMOJI)[0]

function fixture(customEmojiEnabled = false) {
  const sent = [], saved = [], forwarded = [], lookups = [], commands = new Map(), actions = [], handlers = []
  let enabled = true
  const binding = {chatId, threadId: 77, wxId: 'gh_news', type: 0, isReceive: true, isForwardOthers: true}
  const bind = {
    isManagedForum: async id => id === chatId,
    resolveTelegram: async (id, thread) => id === chatId
      ? enabled && thread === 77 ? {...binding} : undefined
      : {chatId: id, wxId: 'wxid_legacy', isForwardOthers: true},
    resolveWechat: async () => ({...binding}),
    getByWxId: async id => id === binding.wxId ? {...binding} : undefined,
    getBindingByWxId: async id => id === binding.wxId ? {...binding} : undefined,
    createOrUpdate: async value => saved.push({...value}),
    removeByChatIdOrWxId: async () => {throw Error('must not unbind forum')},
  }
  const messages = {
    getByBotMsgId: async (...args) => {lookups.push(args); return messages.stored},
    getByWxMsgId: async () => messages.stored,
    createOrUpdate: async value => saved.push({...value}),
    listRecentByChatId: async (...args) => {lookups.push(args); return []},
  }
  const telegram = new Proxy({}, {get: (_, method) => async (...args) => {
    sent.push({method, args})
    return {message_id: 900}
  }})
  const wxClient = {hasReady: true, hasLogin: true, wxInfo: {wxid: 'me'},
    sendMessage: async message => {forwarded.push(message); return true},
    revokeMessage: async message => forwarded.push(message),
    client: {Message: require('wx2tg-puppet').Message},
  }
  class Filename {constructor(name) {this.fileName = name}}
  const mt = {hasLogin: true, client: {
    getInputEntity: async id => id,
    sendFile: async (...args) => {sent.push({method: 'mtFile', args}); return {id: 901}},
    getMessages: async () => [],
  }}
  const spy = name => name === 'wxClient' ? wxClient : name === 'botClient' ? {client: {telegram}} : name === 'botMTPClient' ? mt : {hasLogin: false}
  const history = {nestedRecords: [], attachments: []}
  const formatting = {
    transformIdentityBodyStr: (_mode, _sender, content) => content,
    escapeHtml: require('../dist/util/FormatUtils').FormatUtils.escapeHtml,
  }
  const channelsReal = require('../dist/util/WechatChannels')
  const channelsDep = {...channelsReal}
  const officialFollowReal = require('../dist/service/WechatOfficialFollowService')
  const officialFollowDep = {...officialFollowReal}
  const friendRemarkReal = require('../dist/service/WechatFriendRemarkService')
  const friendRemarkDep = {...friendRemarkReal}
  const groupMentionReal = require('../dist/service/TelegramGroupMentionService')
  const groupMembers = []
  const contactsStore = new Map()
  const deps = {
    telegraf: {Markup}, 'telegraf/filters': {message: name => name},
    '../base/BaseClient': {AbstractClient: class {static getSpyClient(name) {return spy(name)}}},
    '../util/TelegramTopicUtils': topics, '../util/TelegramTextUtils': textUtils,
    '../util/TelegramIngressEmojiHistory': require('../dist/util/TelegramIngressEmojiHistory'),
    '../util/WechatLocation': locationUtils,
    '../service/WechatVoiceButton': require('../dist/service/WechatVoiceButton'),
    '../util/WechatFileDownload': require('../dist/util/WechatFileDownload'),
    '../util/RecordEmoji': require('../dist/util/RecordEmoji'),
    '../util/TelegramRecordMessage': {
      prepareRecordMessage: require('../dist/util/TelegramRecordMessage').prepareRecordMessage,
      loadRecordPreview: async () => undefined,
    },
    '../util/TransferProgress': require('../dist/util/TransferProgress'),
    '../util/WechatChannels': channelsDep,
    '../service/WechatOfficialFollowService': officialFollowDep,
    '../service/WechatFriendRemarkService': friendRemarkDep,
    '../service/TelegramGroupMentionService': groupMentionReal,
    '../service/WechatGroupManageService': require('../dist/service/WechatGroupManageService'),
    '../service/WechatSyncService': require('../dist/service/WechatSyncService'),
    '../webui/mentions': {
      createGroupMentionService: () => ({
        members: async () => [...groupMembers],
        send: async () => null,
      }),
    },
    '../repository/WxContactRepository': {
      WxContactRepository: {
        getInstance: () => ({
          getByUserName: async id => contactsStore.get(id) || null,
          createOrUpdate: async c => {contactsStore.set(c.userName, c); return c},
        }),
      },
    },
    '../webui/message-events': {messageEvents: {publish: noop}},
    '../util/WechatFileNotice': require('../dist/util/WechatFileNotice'),
    '../util/SafeError': require('../dist/util/SafeError'),
    '../util/TelegramMedia': require('../dist/util/TelegramMedia'),
    '../util/StickerConverterQueue': require('../dist/util/StickerConverterQueue'),
    '../config': {config: {AI_API_KEY: 'synthetic', AI_API_URL: 'https://invalid.example', AI_CONTEXT_LIMIT: 2, WECHAT_CUSTOM_EMOJI_ENABLED: customEmojiEnabled}},
    '../util/WechatCustomEmoji': emojiHtml,
    '../util/TelegramPresentation': require('./helpers/telegram-presentation')(),
    '../util/TelegramRichCard': require('../dist/util/TelegramRichCard'),
    '../util/TelegramRichBlocks': require('../dist/util/TelegramRichBlocks'),
    '../service/TelegramAutoArchiveService': {TelegramAutoArchiveService: {triggerActiveSweep: () => undefined}},
    '../service/ChatForumService': {ChatForumService: {getInstance: () => ({getMode: async () => 'off', isEnabled: async () => false, isManagedForum: async () => false, listForums: async () => [], listTopics: async () => [], getManagedForumChatIds: async () => [], recoverMissingThread: async () => false, reopenClosedTopic: async () => false})}, isForumTopicsMode: v => ['off', 'categorized', 'unified'].includes(v)},
    '../service/ForumMigrationService': {ForumMigrationService: {getInstance: () => ({getProgress: () => ({running: false, cancelled: false, totalGroups: 0, completedGroups: 0, skippedGroups: 0, failedGroups: 0, copiedMessages: 0, skippedMessages: 0, archivedLegacyGroups: 0}), isRunning: () => false, cancel: () => false, migrateAll: async () => ({})})}},
    '../util/TelegramVideoCover': require('../dist/util/TelegramVideoCover'),
    '../util/BotUiEmoji': require('../dist/util/BotUiEmoji'),
    '../util/TelegramSenderStreak': require('../dist/util/TelegramSenderStreak'),
    entities: require('entities'),
    '../util/handleMsg': {getChatHistory: async (_record, _message, _types, _parser, _prefix, context) => {history.context = context; return history}},
    '../util/MessageTemplates': require('../dist/util/MessageTemplates'),
    '../service/WechatAccountClassificationService': {WechatAccountClassificationService:{getInstance:()=>({isOfficialAccount:async()=>false})}},
    'wx2tg-puppet': {Message: {Type: {}, getXmlToJson: () => ({msg: {appmsg: {recorditem: 'xml'}}})}},
    '../entity/Message': {Message: class {}},
    '../util/FormatUtils': {FormatUtils: formatting},
    '../service/TelegramCommandHelper': {setCommand: noop, setSimpleCommandHandler: noop},
    '../service/AiReplyService': {AiReplyService: {getInstance: () => ({generateReplySuggestion: async () => 'suggestion', formatSuggestionsForTelegram: x => x})}},
    '../util/FileUtils': {FileUtils: {downloadBufferWithProxy: async () => Buffer.from('data')}},
    'node:fs': {existsSync: () => true, readFileSync: () => Buffer.from('gif')},
    'node:path': path,
    'telegram': {Api: {DocumentAttributeFilename: Filename}},
    'telegram/Helpers': require('telegram/Helpers'),
    'telegram/client/uploads': {CustomFile: class {}},
  }
  const {TelegramBotClient} = load('client/TelegramBotClient.js', deps)
  const client = Object.create(TelegramBotClient.prototype)
  Object.assign(client, {
    bindGroupService: bind, messageService: messages,
    configurationService: {getConfig: async () => ({})},
    i18n: {t: key => key, getLanguage: () => 'zh-CN'},
    logger: {info: noop, warn: noop, error: noop, debug: noop},
    messageSender: {
      sendText: async (...args) => {sent.push({method: 'text', args}); return {message_id: 800}},
      sendFile: async (...args) => {sent.push({method: 'file', args}); return {message_id: 801}},
    },
  })
  client.sendTelegramRequest = async (_id, fn) => fn()
  client.onMessage({on: (kind, fn) => handlers.push({kind, fn})})
  client.onBotCommand({command: (name, fn) => commands.set(name, fn), start: noop, help: noop})
  client.onBotAction({action: (pattern, fn) => actions.push({pattern, fn})})
  const ctx = (thread = 77, extra = {}, id = chatId) => {
    const message = {message_id: 20, message_thread_id: thread, text: 'hello', ...extra}
    return {chat: {id, type: 'supergroup'}, message, update: {message}, text: message.text,
      telegram: Object.assign(Object.create(telegram), {getFileLink: async () => new URL('https://invalid.example/file')}),
      reply: async (text, options) => {sent.push({method: 'reply', args: [id, text, options]}); return {message_id: 900}},
      replyWithPhoto: async (photo, options) => {sent.push({method: 'replyWithPhoto', args: [id, photo, options]}); return {message_id: 902}},
      deleteMessage: async () => {sent.push({method: 'deleteMessage', args: [id]}); return true},
      answerCbQuery: async (text) => {sent.push({method: 'answerCbQuery', args: [text]}); return undefined},
      editMessageReplyMarkup: async () => undefined,
      editMessageText: async (text, options) => {sent.push({method: 'editMessageText', args: [id, text, options]}); return undefined},
    }
  }
  const action = async (data, context, {wait = true} = {}) => {
    context.callbackQuery = {message: context.message}
    delete context.message
    const match = actions.find(a => a.pattern.test(data))
    context.match = {input: data}
    await match.fn(context)
    if (wait) await client.waitForPendingMediaDownloads()
  }
  return {client, bind, messages, sent, saved, forwarded, lookups, commands, ctx, action, mt, wxClient, Filename, history, formatting, channelsDep, officialFollowDep, friendRemarkDep, groupMembers, contactsStore,
    text: context => handlers.find(h => h.kind === 'text').fn(context),
    photo: context => handlers.find(h => h.kind === 'photo').fn(context),
    location: context => handlers.find(h => Array.isArray(h.kind) && h.kind.some(field=>field in context.message)).fn(context),
    disable: () => {enabled = false},
  }
}

function userFixture() {
  const forwarded = [], handlers = [], lookups = []
  let forward = true
  class PeerUser {constructor(id) {this.userId = {eq: other => id === other}}}
  class NewMessage {}
  class DeletedMessage {}
  const wx = {wxInfo: {wxid: 'me'}, sendMessage: async msg => forwarded.push(msg), revokeMessage: async msg => forwarded.push(msg)}
  const {UserMTProtoClient} = load('client/UserMTProtoClient.js', {
    '../base/BaseClient': {AbstractClient: class {static getSpyClient() {return wx}}},
    '../util/TelegramTopicUtils': topics, '../util/TelegramTextUtils': textUtils,
    '../service/ConfigurationService': {ConfigurationService: {getInstance: () => ({getConfig: async () => ({botId: 2})})}},
    '../service/BindGroupService': {BindGroupService: {getInstance: () => ({resolveTelegram: async (id, thread) => {
      lookups.push([id, thread])
      return id === chatId && thread === 77 ? {wxId: 'gh_news', isForwardOthers: forward} : undefined
    }})}},
    '../service/MessageService': {MessageService: {getInstance: () => ({getByBotMsgId: async (id, msgId) => {
      lookups.push([id, msgId])
      return {chatId: id, threadId: 77, wxSenderId: 'me'}
    }})}},
    'telegram': {Api: {...Api, PeerUser}}, 'telegram/Helpers': {returnBigInt: value => value},
    '../util/WechatLocation': locationUtils,
    '../service/TelegramAutoArchiveService': {TelegramAutoArchiveService: {forClient: () => ({start: noop, stop: noop})}},
    'telegram/events': {NewMessage}, 'telegram/events/DeletedMessage': {DeletedMessage},
  })
  const client = Object.create(UserMTProtoClient.prototype)
  client.client = {getMe: async () => ({id: 1}), checkAuthorization: async () => false, start: async () => undefined,
    addEventHandler: (fn, event) => handlers.push({fn, event}),
  }
  client.createFolder = noop
  return {client, forwarded, lookups, handlers, PeerUser, NewMessage, DeletedMessage, disableForward: () => {forward = false}}
}

const flush = () => new Promise(resolve => setImmediate(resolve))
const outbound = (type = 0) => ({id: 'wx-1', chatId, threadId: 77, conversationWxId: 'gh_news', wxId: 'gh_news', senderId: 'gh_news', sender: 'News', content: 'hello', type,
  file: {fileName: 'test.bin', file: Buffer.from('data'), sendType: 'document'}})

for (const quoteThread of [undefined, 77, 88]) {
  test(`text ingress uses current topic, not quoted topic ${quoteThread}`, async () => {
    const f = fixture()
    f.messages.stored = {chatId, threadId: quoteThread}
    const c = f.ctx(77, quoteThread ? {reply_to_message: {message_id: 10, message_thread_id: quoteThread}} : {})
    await f.text(c)
    assert.equal(f.forwarded[0].threadId, 77)
    assert.equal(f.forwarded[0].conversationWxId, 'gh_news')
    assert.equal(f.forwarded[0].param?.replyMessageId, quoteThread === 77 ? 10 : undefined)
    if (quoteThread) assert.deepEqual(f.lookups[0], [chatId, 10, 77])
  })
}

test('Bot API text and captions restore only inline WeChatPack entities in the current topic', async () => {
  const f = fixture(false)
  const entities = [{type:'custom_emoji',custom_emoji_id:emojiData.WECHAT_CUSTOM_EMOJI['[微笑]'].id,offset:4,length:2}]
  await f.text(f.ctx(77,{text:'hi🙂🙂',entities}))
  await f.client.handleFileMessage(f.ctx(77,{text:undefined,caption:'hi🙂🙂',caption_entities:entities,document:{file_id:'file',file_name:'test.bin'}}),'document')
  await flush()
  assert.deepEqual(f.forwarded.filter(message=>message.type === 0).map(message=>[message.content,message.threadId,message.conversationWxId]),
    [['hi🙂[微笑]',77,'gh_news'],['hi🙂[微笑]',77,'gh_news']])
})

test('Bot API with no custom entities recovers a known ID via its own exact MTProto message', async () => {
  const f = fixture(false),debug = [],reads = []
  const text = '🙂🙂',botId = 123,senderId = 555
  const ctx = f.ctx(77,{text})
  Object.assign(ctx,{botInfo:{id:botId},from:{id:senderId}})
  const entity = new Api.MessageEntityCustomEmoji({offset:2,length:2,documentId:returnBigInt(emojiData.WECHAT_CUSTOM_EMOJI['[皱眉]'].id)})
  const message = new Api.Message({id:20,date:1,peerId:new Api.PeerChannel({channelId:returnBigInt('12345')}),fromId:new Api.PeerUser({userId:returnBigInt(senderId)}),message:text,entities:[entity]})
  // GramJS receives the marked chat ID, which need not use the synthetic fixture's short form.
  const telegramChat = Number(require('telegram').utils.getPeerId(message.peerId))
  ctx.chat.id = telegramChat
  f.bind.resolveTelegram = async () => ({wxId:'gh_news'})
  f.client.dealWithCommand = async()=>false
  f.client.logger.debug = line=>debug.push(line)
  Object.assign(f.mt.client,{connected:true,getMe:async()=>({userId:returnBigInt(botId)}),
    getMessages:async(...args)=>{reads.push(args);return [message]},
  })
  await f.text(ctx)
  assert.deepEqual(reads,[[telegramChat,{ids:[20]}]])
  assert.equal(f.forwarded[0].content,'🙂[皱眉]')
  assert.match(debug.at(-1),/botApi=0, custom=1, known=1, restored=1, history=checked/)
  assert(!debug.at(-1).includes(text))
  // A stale/wrong message from the same peer must not supply emoji metadata.
  const second = fixture(false)
  second.bind.resolveTelegram = f.bind.resolveTelegram
  second.client.dealWithCommand = async()=>false
  Object.assign(second.mt.client,{connected:true,getMe:f.mt.client.getMe,getMessages:async()=>[new Api.Message({
    id:20,date:1,peerId:message.peerId,fromId:new Api.PeerUser({userId:returnBigInt(senderId + 1)}),message:text,entities:[entity],
  })]})
  await second.text(ctx)
  assert.equal(second.forwarded[0].content,text)
})

for (const thread of [undefined, 1, 88]) {
  test(`General/unknown ${thread} blocks text and media before download`, async () => {
    const f = fixture()
    // Explicit undefined bypasses the fixture's default topic.
    const c = f.ctx(77, {message_thread_id: thread, document: {file_id: 'file', file_name: 'test.bin'}})
    await f.text(c)
    await f.client.handleFileMessage(c, 'document')
    assert.equal(f.forwarded.length, 0)
  })
}

test('topic media roots, replies and their captions carry routing metadata', async () => {
  const f = fixture()
  f.messages.stored = {chatId, threadId: 77}
  for (const reply of [undefined, {message_id: 10, message_thread_id: 77}]) {
    const c = f.ctx(77, {text: undefined, caption: 'caption', reply_to_message: reply, document: {file_id: 'file', file_name: 'test.bin'}})
    await f.client.handleFileMessage(c, 'document')
    await flush()
  }
  assert.equal(f.forwarded.length, 4)
  for (const msg of f.forwarded) {
    assert.equal(msg.threadId, 77)
    assert.equal(msg.conversationWxId, 'gh_news')
  }
  assert.equal(f.forwarded.filter(m => m.param?.replyMessageId === 10).length, 2)
  await f.client.sendGif('file.webp', 'file.gif', f.ctx())
  assert.equal(f.forwarded.at(-1).threadId, 77)
})

test('disabled topics block ingress while ordinary legacy text remains unchanged', async () => {
  const f = fixture()
  f.disable()
  await f.text(f.ctx())
  assert.equal(f.forwarded.length, 0)
  await f.text(f.ctx(undefined, {message_thread_id: undefined, text: '\\/command'}, -55))
  assert.equal(f.forwarded[0].content, '/command')
  assert.equal(f.forwarded[0].threadId, undefined)
  assert.equal(f.forwarded[0].conversationWxId, 'wxid_legacy')
})

test('text/file persistence, Bot API card/location, retry uploads and notices retain topic', async () => {
  const f = fixture()
  await f.client.sendTextMsgSynchronously(outbound())
  await f.client.sendBufferedMessage(outbound(1))
  for (const saved of f.saved) {
    assert.equal(saved.threadId, 77)
    assert.equal(saved.conversationWxId, 'gh_news')
  }
  assert.equal(f.sent.find(s => s.method === 'text').args[2].message_thread_id, 77)
  assert.equal(f.sent.find(s => s.method === 'file').args[2].message_thread_id, 77)
  await f.client.sendBusinessCardMessage(outbound(4), {})
  await f.client.sendLocationMessage({...outbound(5),source_text:'<msg><location x="1" y="2" /></msg>'}, {})
  assert.deepEqual(f.sent.find(s => s.method === 'sendLocation').args.slice(0,3),[chatId,1,2])
  for (const fileType of ['photo', 'video', 'voice', 'animation', 'document']) {
    await f.client.sendWechatRetryFile(chatId, Buffer.from('data'), {fileName: 'retry', fileType, threadId: 77, replyToMessageId: 22})
  }
  await f.client.sendTelegramFileNotice(chatId, 'upload', 77)
  for (const send of f.sent.filter(s => String(s.method).startsWith('send'))) {
    assert.equal(send.args.at(-1).message_thread_id, 77)
  }
})

test('WeChat venue metadata survives Telegram forwarding into a different binding', async () => {
  const f = fixture()
  await f.client.sendLocationMessage({...outbound(5),source_text:'<msg><location x="0" y="-2.5" poiname="测试地点" label="测试地址" /></msg>'}, {})
  const venue = f.sent.find(s => s.method === 'sendVenue')
  assert.deepEqual(venue.args.slice(0,5),[chatId,0,-2.5,'测试地点','测试地址'])
  assert.equal(venue.args[5].message_thread_id,77)
  assert.deepEqual(venue.args[5].reply_markup, {
    inline_keyboard: [[
      {text: '📋 复制地名', copy_text: {text: '测试地点'}},
      {text: '📋 复制地址', copy_text: {text: '测试地址'}},
    ]],
  })
  // Group chat prefixes sender in venue title while copy button still copies the pure place name
  await f.client.sendLocationMessage({
    ...outbound(5),
    wxId: '48375430841@chatroom',
    sender: '<b>香蕉皮</b>',
    source_text: '<msg><location x="28.69" y="115.85" poiname="沁悦荟" label="江西省南昌市红谷滩区" /></msg>',
  }, {})
  const groupVenue = f.sent.filter(s => s.method === 'sendVenue').at(-1)
  assert.deepEqual(groupVenue.args.slice(0,5), [chatId, 28.69, 115.85, '香蕉皮 · 沁悦荟', '江西省南昌市红谷滩区'])
  assert.deepEqual(groupVenue.args[5].reply_markup, {
    inline_keyboard: [[
      {text: '📋 复制地名', copy_text: {text: '沁悦荟'}},
      {text: '📋 复制地址', copy_text: {text: '江西省南昌市红谷滩区'}},
    ]],
  })
  const location = {latitude:venue.args[1],longitude:venue.args[2]}
  const incoming = {venue:{location,title:venue.args[3],address:venue.args[4]},forward_origin:{type:'user'}}
  await f.location(f.ctx(undefined,{...incoming,message_thread_id:undefined},-55))
  await f.location(f.ctx(77,{location:{latitude:90,longitude:180,live_period:60}}))
  await f.location(f.ctx(88,incoming))
  await f.location(f.ctx(77,{location:{latitude:91,longitude:0}}))
  assert.equal(f.forwarded.length,2)
  assert.equal(f.forwarded[0].conversationWxId,'wxid_legacy')
  assert.equal(f.forwarded[0].threadId,undefined)
  assert.equal(f.forwarded[0].type,5)
  assert.deepEqual(f.forwarded[0].location,{latitude:0,longitude:-2.5,title:'测试地点',address:'测试地址'})
  assert.equal(f.forwarded[1].conversationWxId,'gh_news')
  assert.equal(f.forwarded[1].threadId,77)
  assert.match(f.forwarded[1].source_text,/x="90" y="180".*label="90, 180" poiname="位置"/)
})

test('a WeChat location with only an address keeps that text through a Telegram forward', async () => {
  const f = fixture()
  await f.client.sendLocationMessage({...outbound(5),source_text:'<msg><location x="1" y="2" poiname="  " label="测试路 &amp; 12 号" /></msg>'}, {})
  const venue = f.sent.find(s => s.method === 'sendVenue')
  assert.deepEqual(venue.args.slice(0,5),[chatId,1,2,'测试路 & 12 号','测试路 & 12 号'])
  const location = {latitude:1,longitude:2}
  await f.location(f.ctx(77,{location,venue:{location,title:venue.args[3],address:venue.args[4]}}))
  assert.match(f.forwarded[0].source_text,/poiname="测试路 &amp; 12 号"/)
})

test('/location rebuilds an old card from its exact archived XML without changing its original receipt', async () => {
  const f = fixture(), owner = 55, botId = 123
  f.client.configurationService.getConfig = async()=>({chatId:owner})
  f.messages.stored = {chatId,threadId:77,type:5,tgBotMsgId:10,source_type:'location',
    source_text:'wxid_original:\n<msg><location x="0" y="2.5" poiname="测试地点" label="测试地址" /></msg>'}
  const original = {chat:{id:chatId},from:{id:botId},message_id:10,message_thread_id:77,location:{latitude:0,longitude:2.5}}
  const ctx = (reply = original, from = owner) => Object.assign(f.ctx(77,{reply_to_message:reply}),{chat:{id:chatId,type:'supergroup',is_forum:true},from:{id:from},botInfo:{id:botId}})
  const restore = f.commands.get('location')
  await restore(ctx(original,99))
  await restore(ctx({...original,message_thread_id:88}))
  await restore(ctx({...original,has_protected_content:true}))
  await restore(ctx({...original,from:{id:99}}))
  assert.equal(f.lookups.length,0)
  await restore(ctx())
  const venue = f.sent.filter(s=>s.method === 'sendVenue')
  assert.equal(venue.length,1)
  assert.deepEqual(venue[0].args.slice(0,5),[chatId,0,2.5,'测试地点','测试地址'])
  assert.equal(venue[0].args[5].message_thread_id,77)
  assert.equal(f.saved.length,0)
  assert.equal(f.forwarded.length,0)
  f.messages.stored = undefined
  await restore(ctx())
  assert.deepEqual(f.lookups,[[chatId,10,77],[chatId,10,77]])
  assert.equal(f.sent.at(-1).args[1],'location.unavailable')
})

test('/location handles a reply chain in a non-forum supergroup and reads the original legacy button', async () => {
  const f = fixture(), botId = 123, owner = 55
  f.client.configurationService.getConfig = async()=>({chatId:owner})
  const location = {latitude:0,longitude:2.5}
  const reply = {chat:{id:chatId},from:{id:botId},message_id:10,location,reply_markup:{inline_keyboard:[[{text:'旧地点',callback_data:'null'}]]}}
  const ctx = Object.assign(f.ctx(10,{reply_to_message:reply}),{from:{id:owner},botInfo:{id:botId}})
  await f.commands.get('location')(ctx)
  assert.deepEqual(f.lookups,[[chatId,10,undefined]])
  assert.deepEqual(f.sent[0].args.slice(0,5),[chatId,0,2.5,'旧地点','旧地点'])
  assert.equal(f.sent[0].args[5].message_thread_id,undefined)
  // A native venue has its own text; history cleanup should not prevent restoring it.
  reply.venue = {title:'新地点',address:'新地址',location}
  await f.commands.get('location')(ctx)
  assert.equal(f.lookups.length,1)
  assert.deepEqual(f.sent[1].args.slice(0,5),[chatId,0,2.5,'新地点','新地址'])
})

test('manual WeChat download retries normalize static stickers and preserve topic, reply and caption',async()=>{
  const {image,animatedGif} = require('./helpers/telegram-media.cjs')
  const sharp = require('sharp'),f = fixture(),options = {fileName:'emoji.gif',fileType:'animation',threadId:77,replyToMessageId:23,caption:'<b>sender</b>'}
  const buff = await image('gif')
  await f.client.sendWechatRetryFile(chatId,buff,options)
  const sent = f.sent.at(-1)
  assert.equal(sent.method,'sendPhoto');assert.equal(sent.args[1].filename,'emoji.png')
  assert.equal((await sharp(sent.args[1].source).metadata()).format,'png')
  assert.equal(sent.args[2].message_thread_id,77);assert.equal(JSON.parse(sent.args[2].reply_parameters).message_id,23)
  assert.equal(sent.args[2].caption,options.caption);assert.equal(options.fileType,'animation')
  await f.client.sendWechatRetryFile(chatId,animatedGif,options)
  assert.equal(f.sent.at(-1).method,'sendAnimation');assert.equal(f.sent.at(-1).args[1].source,animatedGif)
})

test('large-file upload sends document via MTProto sendFile with pacing and no progress bar edits',async()=>{
  const f = fixture(),receipt = await f.client.sendTelegramFileNotice(chatId,'transfer',77)
  const result = await f.client.sendLargeDocumentViaTelegramApi({...outbound(1),param:{telegramUploadNoticeMessageId:receipt}})
  assert.equal(result.message_id,901)
  const uploads = f.sent.filter(s=>s.method === 'mtFile')
  assert.equal(uploads.length,1)
  assert.equal(uploads[0].args[0],chatId)
  assert.equal(uploads[0].args[1].forceDocument,true)
  assert.equal(uploads[0].args[1].workers,8)
  assert.equal(typeof uploads[0].args[1].progressCallback,'function')
  assert.equal(f.sent.filter(s=>s.method === 'editMessageText').length,0)
})

test('priority uploader yields between chunks while a foreground Telegram send is active', async () => {
  const f = fixture()
  const events = []
  f.client.inFlightForegroundTelegramRequests = 1
  const waitPromise = f.client.waitForForegroundTelegramIdle(5000).then(() => events.push('resumed'))
  await flush()
  assert.deepEqual(events, [])
  f.client.inFlightForegroundTelegramRequests = 0
  for (const wake of f.client.foregroundRequestWaiters.splice(0)) wake()
  await waitPromise
  assert.deepEqual(events, ['resumed'])
})

test('verifyRecentTelegramTextDelivery distinguishes delivered, missing, and disconnected MTProto', async () => {
  const f = fixture()
  const nowSec = Math.floor(Date.now() / 1000)
  // When MTProto is not connected, status is unknown (safe default).
  assert.deepEqual({...await f.client.verifyRecentTelegramTextDelivery(chatId, '<b>hello &amp; hi</b>', Date.now(), 77)}, {status: 'unknown'})
  f.mt.client.connected = true
  // Connected and no matching message -> missing (safe to auto-retry).
  f.mt.client.getMessages = async () => [{id: 10, date: nowSec, message: 'other', replyTo: {forumTopic: true, replyToTopId: 77}}]
  assert.deepEqual({...await f.client.verifyRecentTelegramTextDelivery(chatId, '<b>hello &amp; hi</b>', Date.now(), 77)}, {status: 'missing'})
  // Connected and matching message found -> delivered (recover receipt without duplicate).
  f.mt.client.getMessages = async () => [{id: 42, date: nowSec, message: 'hello & hi', replyTo: {forumTopic: true, replyToTopId: 77}}]
  assert.deepEqual({...await f.client.verifyRecentTelegramTextDelivery(chatId, '<b>hello &amp; hi</b>', Date.now(), 77)}, {status: 'delivered', messageId: 42})
})

test('large MTProto uploads specify topic root and topMsgId, with original reply when present', async () => {
  const f = fixture()
  await f.client.sendLargeDocumentViaTelegramApi(outbound(1))
  await f.client.sendLargeDocumentViaTelegramApi({...outbound(1), param: {reply_id: 23}})
  const uploads = f.sent.filter(s => s.method === 'mtFile')
  assert.equal(uploads[0].args[1].replyTo, 77)
  assert.equal(uploads[1].args[1].replyTo, 23)
  assert(uploads.every(s => s.args[1].topMsgId === 77))
})

for (const enabled of [false, true]) {
  test(`direct HTML bypasses preserve routing and custom emoji (enabled=${enabled})`, async () => {
    const f = fixture(enabled)
    const caption = `<b>${emojiAlias} 🙂</b>`
    const expected = emojiHtml.renderWechatCustomEmojiHtml(caption, enabled)
    const msg = {...outbound(1), sender: caption, content: caption, param: {reply_id: 23}}
    await f.client.sendLargeDocumentViaTelegramApi(msg)
    await f.client.sendBusinessCardMessage(msg, {})
    for (const fileType of ['photo', 'video', 'voice', 'animation', 'document']) {
      await f.client.sendWechatRetryFile(chatId, Buffer.from('data'), {
        fileName: 'retry', fileType, caption, threadId: 77, replyToMessageId: 23,
      })
    }
    const uploads = f.sent.filter(s => s.method === 'mtFile' || ['sendPhoto', 'sendVideo', 'sendVoice', 'sendAnimation', 'sendDocument'].includes(s.method))
    assert.equal(uploads.length, 7)
    for (const send of uploads) {
      const params = send.args.at(-1)
      assert.equal(params.caption, expected)
      assert.equal(send.method === 'mtFile' ? params.topMsgId : params.message_thread_id, 77)
      if (send.method === 'mtFile') assert.equal(params.replyTo, 23)
      else if (send !== uploads[1]) assert.equal(JSON.parse(params.reply_parameters).message_id, 23)
    }
    assert.equal(msg.sender, caption)
    assert.equal(msg.content, caption)
    const attachment = {fileName: 'record.txt', title: `${emojiAlias} <literal>`, type: 'file'}
    await f.client.sendChatHistoryAttachment(chatId, Buffer.from('data'), attachment, 23, 77)
    const sentAttachment = f.sent.at(-1).args[2]
    assert.equal(sentAttachment.caption, emojiHtml.renderWechatCustomEmojiHtml(`${emojiAlias} &lt;literal&gt;`, enabled))
    assert.equal(JSON.parse(sentAttachment.reply_parameters).message_id, 23)
    assert.equal(sentAttachment.message_thread_id, 77)
  })
}

test('formatted custom-emoji HTML splits at 4096 in order with first ID and raw archive preserved', async () => {
  const f = fixture(true)
  f.formatting.transformIdentityBodyStr = (_mode, sender, body) => `<b>${sender}</b>\n<blockquote>${body}</blockquote>`
  const message = {...outbound(), sender: 'sender', content: 'x'.repeat(4088) + emojiAlias + '&amp;' + 'y'.repeat(5000), source_text: 'raw WeChat XML',
    param: {reply_id: 23, inline_keyboard: [{text: 'open', callback_data: 'open'}]}}
  const original = {...message}
  const formatted = f.formatting.transformIdentityBodyStr(null, message.sender, message.content)
  const expected = emojiHtml.splitTelegramHtml(emojiHtml.renderWechatCustomEmojiHtml(formatted, true), 4096)
  const sent = []
  let active = false
  const base = load('message/MessageSender.js', {
    '../client/TelegramBotClient': {TelegramBotClient: {getSpyClient: () => ({client: {telegram: {sendChatAction: async () => undefined}}})}},
  })
  const {TelegramBotApiMessageSender} = load('message/TelegramBotApiMessageSender.js', {
    './MessageSender': base,
    '../config': {config: {WECHAT_CUSTOM_EMOJI_ENABLED: true}},
    '../util/WechatCustomEmoji': emojiHtml,
    '../util/TelegramPresentation': require('./helpers/telegram-presentation')(),
    '../util/TelegramRichCard': require('../dist/util/TelegramRichCard'),
    '../util/TelegramRichBlocks': require('../dist/util/TelegramRichBlocks'),
    '../service/TelegramAutoArchiveService': {TelegramAutoArchiveService: {triggerActiveSweep: () => undefined}},
    '../service/ChatForumService': {ChatForumService: {getInstance: () => ({getMode: async () => 'off', isEnabled: async () => false, isManagedForum: async () => false, listForums: async () => [], listTopics: async () => [], getManagedForumChatIds: async () => [], recoverMissingThread: async () => false, reopenClosedTopic: async () => false})}, isForumTopicsMode: v => ['off', 'categorized', 'unified'].includes(v)},
    '../service/ForumMigrationService': {ForumMigrationService: {getInstance: () => ({getProgress: () => ({running: false, cancelled: false, totalGroups: 0, completedGroups: 0, skippedGroups: 0, failedGroups: 0, copiedMessages: 0, skippedMessages: 0, archivedLegacyGroups: 0}), isRunning: () => false, cancel: () => false, migrateAll: async () => ({})})}},
    '../util/TelegramVideoCover': require('../dist/util/TelegramVideoCover'),
    '../util/BotUiEmoji': require('../dist/util/BotUiEmoji'),
    '../util/TelegramSenderStreak': require('../dist/util/TelegramSenderStreak'),
    entities: require('entities'),
    '../util/TelegramKeyboard': require('../dist/util/TelegramKeyboard'),
    '../util/TelegramMedia': require('../dist/util/TelegramMedia'),
    '../util/StickerConverterQueue': require('../dist/util/StickerConverterQueue'),
    '../util/MessageTemplates': require('../dist/util/MessageTemplates'),
    'abort-controller': AbortController,
  })
  f.client.messageSender = new TelegramBotApiMessageSender({telegram: {sendMessage: async (id, html, options) => {
    assert.equal(active, false)
    active = true
    await flush()
    sent.push({id, html, options})
    active = false
    return {message_id: 800 + sent.length}
  }}})
  assert.equal(await f.client.sendTextMsgSynchronously(message), true)
  assert.deepEqual(sent.map(s => s.html), Array.from(expected))
  assert(sent.length > 1)
  for (const part of sent) {
    assert.equal(part.id, chatId)
    assert.equal(part.options.message_thread_id, 77)
    assert.equal(part.options.reply_parameters.message_id, 23)
    assert.equal(part.options.reply_markup.inline_keyboard[0][0].callback_data, 'open')
    assert(HTMLParser.parse(part.html)[0].length <= 4096)
    assert.equal((part.html.match(/<blockquote>/g) || []).length, (part.html.match(/<\/blockquote>/g) || []).length)
    assert.equal((part.html.match(/<tg-emoji /g) || []).length, (part.html.match(/<\/tg-emoji>/g) || []).length)
  }
  assert(sent.some(s => s.html.includes(`emoji-id="${customEmoji.id}"`)))
  assert.equal(f.saved.at(-1).tgBotMsgId, 801)
  assert.equal(f.saved.at(-1).content, original.content)
  assert.equal(f.saved.at(-1).source_text, original.source_text)
  assert.equal(message.content, original.content)
  assert.equal(message.sender, original.sender)
})

test('short disabled sends stay byte-identical and failed later chunks stop with uncertain delivery', async () => {
  const f = fixture()
  const short = {...outbound(), content: `<b>${emojiAlias} 🙂</b>`}
  await f.client.sendTextMsgSynchronously(short)
  assert.equal(f.sent.find(s => s.method === 'text').args[1], short.content)
  let calls = 0
  f.client.messageSender.sendText = async () => {
    calls++
    if (calls === 2) throw new Error('Request timeout')
    return {message_id: 801}
  }
  // The existing queue-level error policy remains responsible for timeout classification.
  f.client.dealException = async () => undefined
  assert.equal(await f.client.sendTextMsgSynchronously({...outbound(), content: `<b>${'x'.repeat(10000)}</b>`}), false)
  assert.equal(calls, 2)
  assert.equal(f.client.currentDeliveryUncertain, true)
})

test('nested history renders and splits HTML without losing callback topic, reply or keyboard', async () => {
  const f = fixture(true)
  const stored = {...outbound(), source_text: 'xml', tgBotMsgId: 12, wxMsgId: 'wx-1'}
  const content = `<b>${emojiAlias}${'z'.repeat(5000)}</b>`
  f.history.nestedRecords.push({id: 'nested', content, nestedRecords: [{id: 'child', title: 'child'}], attachments: []})
  await f.client.replyNestedChatHistory(f.ctx(), stored, 23, 'nested')
  const replies = f.sent.filter(s => s.method === 'reply')
  assert.equal(replies.length, 2)
  assert(replies[0].args[1].includes(`emoji-id="${customEmoji.id}"`))
  for (const reply of replies) {
    assert.equal(reply.args[2].message_thread_id, 77)
    assert.equal(reply.args[2].reply_parameters.message_id, 23)
    assert.equal(reply.args[2].reply_markup.inline_keyboard[0][0].callback_data, 'chrw:wx-1:child')
    assert(HTMLParser.parse(reply.args[1])[0].length <= 4096)
  }
  assert.equal(f.history.nestedRecords[0].content, content)
  assert.equal(f.history.context.kind,'official')
  assert.equal(f.history.context.topic,'')
})

test('upload recovery rejects an identical filename in another topic', async () => {
  const f = fixture()
  const doc = {attributes: [new f.Filename('same.bin')], size: 4}
  f.mt.client.getMessages = async () => [
    {id: 10, document: doc, replyTo: {forumTopic: true, replyToMsgId: 88}},
    {id: 11, document: doc, replyTo: {forumTopic: true, replyToTopId: 77, replyToMsgId: 55}},
  ]
  assert.equal(await f.client.findRecentUploadedTelegramDocumentMessageId(f.mt, chatId, 'same.bin', 4, 0, 77), 11)
  assert.equal(await f.client.findRecentUploadedTelegramDocumentMessageId(f.mt, chatId, 'same.bin', 4, 0, 77, 12),undefined)
})

test('AI context is scoped by current topic before repository limit and General is blocked', async () => {
  const f = fixture()
  const c = f.ctx(77, {text: '/ai suggest'})
  c.telegram = {editMessageText: async () => undefined}
  await f.client.handleAiCommand(c)
  assert.deepEqual(f.lookups, [[chatId, 6, 77]])
  await f.client.handleAiCommand(f.ctx(1, {text: '/ai suggest'}))
  assert.equal(f.lookups.length, 1)
})

test('message/forward callbacks update only resolved topic and forum mutations are blocked', async () => {
  const f = fixture()
  for (const command of ['message', 'forward']) {
    await f.commands.get(command)(f.ctx())
    await f.action(command, f.ctx())
  }
  assert.equal(f.saved.length, 2)
  assert(f.saved.every(v => v.threadId === 77 && v.wxId === 'gh_news'))
  await f.action('forward', f.ctx(1))
  assert.equal(f.saved.length, 2)
  for (const command of ['quit', 'unbind', 'sync']) await f.commands.get(command)(f.ctx())
  assert.equal(f.sent.filter(s => s.method === 'reply' && s.args[1].includes('/official')).length, 3)
})

test('revoke and attachment/retry callbacks reject records from another topic or chat', async () => {
  const f = fixture()
  f.messages.stored = {chatId, threadId: 88, source_text: 'xml', source_type: 'file', wxSenderId: 'me'}
  f.client.downloadChatHistoryAttachment = async () => {throw Error('must not download')}
  f.client.buildWechatRetryMessage = () => {throw Error('must not download')}
  await f.commands.get('revoke')(f.ctx(77, {reply_to_message: {message_id: 10}}))
  for (const data of ['chr:10:root', 'chrw:wx:root', 'chrf:10:root:a', 'chrfw:wx:root:a', 'wmr:wx']) await f.action(data, f.ctx())
  assert.equal(f.forwarded.length, 0)
  assert.equal(f.sent.filter(s => s.method === 'sendDocument').length, 0)
  f.messages.stored.chatId = -55
  f.messages.stored.threadId = 77
  await f.action('wmr:wx', f.ctx())
})

test('UserMTProto forwarding resolves current topic and honors its forward flag for text/media', async () => {
  const f = userFixture()
  await f.client.listenMessage()
  await flush()
  const listener = f.handlers.find(h => h.event instanceof f.NewMessage).fn
  const message = thread => ({id: 20, chatId: {toJSNumber: () => chatId}, fromId: new f.PeerUser(3),
    message: 'hello 🙂🙂', entities:[new Api.MessageEntityCustomEmoji({offset:8,length:2,documentId:returnBigInt(emojiData.WECHAT_CUSTOM_EMOJI['[皱眉]'].id)})],
    replyTo: {forumTopic: true, replyToTopId: thread, replyToMsgId: 10},
    media: {className: 'MessageMediaDocument'}, document: {mimeType: 'application/pdf'}, downloadMedia: async () => Buffer.from('pdf')})
  await listener({message: message(77)})
  await flush()
  assert.equal(f.forwarded.length, 2)
  assert(f.forwarded.every(msg => msg.threadId === 77 && msg.conversationWxId === 'gh_news'))
  assert.equal(f.forwarded.find(msg=>msg.type === 0).content,'hello 🙂[皱眉]')
  await listener({message: message(88)})
  await listener({message: {...message(77), replyTo: undefined}})
  f.disableForward()
  await listener({message: message(77)})
  assert.equal(f.forwarded.length, 2)
})

test('UserMTProto forwards geo media as locations, not downloads, and honors the forward flag', async () => {
  const f = userFixture()
  await f.client.listenMessage()
  await flush()
  const listener = f.handlers.find(h => h.event instanceof f.NewMessage).fn
  const geo = new Api.GeoPoint({lat:1,long:2,accessHash:returnBigInt(0)})
  const venue = new Api.MessageMediaVenue({geo,title:'地点',address:'地址',provider:'',venueId:'',venueType:''})
  const message = {id:20,chatId:{toJSNumber:()=>chatId},fromId:new f.PeerUser(3),message:'',
    replyTo:{forumTopic:true,replyToTopId:77},downloadMedia:()=>{throw Error('Geo media are not files')}}
  await listener({message:{...message,media:venue}})
  await listener({message:{...message,media:new Api.MessageMediaGeo({geo})}})
  await listener({message:{...message,media:new Api.MessageMediaGeoLive({geo,period:60})}})
  await listener({message:{...message,media:new Api.MessageMediaGeo({geo:new Api.GeoPointEmpty()})}})
  f.disableForward()
  await listener({message:{...message,media:venue}})
  assert.deepEqual(f.forwarded.map(m=>[m.type,m.threadId,m.conversationWxId,m.location.title]),
    [[5,77,'gh_news','地点'],[5,77,'gh_news','位置'],[5,77,'gh_news','位置']])
})

test('UserMTProto deletion skips unscoped IDs and scopes known events by event.chatId', async () => {
  const f = userFixture()
  f.client.listenMessage = noop
  await f.client.login({})
  const listener = f.handlers.find(h => h.event instanceof f.DeletedMessage).fn
  await listener({deletedIds: [20]})
  assert.equal(f.lookups.length, 0)
  await listener({chatId: {toString: () => String(chatId)}, deletedIds: [20, 21]})
  assert.deepEqual(f.lookups, [[chatId, 20], [chatId, 21]])
  assert.equal(f.forwarded.length, 2)
})

test('a failed file download reuses its own notice, button and stored Telegram receipt',async()=>{
  const f = fixture(),m = {...outbound(),content:'download failed',param:{telegramUploadNoticeMessageId:90,inline_keyboard:[{text:'重试下载',callback_data:'wmr:123'}]}}
  const edits = []
  f.client.client = {telegram:{editMessageText:async(...args)=>edits.push(args)}}
  assert.equal(await f.client.sendTextMsgSynchronously(m),true)
  assert.deepEqual(edits[0].slice(0,4),[chatId,90,undefined,'download failed'])
  assert.equal(edits[0][4].reply_markup.inline_keyboard[0][0].callback_data,'wmr:123')
  assert.equal(f.sent.filter(s=>s.method === 'text').length,0)
  assert.equal(f.saved.at(-1).tgBotMsgId,90)
})

test('routine WeChat to Telegram text delivery logs at debug, not info', async () => {
  const f = fixture(),info = [],debug = []
  f.client.logger.info = line=>info.push(line)
  f.client.logger.debug = line=>debug.push(line)
  assert.equal(await f.client.sendTextMsgSynchronously(outbound()),true)
  assert(!info.some(line=>/文本消息/.test(line)))
  assert(debug.some(line=>line.includes('开始发送文本消息')))
  assert(debug.some(line=>line.includes('文本消息发送成功')))
})

test('only the matching download button fetches once, updates status without blocking Telegraf, sends document, and removes placeholder',async()=>{
  const f = fixture();let calls = 0, releaseDownload
  f.messages.stored = {...outbound(),wxMsgId:'wx-1',source_text:'xml',source_type:'file',tgBotMsgId:900,type:0}
  f.client.buildWechatRetryMessage = ()=>({type:()=>'file',_xml:'<msg><appmsg><appattach><totallen>4</totallen></appattach></appmsg></msg>',toFileBox:async()=>{
    calls++
    await new Promise(resolve => {releaseDownload = resolve})
    return {name:'test.bin',toBuffer:async()=>Buffer.from('data')}
  }})
  f.client.wxTypeToTgFileType = ()=>'document'
  await f.action('wfd:wx-1',f.ctx(77,{message_id:20}));assert.equal(calls,0)
  // Triggering wfd: must return immediately (not await the slow download/upload inside Telegraf handler).
  await f.action('wfd:wx-1',f.ctx(77,{message_id:900,text:'我:\n[文件]\ntest.bin\n大小: 4 B'}),{wait:false})
  await flush()
  assert.equal(calls,1)
  // While downloading, a duplicate click is rejected without starting a second download.
  await f.action('wfd:wx-1',f.ctx(77,{message_id:900,text:'我:\n[文件]\ntest.bin\n大小: 4 B'}),{wait:false})
  assert.equal(calls,1)
  releaseDownload()
  await f.client.waitForPendingMediaDownloads()
  // Clicking again after completion does nothing because storedMessage.type is now 1.
  await f.action('wfd:wx-1',f.ctx(77,{message_id:900,text:'我:\n[文件]\ntest.bin\n大小: 4 B'}))
  assert.equal(calls,1)
  const textEdits = f.sent.filter(s=>s.method === 'editMessageText').map(s=>s.args[3])
  assert(textEdits.some(t=>t.includes('正在从微信下载')))
  const docSends = f.sent.filter(s=>s.method === 'sendDocument')
  assert.equal(docSends.length,1)
  assert.equal(docSends[0].args[1].filename,'test.bin')
  assert.equal(f.sent.filter(s=>s.method === 'editMessageMedia').length,0)
  assert.equal(f.sent.filter(s=>s.method === 'deleteMessage' && s.args[1] === 900).length,1)
})

test('wmr file retry keeps filename and size in status edits, sends document, and removes text placeholder', async () => {
  const f = fixture()
  const xml = '<msg><appmsg><type>6</type><title>Ovis-mac-arm64.dmg</title><appattach><totallen>1048576</totallen></appattach></appmsg></msg>'
  f.messages.stored = {...outbound(), wxMsgId: 'wx-2', source_text: xml, source_type: 'file', tgBotMsgId: 905, type: 0}
  f.client.buildWechatRetryMessage = () => ({type: () => 'file', _xml: xml, toFileBox: async () => ({name: 'Ovis-mac-arm64.dmg', toBuffer: async () => Buffer.from('data')})})
  f.client.wxTypeToTgFileType = () => 'document'
  await f.action('wmr:wx-2', f.ctx(77, {message_id: 905, text: '上传状态未知\nOvis-mac-arm64.dmg\n请先检查 Telegram 是否已收到'}))
  const textEdits = f.sent.filter(s => s.method === 'editMessageText').map(s => s.args[3])
  assert(textEdits.some(t => t.includes('Ovis-mac-arm64.dmg') && t.includes('正在从微信下载')))
  const docSend = f.sent.find(s => s.method === 'sendDocument')
  assert(docSend && docSend.args[1].filename === 'Ovis-mac-arm64.dmg')
  assert.equal(f.sent.filter(s => s.method === 'editMessageMedia').length, 0)
  assert.equal(f.sent.filter(s => s.method === 'deleteMessage' && s.args[1] === 905).length, 1)
})

test('chrfw merged chat history attachment shows download/upload progress bar, sends document, and deletes text progress placeholder', async () => {
  const f = fixture()
  f.messages.stored = {...outbound(), wxMsgId: 'wx-chrfw', source_text: '<msg/>', source_type: 'chat_histroy', tgBotMsgId: 910, type: 0}
  f.client.findChatHistoryAttachment = async () => ({
    id: 'att-1',
    type: 'file',
    title: 'report.pdf',
    fileName: 'report.pdf',
    payload: {dataLen: 1048576},
  })
  f.client.downloadChatHistoryAttachment = async (_att, _stored, onProgress) => {
    onProgress?.(524288, 1048576)
    onProgress?.(1048576, 1048576)
    return Buffer.from('pdf-bytes')
  }
  await f.action('chrfw:wx-chrfw:root:att-1', f.ctx(77, {message_id: 910}))
  const replies = f.sent.filter(s => s.method === 'reply').map(s => s.args[1])
  assert(replies.some(t => t.includes('report.pdf') && t.includes('正在从微信下载')))
  const docSend = f.sent.find(s => s.method === 'sendDocument')
  assert(docSend && docSend.args[1].filename === 'report.pdf')
  assert.equal(f.sent.filter(s => s.method === 'editMessageMedia').length, 0)
  assert.equal(f.sent.filter(s => s.method === 'deleteMessage' && s.args[1] === 900).length, 1)
})

test('chrfw large file (>50MB) uploads via MTProto sendFile and deletes text progress placeholder instead of text-only editMessage', async () => {
  const f = fixture()
  const largeSize = 60 * 1024 * 1024
  f.messages.stored = {...outbound(), wxMsgId: 'wx-chrfw-big', source_text: '<msg/>', source_type: 'chat_histroy', tgBotMsgId: 912, type: 0}
  f.client.findChatHistoryAttachment = async () => ({
    id: 'att-big',
    type: 'file',
    title: 'archive.dmg',
    fileName: 'archive.dmg',
    payload: {dataLen: largeSize},
  })
  let mtEditCalls = 0
  f.mt.client.session = {dcId: 5}
  f.mt.client.getSender = async () => ({send: async () => undefined})
  f.mt.client.editMessage = async () => { mtEditCalls++; return {id: 900} }
  f.client.uploadLargeFileWithPriority = async (_client, name, _src, progressCb) => {
    progressCb?.(0.5)
    progressCb?.(1)
    return {className: 'InputFileBig', name}
  }
  f.client.downloadChatHistoryAttachmentSource = async (_att, _stored, onProgress) => {
    onProgress?.(largeSize, largeSize)
    return {source: {filePath: '/tmp/synthetic-large.bin', size: largeSize}}
  }
  await f.action('chrfw:wx-chrfw-big:root:att-big', f.ctx(77, {message_id: 912}))
  assert.equal(mtEditCalls, 0, 'must never call MTProto editMessage on a text-only progress message')
  const mtFile = f.sent.find(s => s.method === 'mtFile')
  assert(mtFile, 'expected MTProto sendFile delivery')
  assert.equal(mtFile.args[1].file.name, 'archive.dmg')
  assert.equal(mtFile.args[1].replyTo, 912)
  assert.equal(mtFile.args[1].topMsgId, 77)
  assert.equal(f.sent.filter(s => s.method === 'deleteMessage' && s.args[1] === 900).length, 1)
})

test('nested chat history chrw expansion and chrfw callback resolve multi-level nestedId (1 -> 1.2) for both file and animated emoji sticker', async () => {
  const {Message: RealWxMessage} = require('wx2tg-puppet')
  const {getChatHistory: realGetChatHistory} = require('../dist/util/handleMsg')
  const f = fixture()
  // Minimal valid 2-frame animated GIF89a so prepareTelegramMedia preserves fileType='animation'
  const gifBytes = Buffer.from([
    0x47,0x49,0x46,0x38,0x39,0x61, 0x01,0x00,0x01,0x00, 0x80,0x00,0x00, 0xff,0xff,0xff, 0x00,0x00,0x00,
    0x21,0xf9,0x04,0x04,0x0a,0x00,0x00,0x00,
    0x2c,0x00,0x00,0x00,0x00,0x01,0x00,0x01,0x00,0x00, 0x02,0x02,0x44,0x01,0x00,
    0x21,0xf9,0x04,0x04,0x0a,0x00,0x00,0x00,
    0x2c,0x00,0x00,0x00,0x00,0x01,0x00,0x01,0x00,0x00, 0x02,0x02,0x4c,0x01,0x00,
    0x3b,
  ])
  const escapeXml = xml => xml.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
  const lvl2Xml = `<recordinfo><title>三层记录</title><datalist count="2"><dataitem datatype="8" dataid="f1"><sourcename>乙</sourcename><sourcetime>2026-12-06 10:02:00</sourcetime><datatitle>nested-installer.dmg</datatitle><cdndataurl>3057020100044b3049</cdndataurl><cdndatakey>00112233445566778899aabbccddeeff</cdndatakey><datasize>1048576</datasize><fullmd5>900150983cd24fb0d6963f7d28e17f72</fullmd5></dataitem><dataitem datatype="37" dataid="e2"><sourcename>甲</sourcename><sourcetime>2026-12-06 10:03:00</sourcetime><datadesc>[动画表情]</datadesc><emojiitem><md5>900150983cd24fb0d6963f7d28e17f72</md5><cdnurlstring>http://vweixinf.tc.qq.com/demo.gif</cdnurlstring><uiemoticontype>2</uiemoticontype></emojiitem></dataitem></datalist></recordinfo>`
  const lvl1Xml = `<recordinfo><title>二层记录</title><datalist count="2"><dataitem datatype="1"><sourcename>甲</sourcename><sourcetime>2026-12-06 10:00:00</sourcetime><datadesc>先看内层</datadesc></dataitem><dataitem datatype="17"><sourcename>乙</sourcename><sourcetime>2026-12-06 10:01:00</sourcetime><datatitle>三层记录</datatitle><recordxml>${escapeXml(lvl2Xml)}</recordxml></dataitem></datalist></recordinfo>`
  const rootRecordXml = `<recordinfo><title>顶层记录</title><datalist count="1"><dataitem datatype="17"><sourcename>甲</sourcename><sourcetime>2026-12-06 09:55:00</sourcetime><datatitle>二层记录</datatitle><recordxml>${lvl1Xml}</recordxml></dataitem></datalist></recordinfo>`
  const parsedHistory = await realGetChatHistory(
    RealWxMessage.getXmlToJson(rootRecordXml),
    {type: () => RealWxMessage.Type.ChatHistroy, text: () => rootRecordXml},
    RealWxMessage.Type,
    RealWxMessage.getXmlToJson,
  )
  Object.assign(f.history, parsedHistory)

  f.client.client = {telegram: f.ctx().telegram}
  f.messages.stored = {...outbound(), wxMsgId: 'wx-nested-1', source_text: '<msg/>', source_type: 'chat_histroy', tgBotMsgId: 915, type: 0}
  const seenTargets = []
  f.client.downloadChatHistoryAttachment = async (att, _stored, onProgress) => {
    seenTargets.push(`${att.type}:${att.fileName}`)
    onProgress?.(512, 1024)
    onProgress?.(1024, 1024)
    return att.type === 'emoji' ? gifBytes : Buffer.from('nested-dmg-bytes')
  }

  // 1. Expand level-2 nested record ("1.2") via chrw and verify nested rich card exposes nested file & emoji buttons
  await f.action('chrw:wx-nested-1:1.2', f.ctx(77, {message_id: 916}))
  const richExpand = f.sent.find(s => s.method === 'callApi' && s.args[0] === 'sendRichMessage')
  assert(richExpand, 'expected expanded nested chat history sendRichMessage call')
  const btnData = Array.from(richExpand.args[1].reply_markup.inline_keyboard.flat(), b => `${b.text}|${b.callback_data}`)
  assert.deepEqual(btnData, [
    '📥 下载文件 1|chrfw:wx-nested-1:1.2:1',
    '📥 下载表情 2|chrfw:wx-nested-1:1.2:2',
  ])

  // 2. Click download on level-2 nested file (nestedId = "1.2", attachmentId = "1")
  await f.action('chrfw:wx-nested-1:1.2:1', f.ctx(77, {message_id: 916}))
  // 3. Click download on level-2 nested emoji sticker (nestedId = "1.2", attachmentId = "2")
  await f.action('chrfw:wx-nested-1:1.2:2', f.ctx(77, {message_id: 916}))

  assert.deepEqual(seenTargets, [
    'file:nested-installer.dmg',
    'emoji:900150983cd24fb0d6963f7d28e17f72.gif',
  ])
  const docSend = f.sent.find(s => s.method === 'sendDocument')
  const animSend = f.sent.find(s => s.method === 'sendAnimation')
  assert(docSend && docSend.args[1].filename === 'nested-installer.dmg')
  assert(animSend, 'expected nested animated GIF sticker sent via sendAnimation')
  assert.equal(f.sent.filter(s => s.method === 'editMessageMedia').length, 0)
  assert.equal(f.sent.filter(s => s.method === 'deleteMessage' && s.args[1] === 900).length, 2)
  const progressReplies = f.sent.filter(s => s.method === 'reply' && typeof s.args[1] === 'string' && s.args[1].includes('正在从微信下载'))
  assert.equal(progressReplies.length, 2)
  assert(progressReplies.every(r => r.args[2]?.message_thread_id === 77 && r.args[2]?.reply_parameters?.message_id === 916))
})

test('wch callback updates photo preview card with progress bar and replaces it in place with playable video', async () => {
  const f = fixture()
  const xml = '<msg><appmsg><type>51</type><finderFeed><objectId>15061030384696432870</objectId><objectNonceId>nonce</objectNonceId><feedType>4</feedType><nickname>示例频道</nickname><desc>精彩内容</desc><mediaList><media><mediaType>4</mediaType><videoPlayDuration>27</videoPlayDuration></media></mediaList></finderFeed></appmsg></msg>'
  f.messages.stored = {...outbound(), wxMsgId: 'wx-ch-1', source_text: xml, source_type: 'video_account', tgBotMsgId: 920, type: 1}
  f.channelsDep.resolveWechatChannelsMessage = async (_xml, _wxid, _identity, opts) => {
    opts?.onProgress?.(512 * 1024, 1024 * 1024)
    opts?.onProgress?.(1024 * 1024, 1024 * 1024)
    return {
      kind: 'video',
      fileName: 'channels-15061030384696432870.mp4',
      file: Buffer.from('000000206674797069736f6d00000200', 'hex'),
      fileSize: 16,
      width: 720,
      height: 1280,
      duration: 27,
      thumbnail: Buffer.from([0xff, 0xd8, 0xff]),
      caption: '<b>示例频道</b> · <code>视频号</code>\n精彩内容',
    }
  }
  await f.action('wch:wx-ch-1', f.ctx(77, {message_id: 920, photo: [{file_id: 'p1'}]}))
  const captionEdits = f.sent.filter(s => s.method === 'editMessageCaption').map(s => s.args[3])
  assert(captionEdits.some(c => c.includes('正在获取视频号链接')))
  const mediaEdit = f.sent.find(s => s.method === 'editMessageMedia' || (s.method === 'callApi' && s.args[0] === 'editMessageMedia'))
  assert(mediaEdit, 'expected in-place editMessageMedia')
  const editMsgId = mediaEdit.method === 'callApi' ? mediaEdit.args[1].message_id : mediaEdit.args[1]
  const editMedia = mediaEdit.method === 'callApi' ? mediaEdit.args[1].media : mediaEdit.args[3]
  assert.equal(editMsgId, 920)
  assert.equal(editMedia.type, 'video')
  assert.equal(editMedia.supports_streaming, true)
  assert.equal(editMedia.width, 720)
  assert.equal(editMedia.height, 1280)
  assert.equal(editMedia.duration, 27)
  assert.equal(editMedia.media.filename, 'channels-15061030384696432870.mp4')
})

test('retry preserves stored destination after feature disable and forbidden send never retargets', async () => {
  const f = fixture()
  f.messages.stored = {...outbound(1), wxMsgId: 'wx-1', source_text: 'xml', source_type: 'file'}
  f.disable()
  f.client.buildWechatRetryMessage = () => ({type: () => 'file',_xml:'<msg><appmsg><type>6</type><appattach><totallen>4</totallen></appattach></appmsg></msg>', toFileBox: async () => ({name: 'retry', toBuffer: async () => Buffer.from('data')})})
  f.client.wxTypeToTgFileType = () => 'document'
  f.client.editWechatMediaRetryMessage = async () => undefined
  await f.action('wmr:wx-1', f.ctx())
  const docSent = f.sent.find(s => s.method === 'sendDocument')
  assert.equal(docSent.args[0], chatId)
  assert.equal(docSent.args[2].message_thread_id, 77)
  assert.equal(JSON.parse(docSent.args[2].reply_parameters).message_id, 20)
  const msg = outbound()
  await f.client.dealException({response: {error_code: 403}}, msg)
  assert.equal(msg.chatId, chatId)
  assert.equal(msg.threadId, 77)
  await f.client.sendTextMsgSynchronously(msg)
  assert.equal(f.sent.find(s => s.method === 'text').args[2].message_thread_id, 77)
})

test('Telegram /follow prompts for QR photo/link, intercepts next photo without forwarding to WeChat, and confirms follow', async () => {
  const f = fixture()
  const sentActions = []
  f.officialFollowDep.resolveOfficialAccountFromQr = async input => {
    assert(Buffer.isBuffer(input.imageBuffer) || input.qrUrl === 'http://weixin.qq.com/r/mp/Direct1')
    return {
      qrUrl: input.qrUrl || 'http://weixin.qq.com/r/mp/Demo1',
      fullUrl: `${input.qrUrl || 'http://weixin.qq.com/r/mp/Demo1'}@qr`,
      v1: 'v3_demo@stranger',
      v2: 'v4_demo@stranger',
      nickName: '示例公众号',
      signature: '测试简介',
      alias: 'demo_mp',
      verifyFlag: 8,
      brandFlag: 2,
      headImgUrl: '',
      appId: 'wx123',
    }
  }
  f.officialFollowDep.followOfficialAccount = async resolved => {
    sentActions.push(`follow:${resolved.v1}`)
    return {username: 'gh_demo12345678'}
  }

  // 1. Bare /follow prompts for QR image or link
  const promptCtx = f.ctx(77, {})
  promptCtx.payload = ''
  await f.commands.get('follow')(promptCtx)
  assert(f.sent.some(s => s.method === 'reply' && String(s.args[1]).includes('请直接发送公众号二维码图片或二维码链接')))

  // 2. Sending a plain photo next resolves QR and shows confirm button without forwarding to WeChat
  await f.photo(f.ctx(77, {photo: [{file_id: 'qr-photo-2'}]}))
  assert.equal(f.forwarded.length, 0, 'QR photo must not be forwarded to WeChat')

  const cardPayload = s => s.method === 'callApi' && (s.args[0] === 'sendRichMessage' || s.args[0] === 'sendMessage')
    ? {text: s.args[1]?.text || s.args[1]?.rich_message?.html || '', markup: s.args[1]?.reply_markup}
    : s.method === 'reply' ? {text: String(s.args[1] || ''), markup: s.args[2]?.reply_markup} : undefined
  const confirmCards = () => f.sent.map(cardPayload).filter(c => c && c.markup?.inline_keyboard)
  const confirmReply = confirmCards()[0]
  assert(confirmReply, 'expected confirmation card with inline keyboard')
  assert.match(confirmReply.text, /示例公众号/)
  const confirmBtn = confirmReply.markup.inline_keyboard[0][0]
  assert.match(confirmBtn.callback_data, /^wof:/)

  // 3. Clicking confirm button follows the official account
  await f.action(confirmBtn.callback_data, f.ctx(77, {message_id: 900}))
  assert.deepEqual(sentActions, ['follow:v3_demo@stranger'])
  const edited = f.sent.find(s =>
    (s.method === 'editMessageText' && (s.args[1] === 900 || String(s.args[1] || '').includes('已关注公众号'))) ||
    (s.method === 'callApi' && (s.args[0] === 'editRichMessage' || s.args[0] === 'editMessageText') && s.args[1]?.message_id === 900)
  )
  const editedText = !edited ? ''
    : edited.method === 'callApi' ? (edited.args[1]?.rich_message?.html || edited.args[1]?.text || '')
    : String(edited.args[3] ?? edited.args[1] ?? '')
  assert(edited && editedText.includes('已关注公众号') && editedText.includes('gh_demo12345678'))

  // 4. Direct /follow <url> parses immediately
  const directCtx = f.ctx(77, {})
  directCtx.payload = 'http://weixin.qq.com/r/mp/Direct1'
  await f.commands.get('follow')(directCtx)
  assert.equal(confirmCards().length, 2)
})

test('accepting a friend request sends a contact card with remark button, and clicking it sets remark without forwarding to WeChat', async () => {
  const f = fixture()
  let accepted = false
  const remarkCalls = []
  f.wxClient.getFriendShipByWxId = id => id === 'wxid_newfriend01'
    ? {
      formId: 'wxid_newfriend01',
      fromName: '测试新友',
      bigHeadImgUrl: 'https://wx.qlogo.cn/mmhead/demo/0',
      accept: async () => {accepted = true},
    }
    : undefined
  f.friendRemarkDep.fetchFriendCardProfile = async (wxId, fallback) => ({
    wxId,
    nickName: fallback.nickName || '测试新友',
    alias: 'new_friend_id',
    sex: 2,
    region: '上海',
    signature: '很高兴认识你',
    avatarBuffer: Buffer.from('fake-avatar-jpg'),
  })
  f.friendRemarkDep.setWechatFriendRemark = async (wxId, rawRemark) => {
    remarkCalls.push([wxId, rawRemark])
    return {wxId, remark: rawRemark === '-' ? '' : rawRemark}
  }
  f.contactsStore.set('wxid_newfriend01', {userName: 'wxid_newfriend01', nickName: '测试新友', remark: ''})

  // 1. Click accept on friend request -> sends photo contact card with ✏️ 修改备注 button
  await f.action('fr:wxid_newfriend01', f.ctx(undefined, {}, 555))
  assert.equal(accepted, true)
  const photoCard = f.sent.find(s => s.method === 'replyWithPhoto')
  assert(photoCard, 'expected contact card photo reply')
  assert(photoCard.args[2].caption.includes('测试新友'))
  assert(photoCard.args[2].caption.includes('new_friend_id'))
  const remarkBtn = photoCard.args[2].reply_markup.inline_keyboard[0][0]
  assert.equal(remarkBtn.text, '✏️ 修改备注')
  assert.equal(remarkBtn.callback_data, 'rmk:wxid_newfriend01')
  assert(f.sent.some(s => s.method === 'deleteMessage'))

  // 2. Click ✏️ 修改备注 button -> prompts user for new remark
  await f.action('rmk:wxid_newfriend01', f.ctx(undefined, {}, 555))
  assert(f.sent.some(s => s.method === 'reply' && String(s.args[1]).includes('设置的新备注')))

  // 3. User types remark in next text message -> updates WeChat remark, updates cache, does NOT forward to WeChat
  await f.text(f.ctx(undefined, {text: '产品同学'}, 555))
  assert.deepEqual(remarkCalls, [['wxid_newfriend01', '产品同学']])
  assert.equal(f.forwarded.length, 0, 'remark input must never be forwarded to WeChat')
  assert.equal(f.contactsStore.get('wxid_newfriend01').remark, '产品同学')
  assert(f.sent.some(s => s.method === 'reply' && String(s.args[1]).includes('好友备注已更新为') && String(s.args[1]).includes('产品同学')))
})

test('/remark command works in bound friend group, supports clearing with -, and rejects official account topics', async () => {
  const f = fixture()
  const remarkCalls = []
  f.friendRemarkDep.setWechatFriendRemark = async (wxId, rawRemark) => {
    remarkCalls.push([wxId, rawRemark])
    return {wxId, remark: rawRemark === '-' ? '' : rawRemark}
  }

  // Bound legacy friend chat (chatId != managed forum id -> resolves to wxid_legacy)
  const setCtx = f.ctx(undefined, {}, -200999)
  setCtx.payload = '核心客户'
  await f.commands.get('remark')(setCtx)
  assert.deepEqual(remarkCalls, [['wxid_legacy', '核心客户']])
  assert(f.sent.some(s => s.method === 'reply' && String(s.args[1]).includes('核心客户')))

  // Clear remark with -
  const clearCtx = f.ctx(undefined, {}, -200999)
  clearCtx.payload = '-'
  await f.commands.get('remark')(clearCtx)
  assert.deepEqual(remarkCalls[1], ['wxid_legacy', '-'])
  assert(f.sent.some(s => s.method === 'reply' && String(s.args[1]).includes('已清空好友备注')))

  // Official account topic (gh_news) must be rejected
  const oaCtx = f.ctx(77, {}, chatId)
  oaCtx.payload = '非法备注'
  await f.commands.get('remark')(oaCtx)
  assert.equal(remarkCalls.length, 2)
  assert(f.sent.some(s => s.method === 'reply' && String(s.args[1]).includes('仅支持修改普通微信好友的备注')))
})

test('WeChat group mentions support reply @, direct @name, ambiguity disambiguation, and /at interactive picker', async () => {
  const f = fixture()
  const roomChatId = -300888
  const roomWxId = '123456@chatroom'
  f.bind.resolveTelegram = async (id, thread) => id === roomChatId
    ? {chatId: roomChatId, wxId: roomWxId, type: 1, isReceive: true, isForwardOthers: true}
    : undefined
  f.groupMembers.push(
    {wxId: 'me', name: '我', nickname: '我', displayName: '我', hasAvatar: false},
    {wxId: 'wxid_ls', name: '李四', nickname: '李四', displayName: '李四', hasAvatar: false},
    {wxId: 'wxid_z1', name: '张伟', nickname: '研发张伟', displayName: '张伟', hasAvatar: false},
    {wxId: 'wxid_z2', name: '张伟', nickname: '产品张伟', displayName: '张伟', hasAvatar: false},
  )

  // 1. Reply + "@ 收到" pings replied WeChat member without quote XML
  f.messages.stored = {chatId: roomChatId, wxSenderId: 'wxid_ls', sender: '<b>李四</b>'}
  await f.text(f.ctx(0, {message_id: 301, text: '@ 收到，马上看', reply_to_message: {message_id: 100}}, roomChatId))
  assert.equal(f.forwarded.length, 1)
  assert.equal(f.forwarded[0].content, '@李四\u2005收到，马上看')
  assert.equal(f.forwarded[0].param.at, 'wxid_ls')
  assert.equal(f.forwarded[0].param.mentionReactionMessageId, 301)

  // 2. Ordinary reply without leading "@" keeps quote behavior
  await f.text(f.ctx(0, {message_id: 302, text: '普通引用回复', reply_to_message: {message_id: 100}}, roomChatId))
  assert.equal(f.forwarded.length, 2)
  assert.equal(f.forwarded[1].param.at, undefined)
  assert.equal(f.forwarded[1].param.replyMessageId, 100)

  // 3. Direct "@李四 下午开会" resolves and sends real At immediately
  await f.text(f.ctx(0, {message_id: 303, text: '@李四 下午开会'}, roomChatId))
  assert.equal(f.forwarded.length, 3)
  assert.equal(f.forwarded[2].content, '@李四\u2005下午开会')
  assert.equal(f.forwarded[2].param.at, 'wxid_ls')
  assert.equal(f.forwarded[2].param.mentionReactionMessageId, 303)

  // 4. Ambiguous "@张伟 帮忙看下" pauses and shows candidate buttons, then clicking picks exact wxid
  await f.text(f.ctx(0, {message_id: 304, text: '@张伟 帮忙看下'}, roomChatId))
  assert.equal(f.forwarded.length, 3, 'ambiguous mention must wait for user choice')
  const disambigReply = f.sent.map(s => s.method === 'callApi' && (s.args[0] === 'sendRichMessage' || s.args[0] === 'sendMessage')
    ? {text: s.args[1]?.text || s.args[1]?.rich_message?.html || '', markup: s.args[1]?.reply_markup}
    : s.method === 'reply' ? {text: String(s.args[1] || ''), markup: s.args[2]?.reply_markup} : undefined)
    .find(c => c && c.text.includes('找到多位匹配'))
  assert(disambigReply, 'expected disambiguation card')
  const secondCandidateBtn = disambigReply.markup.inline_keyboard[0][1]
  assert.match(secondCandidateBtn.callback_data, /^atd:/)
  assert(secondCandidateBtn.text.includes('产品张伟'))
  await f.action(secondCandidateBtn.callback_data, f.ctx(0, {message_id: 900}, roomChatId))
  assert.equal(f.forwarded.length, 4)
  assert.equal(f.forwarded[3].content, '@张伟\u2005帮忙看下')
  assert.equal(f.forwarded[3].param.at, 'wxid_z2')
  assert.equal(f.forwarded[3].param.mentionReactionMessageId, 304)

  // 5. /at interactive picker: multi-select 2 members -> confirm -> next text intercepted and sent with At
  const atCmdCtx = f.ctx(0, {message_id: 305}, roomChatId)
  atCmdCtx.payload = ''
  await f.commands.get('at')(atCmdCtx)
  const pickerReply = f.sent.map(s => s.method === 'callApi' && (s.args[0] === 'sendRichMessage' || s.args[0] === 'sendMessage')
    ? {text: s.args[1]?.text || s.args[1]?.rich_message?.html || '', markup: s.args[1]?.reply_markup}
    : s.method === 'reply' ? {text: String(s.args[1] || ''), markup: s.args[2]?.reply_markup} : undefined)
    .find(c => c && c.text.includes('选择要 @ 的群成员'))
  assert(pickerReply, 'expected /at picker panel')
  const kb = pickerReply.markup.inline_keyboard
  assert.equal(kb[0][0].text, '@所有人')
  assert.equal(kb[0][0].style, undefined)
  assert.equal(kb[kb.length - 1][0].text, '下一步')
  assert.equal(kb[kb.length - 1][0].style, undefined)
  const memberBtn0 = kb[1][0].callback_data // wxid_ls
  const memberBtn1 = kb[1][1].callback_data // wxid_z1
  const confirmBtn = kb[kb.length - 1][0].callback_data
  await f.action(memberBtn0, f.ctx(0, {message_id: 900}, roomChatId))
  await f.action(memberBtn1, f.ctx(0, {message_id: 900}, roomChatId))
  await f.action(confirmBtn, f.ctx(0, {message_id: 900}, roomChatId))
  // Confirm step must render a direct inline ❌ 取消 button underneath
  const confirmEdit = f.sent.filter(s => s.method === 'callApi' && (s.args[0] === 'editMessageText' || s.args[0] === 'editEphemeralMessageText')).at(-1)
  assert(confirmEdit && confirmEdit.args[1]?.reply_markup?.inline_keyboard?.[0]?.[0]?.text === '❌ 取消', 'expected inline cancel button after confirm')
  await f.text(f.ctx(0, {message_id: 306, text: '请大家看一下文档'}, roomChatId))
  assert.equal(f.forwarded.length, 5)
  assert.equal(f.forwarded[4].content, '@李四\u2005@张伟\u2005请大家看一下文档')
  assert.equal(f.forwarded[4].param.at, 'wxid_ls,wxid_z1')
  assert.equal(f.forwarded[4].param.mentionReactionMessageId, 306)
})