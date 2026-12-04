/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const {
  formatProgressBar,
  buildTransferProgressText,
  TransferProgressTracker,
} = require('../dist/util/TransferProgress')

test('formatProgressBar and buildTransferProgressText format clean bars', () => {
  assert.equal(formatProgressBar(0), '[░░░░░░░░░░] 0%')
  assert.equal(formatProgressBar(50), '[█████░░░░░] 50%')
  assert.equal(formatProgressBar(100), '[██████████] 100%')
  assert.equal(formatProgressBar(-5), '[░░░░░░░░░░] 0%')
  assert.equal(formatProgressBar(150), '[██████████] 100%')

  const text = buildTransferProgressText({
    stageLabel: '正在从 Telegram 下载…',
    percent: 40,
    transferredBytes: 40 * 1024 * 1024,
    totalBytes: 100 * 1024 * 1024,
    fileName: 'demo.apk',
  })
  assert.match(text, /⏳ 正在从 Telegram 下载…/)
  assert.match(text, /\[████░░░░░░\] 40% \(40\.0 MB \/ 100 MB\)/)
  assert.match(text, /demo\.apk$/)
})

test('TransferProgressTracker sends zero messages for fast transfers (< initialDelayMs)', async () => {
  let clock = 1000
  const events = []
  const tracker = new TransferProgressTracker({
    chatId: 12345,
    now: () => clock,
    sendMessage: async text => { events.push(['send', text]); return 99 },
    editMessage: async (id, text) => { events.push(['edit', id, text]) },
    deleteMessage: async id => { events.push(['delete', id]) },
  })

  clock += 500
  tracker.update('dl', 50, '50%')
  clock += 500
  tracker.update('dl', 90, '90%')
  const deleted = await tracker.finishSuccess()
  assert.equal(deleted, true)
  assert.deepEqual(events, [])
})

test('TransferProgressTracker throttles edits in private/group chats, backs off on 429, and auto-deletes on success', async () => {
  let clock = 0
  const events = []
  let failOnceWith429 = true

  const tracker = new TransferProgressTracker({
    chatId: -100123456, // group -> 6000ms minIntervalMs
    now: () => clock,
    sendMessage: async text => { events.push(['send', text]); return 777 },
    editMessage: async (id, text) => {
      events.push(['edit', id, text])
      if (failOnceWith429) {
        failOnceWith429 = false
        throw Object.assign(new Error('429 Too Many Requests: retry after 10'), {parameters: {retry_after: 10}})
      }
    },
    deleteMessage: async id => { events.push(['delete', id]) },
  })

  // Before 1500ms -> ignored
  clock = 1000
  tracker.update('dl', 10, 'dl 10%')
  assert.equal(events.length, 0)

  // At 2000ms -> initial send
  clock = 2000
  tracker.update('dl', 20, 'dl 20%')
  await new Promise(r => setImmediate(r))
  assert.equal(events.length, 1)
  assert.equal(events[0][0], 'send')
  assert.equal(tracker.getMessageId(), 777)

  // Too soon (4s < 6s) -> skipped
  clock = 6000
  tracker.update('dl', 40, 'dl 40%')
  await new Promise(r => setImmediate(r))
  assert.equal(events.length, 1)

  // After 6s but delta < 10% (20 -> 25) -> skipped
  clock = 9000
  tracker.update('dl', 25, 'dl 25%')
  await new Promise(r => setImmediate(r))
  assert.equal(events.length, 1)

  // After 6s and delta >= 10% (20 -> 45) -> edit triggers 429 retry_after=10s -> backoff until 20000ms
  clock = 9000
  tracker.update('dl', 45, 'dl 45%')
  await new Promise(r => setImmediate(r))
  assert.equal(events.length, 2)
  assert.equal(events[1][0], 'edit')

  // During 429 backoff (15000 < 20000) -> skipped even on phase change
  clock = 15000
  tracker.update('ul', 0, 'ul 0%')
  await new Promise(r => setImmediate(r))
  assert.equal(events.length, 2)

  // After 429 backoff expires (21000 >= 20000) -> phase change allowed
  clock = 21000
  tracker.update('ul', 10, 'ul 10%')
  await new Promise(r => setImmediate(r))
  assert.equal(events.length, 3)

  // Success -> auto-delete
  const deleted = await tracker.finishSuccess()
  assert.equal(deleted, true)
  assert.deepEqual(events[3], ['delete', 777])
})

test('TransferProgressTracker awaits in-flight edit before auto-deleting and shows error on failure', async () => {
  let clock = 5000
  let releaseSend
  const events = []
  const tracker = new TransferProgressTracker({
    chatId: 42,
    now: () => clock,
    sendMessage: async text => {
      events.push(['send-start', text])
      await new Promise(resolve => { releaseSend = resolve })
      events.push(['send-done', text])
      return 888
    },
    editMessage: async (id, text) => { events.push(['edit', id, text]) },
    deleteMessage: async id => { events.push(['delete', id]) },
  })

  clock = 7000
  tracker.update('dl', 15, 'dl 15%')
  // Overlapping tick while send is in flight must be ignored
  clock = 20000
  tracker.update('dl', 80, 'dl 80%')

  const finishPromise = tracker.finishSuccess()
  // Delete must wait until send completes
  assert.equal(events.length, 1)
  releaseSend()
  const deleted = await finishPromise
  assert.equal(deleted, true)
  assert.deepEqual(events, [
    ['send-start', 'dl 15%'],
    ['send-done', 'dl 15%'],
    ['delete', 888],
  ])

  // Failure on a fresh tracker that never showed progress must still notify user
  const errEvents = []
  const errTracker = new TransferProgressTracker({
    chatId: 42,
    now: () => 100,
    sendMessage: async text => { errEvents.push(['send', text]); return 999 },
    editMessage: async (id, text) => { errEvents.push(['edit', id, text]) },
    deleteMessage: async id => { errEvents.push(['delete', id]) },
  })
  await errTracker.finishFailure('发送失败: test')
  assert.deepEqual(errEvents, [['send', '发送失败: test']])
})

test('TransferProgressTracker.stopWithoutDelete waits for in-flight edit and never deletes', async () => {
  let releaseEdit
  const events = []
  const tracker = new TransferProgressTracker({
    chatId: 42,
    existingMessageId: 500,
    now: () => 5000,
    editMessage: async (id, text) => {
      events.push(['edit-start', id, text])
      await new Promise(resolve => { releaseEdit = resolve })
      events.push(['edit-done', id, text])
    },
    deleteMessage: async id => { events.push(['delete', id]) },
  })
  tracker.update('dl', 0, 'dl 0%', true)
  const stopPromise = tracker.stopWithoutDelete()
  assert.equal(events.length, 1)
  releaseEdit()
  await stopPromise
  tracker.update('dl', 50, 'dl 50%', true)
  assert.deepEqual(events, [
    ['edit-start', 500, 'dl 0%'],
    ['edit-done', 500, 'dl 0%'],
  ])
})
