/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const vm = require('node:vm')
const {config} = require('../dist/config')
const {TelegramSenderStreak} = require('../dist/util/TelegramSenderStreak')

function loadTelegramBotClientForTest(overrides = {}) {
  const noop = () => undefined
  const deps = {
    telegraf: {Markup: {button: {callback: (t, d) => ({text: t, callback_data: d})}}},
    'telegraf/filters': {message: name => name},
    '../base/BaseClient': {
      AbstractClient: class {
        static getSpyClient(id) {
          return overrides.spyClients?.[id] || {hasLogin: false}
        }
      },
    },
    '../util/TelegramTopicUtils': require('../dist/util/TelegramTopicUtils'),
    '../util/TelegramTextUtils': require('../dist/util/TelegramTextUtils'),
    '../util/TelegramSenderStreak': require('../dist/util/TelegramSenderStreak'),
    '../util/FormatUtils': require('../dist/util/FormatUtils'),
    '../util/WechatCustomEmoji': {renderWechatCustomEmojiHtml: html => html},
    '../util/TelegramHtml': {splitTelegramHtml: html => [html]},
    '../util/TelegramLinkPreview': {linkPreviewOptionsForHtml: () => undefined},
    '../config': {config},
    '../webui/telegram-recall': {annotateTelegramRecall: overrides.annotateTelegramRecall || (async () => undefined)},
    '../webui/message-store': {WebMessageStore: {getInstance: () => ({})}},
    ...overrides.deps,
  }
  const mod = {exports: {}}
  const file = path.join(__dirname, '../dist/client/TelegramBotClient.js')
  const code = fs.readFileSync(file, 'utf8')
  const localRequire = id => (Object.prototype.hasOwnProperty.call(deps, id) ? deps[id] : new Proxy(noop, {
    get: (_t, prop) => (prop === 'getInstance' ? () => ({}) : noop),
  }))
  vm.runInNewContext(`(function(exports, require, module, __filename, __dirname) {\n${code}\n})`, {
    console, Buffer, setTimeout, clearTimeout, setInterval, clearInterval, process, URL, URLSearchParams,
  })(mod.exports, localRequire, mod, file, path.dirname(file))
  return mod.exports.TelegramBotClient
}

test('resolveTelegramForwardSender preserves {me} for owner and resolves display name for non-owners', () => {
  const TelegramBotClient = loadTelegramBotClientForTest()
  const client = Object.create(TelegramBotClient.prototype)
  client.chatId = 1001

  assert.equal(client.resolveTelegramForwardSender({from: {id: 1001, first_name: 'Owner', last_name: 'Name'}}), '{me}')
  assert.equal(client.resolveTelegramForwardSender({from: {id: 2002, first_name: 'Alice', last_name: 'Wu'}}), 'Alice Wu')
  assert.equal(client.resolveTelegramForwardSender({from: {id: 2003, username: 'bob_tg'}}), 'bob_tg')
  assert.equal(client.resolveTelegramForwardSender({from: undefined}), '{me}')
})

test('sendRevokeMessage respects TELEGRAM_RECALL_ACTION=delete via sendTelegramRequest, ignores not-found, and resets streak', async () => {
  const deleted = []
  const annotated = []
  const warnings = []
  const prevAction = config.TELEGRAM_RECALL_ACTION
  const TelegramBotClient = loadTelegramBotClientForTest({
    spyClients: {
      botClient: {
        client: {
          telegram: {
            deleteMessage: async (chatId, msgId) => {
              if (msgId === 404) {
                const err = new Error('Bad Request: message to delete not found')
                err.response = {error_code: 400, description: 'Bad Request: message to delete not found'}
                throw err
              }
              if (msgId === 403) {
                const err = new Error("Bad Request: message can't be deleted")
                err.response = {error_code: 400, description: "Bad Request: message can't be deleted"}
                throw err
              }
              deleted.push([chatId, msgId])
            },
          },
        },
      },
    },
    annotateTelegramRecall: async (...args) => {
      annotated.push(args)
    },
  })

  try {
    config.TELEGRAM_RECALL_ACTION = 'delete'
    const client = Object.create(TelegramBotClient.prototype)
    client.senderStreak = new TelegramSenderStreak()
    client.logger = {warn: (...args) => warnings.push(args), error: () => undefined}
    let queuedCalls = 0
    client.sendTelegramRequest = async (_chatId, fn) => {
      queuedCalls++
      return fn()
    }
    const storedByWx = {
      wx1: {chatId: -100, threadId: 7, tgBotMsgId: 88},
      wx2: {chatId: -100, threadId: 7, tgBotMsgId: 404},
      wx3: {chatId: -100, threadId: 7, tgBotMsgId: 403},
    }
    client.messageService = {getByWxMsgId: async id => storedByWx[id]}

    client.senderStreak.record({chatId: -100, threadId: 7, senderId: 'wx_a', senderHeader: 'Alice'})
    assert.equal(client.senderStreak.shouldCollapse({chatId: -100, threadId: 7, senderId: 'wx_a', senderHeader: 'Alice'}), true)

    assert.equal(await client.sendRevokeMessage({wxId: 'wx_room', chatId: -100, revokeMsgId: 'wx1', content: '撤回'}), true)
    assert.deepEqual(deleted, [[-100, 88]])
    assert.equal(queuedCalls, 1)
    assert.equal(annotated.length, 0)
    assert.equal(warnings.length, 0)
    // Streak must be reset after deletion so subsequent messages re-show sender header
    assert.equal(client.senderStreak.shouldCollapse({chatId: -100, threadId: 7, senderId: 'wx_a', senderHeader: 'Alice'}), false)

    // Already-deleted message stays silent
    assert.equal(await client.sendRevokeMessage({wxId: 'wx_room', chatId: -100, revokeMsgId: 'wx2', content: '撤回'}), true)
    assert.equal(warnings.length, 0)

    // Non-idempotent delete failure logs warning instead of silently vanishing
    assert.equal(await client.sendRevokeMessage({wxId: 'wx_room', chatId: -100, revokeMsgId: 'wx3', content: '撤回'}), true)
    assert.equal(warnings.length, 1)

    // Default notice mode still calls annotateTelegramRecall
    config.TELEGRAM_RECALL_ACTION = 'notice'
    assert.equal(await client.sendRevokeMessage({wxId: 'wx_room', chatId: -100, revokeMsgId: 'wx1', content: '撤回'}), true)
    assert.equal(annotated.length, 1)
  } finally {
    config.TELEGRAM_RECALL_ACTION = prevAction
  }
})
