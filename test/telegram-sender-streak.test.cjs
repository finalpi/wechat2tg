/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const vm = require('node:vm')
const {
  TelegramSenderStreak,
  isCollapseConsecutiveSenderEnabled,
  setCollapseConsecutiveSenderEnabled,
} = require('../dist/util/TelegramSenderStreak')
const {FormatUtils} = require('../dist/util/FormatUtils')

test('TelegramSenderStreak collapses consecutive messages from the same sender and re-shows on change, reply, reset, timeout, day change, or toggle', () => {
  let now = new Date(2026, 11, 10, 10, 28, 0).getTime()
  const streak = new TelegramSenderStreak({windowMs: 5 * 60 * 1000, now: () => now})
  const senderA = '<a href="https://wx.invalid">新加坡</a>'
  const senderB = '<a href="https://wx.invalid">反贼王</a>'

  try {
    setCollapseConsecutiveSenderEnabled(true)
    assert.equal(isCollapseConsecutiveSenderEnabled(), true)

    // 1st message from A -> show name
    assert.equal(streak.shouldCollapse({chatId: -100, senderId: 'wx_a', senderHeader: senderA}), false)
    streak.record({chatId: -100, senderId: 'wx_a', senderHeader: senderA})

    // 2nd & 3rd consecutive messages from A within 5 min -> collapse
    now += 30_000
    assert.equal(streak.shouldCollapse({chatId: -100, senderId: 'wx_a', senderHeader: senderA}), true)
    streak.record({chatId: -100, senderId: 'wx_a', senderHeader: senderA})

    now += 30_000
    assert.equal(streak.shouldCollapse({chatId: -100, senderId: 'wx_a', senderHeader: senderA}), true)

    // Different topic in same forum is isolated -> must show name
    assert.equal(streak.shouldCollapse({chatId: -100, threadId: 77, senderId: 'wx_a', senderHeader: senderA}), false)

    // Reply message -> must show name even for same sender
    assert.equal(streak.shouldCollapse({chatId: -100, senderId: 'wx_a', senderHeader: senderA, isReply: true}), false)

    // Different sender B -> must show name
    assert.equal(streak.shouldCollapse({chatId: -100, senderId: 'wx_b', senderHeader: senderB}), false)
    streak.record({chatId: -100, senderId: 'wx_b', senderHeader: senderB})

    // Next message from B collapses; switching back to A shows name again
    now += 10_000
    assert.equal(streak.shouldCollapse({chatId: -100, senderId: 'wx_b', senderHeader: senderB}), true)
    assert.equal(streak.shouldCollapse({chatId: -100, senderId: 'wx_a', senderHeader: senderA}), false)

    // Incoming Telegram user message resets streak -> next B shows name again
    streak.reset(-100)
    assert.equal(streak.shouldCollapse({chatId: -100, senderId: 'wx_b', senderHeader: senderB}), false)
    streak.record({chatId: -100, senderId: 'wx_b', senderHeader: senderB})

    // Nickname/header change for same senderId -> re-shows updated name
    assert.equal(streak.shouldCollapse({chatId: -100, senderId: 'wx_b', senderHeader: '<a href="https://wx.invalid">反贼王新名</a>'}), false)

    // After 5-minute window expires -> re-shows name
    now += 5 * 60 * 1000 + 1
    assert.equal(streak.shouldCollapse({chatId: -100, senderId: 'wx_b', senderHeader: senderB}), false)
    streak.record({chatId: -100, senderId: 'wx_b', senderHeader: senderB})

    // Across calendar midnight even within 5 minutes -> re-shows name
    now = new Date(2026, 11, 10, 23, 59, 30).getTime()
    streak.record({chatId: -100, senderId: 'wx_b', senderHeader: senderB})
    now = new Date(2026, 11, 11, 0, 0, 15).getTime()
    assert.equal(streak.shouldCollapse({chatId: -100, senderId: 'wx_b', senderHeader: senderB}), false)

    // Runtime toggle off immediately disables collapsing
    streak.record({chatId: -100, senderId: 'wx_b', senderHeader: senderB})
    assert.equal(streak.shouldCollapse({chatId: -100, senderId: 'wx_b', senderHeader: senderB}), true)
    setCollapseConsecutiveSenderEnabled(false)
    assert.equal(streak.shouldCollapse({chatId: -100, senderId: 'wx_b', senderHeader: senderB}), false)
  } finally {
    setCollapseConsecutiveSenderEnabled(true)
  }
})

test('TelegramBotClient hides repeated sender names on consecutive messages while preserving full sender in DB', async () => {
  const sentTexts = []
  const sentFiles = []
  const savedEntities = []
  const noop = () => undefined
  const deps = {
    telegraf: {Markup: {button: {callback: (t, d) => ({text: t, callback_data: d})}}},
    'telegraf/filters': {message: name => name},
    '../base/BaseClient': {AbstractClient: class {static getSpyClient() {return {hasLogin: false}}}},
    '../util/TelegramTopicUtils': require('../dist/util/TelegramTopicUtils'),
    '../util/TelegramTextUtils': require('../dist/util/TelegramTextUtils'),
    '../util/FormatUtils': {FormatUtils},
    '../util/WechatCustomEmoji': {splitTelegramHtml: html => [html]},
    '../util/TelegramPresentation': {renderTelegramHtml: html => html, telegramDisplay: {allows: () => false}},
    '../util/MessageTemplates': require('../dist/util/MessageTemplates'),
    '../util/BotUiEmoji': require('../dist/util/BotUiEmoji'),
    '../util/TelegramSenderStreak': require('../dist/util/TelegramSenderStreak'),
    '../util/SafeError': require('../dist/util/SafeError'),
    '../config': {config: {MESSAGE_DISPLAY: '#[identity]#[br]#[body]', WECHAT_CUSTOM_EMOJI_ENABLED: false}},
    '../entity/Message': {Message: class {}},
    entities: require('entities'),
  }
  const exports = {}
  vm.runInNewContext(
    fs.readFileSync(path.join(__dirname, '../dist/client/TelegramBotClient.js'), 'utf8'),
    {exports, process: {env: {WEBUI_ENABLED: 'false'}}, Buffer, setTimeout, clearTimeout, console, require: name => deps[name] || {}},
    {filename: 'TelegramBotClient.js'},
  )
  const {TelegramBotClient} = exports
  const client = Object.create(TelegramBotClient.prototype)
  Object.assign(client, {
    logger: {debug: noop, info: noop, warn: noop, error: noop},
    bindGroupService: {isManagedForum: async () => false},
    configurationService: {getConfig: async () => ({autoTranscript: false})},
    messageService: {createOrUpdate: async entity => {savedEntities.push({...entity}); return entity}},
    messageBufferService: {textProgress: async () => undefined},
    sendTelegramRequest: async (_chatId, fn) => fn(),
    messageSender: {
      sendText: async (_chatId, text) => {sentTexts.push(text); return {message_id: sentTexts.length}},
      sendFile: async (_chatId, file) => {sentFiles.push(file.caption); return {message_id: 100 + sentFiles.length}},
    },
  })

  const senderA = '<a href="https://wx.invalid">新加坡</a>'
  const senderB = '<a href="https://wx.invalid">反贼王</a>'
  const makeMsg = (id, senderId, sender, content, extra = {}) => ({
    id, chatId: -100123, wxId: 'room@chatroom', conversationWxId: 'room@chatroom',
    senderId, sender, memberName: 'name', content, type: 0, ...extra,
  })

  try {
    setCollapseConsecutiveSenderEnabled(true)
    // A sends 3 consecutive texts: only 1st shows sender name
    await client.sendTextMsgSynchronously(makeMsg('1', 'wx_a', senderA, 'test'))
    await client.sendTextMsgSynchronously(makeMsg('2', 'wx_a', senderA, '1'))
    await client.sendTextMsgSynchronously(makeMsg('3', 'wx_a', senderA, '2'))
    // A sends a photo right after: caption also hides repeated sender
    await client.sendFileMessage(
      makeMsg('4', 'wx_a', senderA, '', {type: 1, file: {fileName: 'a.jpg', file: Buffer.from('img'), sendType: 'photo'}}),
      {wxMsgId: '4', sender: senderA},
    )
    // B speaks: sender name reappears
    await client.sendTextMsgSynchronously(makeMsg('5', 'wx_b', senderB, 'hi'))
    // B sends a second message: collapses
    await client.sendTextMsgSynchronously(makeMsg('6', 'wx_b', senderB, 'again'))
    // Owner speaks in Telegram (resets streak) -> next B message shows name again
    client.resetSenderStreak(-100123)
    await client.sendTextMsgSynchronously(makeMsg('7', 'wx_b', senderB, 'after owner'))

    assert.deepEqual(sentTexts, [
      `${senderA}\ntest`,
      '1',
      '2',
      `${senderB}\nhi`,
      'again',
      `${senderB}\nafter owner`,
    ])
    assert.deepEqual(sentFiles, [''])
    // DB entities always keep full sender metadata (never blanked)
    assert.equal(savedEntities.find(e => e.wxMsgId === '2').sender, senderA)
    assert.equal(savedEntities.find(e => e.wxMsgId === '6').sender, senderB)

    // Interruption arriving WHILE message is waiting for rate-limit slot must re-show sender name
    sentTexts.length = 0
    await client.sendTextMsgSynchronously(makeMsg('8', 'wx_a', senderA, 'first'))
    client.sendTelegramRequest = async (_chatId, fn) => {
      // Simulate owner speaking in Telegram while message #9 waits for send slot
      client.resetSenderStreak(-100123)
      return fn()
    }
    await client.sendTextMsgSynchronously(makeMsg('9', 'wx_a', senderA, 'after mid-wait reply'))
    assert.deepEqual(sentTexts, [
      `${senderA}\nfirst`,
      `${senderA}\nafter mid-wait reply`,
    ])

    // Issue #95: 1-on-1 private chat with default empty CONTACT_MESSAGE_GROUP keeps fallback self tag
    // on every self message so switching from self (A1..A3) to peer (B1..B3) remains unambiguous.
    const {
      MESSAGE_TEMPLATE_DEFAULTS,
      formatMessageIdentity,
      isFallbackSelfIdentity,
    } = require('../dist/util/MessageTemplates')
    const runPrivateSequence = async (templateValues, chatId) => {
      sentTexts.length = 0
      client.sendTelegramRequest = async (_chatId, fn) => fn()
      const seq = [
        {id: 'p1', senderId: 'wx_me', name: '我', self: true, text: 'A1'},
        {id: 'p2', senderId: 'wx_me', name: '我', self: true, text: 'A2'},
        {id: 'p3', senderId: 'wx_me', name: '我', self: true, text: 'A3'},
        {id: 'p4', senderId: 'wx_peer', name: '对方', self: false, text: 'B1'},
        {id: 'p5', senderId: 'wx_peer', name: '对方', self: false, text: 'B2'},
        {id: 'p6', senderId: 'wx_peer', name: '对方', self: false, text: 'B3'},
        {id: 'p7', senderId: 'wx_me', name: '我', self: true, text: 'A4'},
      ]
      for (const item of seq) {
        const identity = {kind: 'contact', name: item.name, self: item.self}
        const msg = {
          ...makeMsg(item.id, item.senderId, formatMessageIdentity(templateValues, identity), item.text),
          chatId,
          preserveSenderHeader: isFallbackSelfIdentity(templateValues, identity),
        }
        await client.sendTextMsgSynchronously(msg)
      }
      return [...sentTexts]
    }

    const selfTag = '<a href="https://wx.invalid">我</a>'
    const peerTag = '<a href="https://wx.invalid">对方</a>'
    const defaultPrivate = await runPrivateSequence(MESSAGE_TEMPLATE_DEFAULTS, -100951)
    assert.deepEqual(defaultPrivate, [
      `${selfTag}\nA1`,
      `${selfTag}\nA2`,
      `${selfTag}\nA3`,
      'B1',
      'B2',
      'B3',
      `${selfTag}\nA4`,
    ])

    // Explicit non-empty CONTACT_MESSAGE_GROUP still collapses both sides and shows peer name on switch.
    const customPrivate = await runPrivateSequence(
      {...MESSAGE_TEMPLATE_DEFAULTS, CONTACT_MESSAGE_GROUP: '<a href="https://wx.invalid">#[name]</a>'},
      -100952,
    )
    assert.deepEqual(customPrivate, [
      `${selfTag}\nA1`,
      'A2',
      'A3',
      `${peerTag}\nB1`,
      'B2',
      'B3',
      `${selfTag}\nA4`,
    ])
  } finally {
    setCollapseConsecutiveSenderEnabled(true)
  }
})
