/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')

const {safeErrorDetails} = require('../dist/util/SafeError')
const {ChatForumService, isDeletedForumError} = require('../dist/service/ChatForumService')

test('safeErrorDetails extracts Telegram Bot API error_code/description and GramJS RPC codes while redacting secrets', () => {
  const tgErr = Object.assign(new Error('400: Bad Request: chat not found'), {
    name: 'TelegramError',
    response: {
      ok: false,
      error_code: 400,
      description: 'Bad Request: chat not found https://api.telegram.org/bot123456:SECRET_TOKEN_ABCDEF1234567890/sendMessage',
    },
  })
  const details = safeErrorDetails(tgErr)
  assert.equal(details.name, 'TelegramError')
  assert.equal(details.code, '400')
  assert.match(details.reason, /Bad Request: chat not found/)
  assert.doesNotMatch(details.reason, /SECRET_TOKEN/)
  assert.doesNotMatch(details.reason, /https:\/\//)

  const rpcErr = Object.assign(new Error('CHANNEL_INVALID'), {
    errorMessage: 'CHANNEL_INVALID',
  })
  const rpcDetails = safeErrorDetails(rpcErr)
  assert.equal(rpcDetails.name, 'RPCError')
  assert.equal(rpcDetails.code, 'CHANNEL_INVALID')
  assert.equal(rpcDetails.reason, 'Telegram RPC: CHANNEL_INVALID')
})

test('isDeletedForumError distinguishes deleted forum supergroups from deleted single topics', () => {
  assert.equal(isDeletedForumError({response: {error_code: 400, description: 'Bad Request: chat not found'}}), true)
  assert.equal(isDeletedForumError({response: {error_code: 403, description: 'Forbidden: bot was kicked from the supergroup chat'}}), true)
  assert.equal(isDeletedForumError({errorMessage: 'CHANNEL_INVALID'}), true)
  assert.equal(isDeletedForumError({response: {error_code: 400, description: 'Bad Request: message thread not found'}}), false)
  assert.equal(isDeletedForumError({response: {error_code: 400, description: 'Bad Request: TOPIC_CLOSED'}}), false)
  assert.equal(isDeletedForumError({response: {error_code: 429, description: 'Too Many Requests: retry after 12'}}), false)
})

test('ChatForumService.recoverDeletedForum purges dead forum/topics and provisions a single fresh forum under concurrency', async () => {
  const forums = new Map([
    ['room', {category: 'room', chatId: -100111, title: 'WeChat Groups', creationStatus: 'ready'}],
  ])
  const topics = new Map([
    ['100@chatroom', {wxId: '100@chatroom', category: 'room', chatId: -100111, threadId: 3, name: '旧群A', status: 'ready', type: 1, isReceive: true, isForwardOthers: false}],
    ['200@chatroom', {wxId: '200@chatroom', category: 'room', chatId: -100111, threadId: 5, name: '旧群B', status: 'ready', type: 1, isReceive: true, isForwardOthers: false}],
  ])

  let createForumCalls = 0
  const storage = {
    getForum: async cat => forums.get(cat),
    listForums: async () => [...forums.values()],
    insertForum: async f => {if (forums.has(f.category)) return false; forums.set(f.category, {...f}); return true},
    saveForum: async f => {forums.set(f.category, {...f})},
    deleteForumByChatId: async cid => {for (const [k, v] of forums) if (v.chatId === cid) forums.delete(k)},
    getTopic: async wxId => topics.get(wxId),
    getTopicByThread: async (cid, tid) => [...topics.values()].find(t => t.chatId === cid && t.threadId === tid),
    listTopics: async () => [...topics.values()],
    insertTopic: async t => {topics.set(t.wxId, {...t})},
    finishTopic: async (wxId, threadId) => {const t = topics.get(wxId); if (t) {t.threadId = threadId; t.status = 'ready'}},
    updateTopicByWxId: async () => undefined,
    updateTopicByThread: async () => undefined,
    deleteTopicByThread: async (cid, tid) => {for (const [k, v] of topics) if (v.chatId === cid && v.threadId === tid) topics.delete(k)},
    deleteTopicByWxId: async wxId => {topics.delete(wxId)},
    deleteTopicsByChatId: async cid => {for (const [k, v] of topics) if (v.chatId === cid) topics.delete(k)},
  }
  const telegram = {
    checkReady: async () => undefined,
    createForum: async () => {createForumCalls++; return -100999},
    ensureForumReady: async () => undefined,
    createTopic: async (cid) => {
      if (cid === -100111) throw Object.assign(new Error('chat not found'), {response: {error_code: 400, description: 'Bad Request: chat not found'}})
      return 12
    },
    editTopicTitle: async () => true,
    deleteOrCloseTopic: async () => true,
    reopenTopic: async () => true,
    archiveChat: async () => true,
  }

  const service = new ChatForumService(storage, telegram, async () => 'categorized')

  // Concurrent recovery calls coalesce to a single forum creation
  const [r1, r2] = await Promise.all([
    service.recoverDeletedForum(-100111),
    service.recoverDeletedForum(-100111),
  ])
  assert.deepEqual(r1, {category: 'room', newChatId: -100999})
  assert.deepEqual(r2, {category: 'room', newChatId: -100999})
  assert.equal(createForumCalls, 1)
  assert.equal(topics.size, 0)
  assert.equal(forums.get('room').chatId, -100999)

  // New topic gets provisioned cleanly on the fresh forum
  const dest = await service.forWechat('100@chatroom', '测试群', {type: 1})
  assert.equal(dest.chatId, -100999)
  assert.equal(dest.threadId, 12)
})
