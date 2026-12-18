/* eslint-disable @typescript-eslint/no-var-requires -- CommonJS test runner. */
const test = require('node:test')
const assert = require('node:assert/strict')
const {
  MediaRetryService,
  MEDIA_RETRY_DELAYS_MS,
  MEDIA_RETRY_MAX_ATTEMPTS,
  mediaRetryDelayMs,
  parseMediaRetryState,
  withMediaRetryState,
} = require('../dist/service/MediaRetryService')

test('retry state round-trips without losing the original details', () => {
  const details = JSON.stringify({origin: 'telegram', sender: 'Anwar', telegram: {messageId: '5129'}})
  const next = withMediaRetryState(details, {attempts: 2, nextAt: 1234, lastError: 'EOF'})
  assert.deepEqual(JSON.parse(next), {
    origin: 'telegram', sender: 'Anwar', telegram: {messageId: '5129'},
    retry: {attempts: 2, nextAt: 1234, lastError: 'EOF'},
  })
  assert.deepEqual(parseMediaRetryState(next), {attempts: 2, nextAt: 1234, lastError: 'EOF'})
  assert.equal(JSON.parse(withMediaRetryState(next, undefined)).retry, undefined)
  assert.equal(parseMediaRetryState('not json'), undefined)
})

test('retry backoff grows and then stays at the last delay', () => {
  assert.equal(mediaRetryDelayMs(1), MEDIA_RETRY_DELAYS_MS[0])
  assert.equal(mediaRetryDelayMs(2), MEDIA_RETRY_DELAYS_MS[1])
  assert.equal(mediaRetryDelayMs(MEDIA_RETRY_DELAYS_MS.length), MEDIA_RETRY_DELAYS_MS.at(-1))
  assert.equal(mediaRetryDelayMs(1000), MEDIA_RETRY_DELAYS_MS.at(-1))
  assert.equal(mediaRetryDelayMs(0), MEDIA_RETRY_DELAYS_MS[0])
})

test('worker claims due rows, skips scheduled/final rows, and records delivery', async () => {
  const now = 1_000_000
  const writes = []
  const rows = [
    {id: 1, details: JSON.stringify({origin: 'telegram', retry: {attempts: 1, nextAt: now - 1}}), attachmentId: 'a'},
    {id: 2, details: JSON.stringify({origin: 'telegram', retry: {attempts: 1, nextAt: now + 60_000}}), attachmentId: 'b'},
    {id: 3, details: JSON.stringify({origin: 'telegram', retry: {attempts: 1, nextAt: 0, final: true}}), attachmentId: 'c'},
  ]
  const store = {
    all: async () => rows,
    claimMediaRetry: async (id, expected, next) => {
      const row = rows.find(r => r.id === id)
      if (!row || row.details !== expected) return false
      row.details = next
      return true
    },
    run: async (sql, params) => { writes.push({sql, params}) },
  }
  const retried = []
  const service = new MediaRetryService()
  const count = await service.tick({store, now: () => now, retry: async row => { retried.push(row.id); return 'delivered' }})
  assert.equal(count, 1)
  assert.deepEqual(retried, [1])
  assert.equal(rows[1].details, JSON.stringify({origin: 'telegram', retry: {attempts: 1, nextAt: now + 60_000}}))
  const delivered = writes.find(w => /status='submitted'/.test(w.sql) && w.params[1] === 1)
  assert.ok(delivered)
  assert.equal(JSON.parse(delivered.params[0]).retry, undefined)
})

test('worker caps attempts and marks exhausted rows final', async () => {
  const row = {id: 4, details: JSON.stringify({origin: 'telegram', retry: {attempts: MEDIA_RETRY_MAX_ATTEMPTS, nextAt: 0}}), attachmentId: 'd'}
  const writes = []
  const service = new MediaRetryService()
  const count = await service.tick({
    store: {all: async () => [row], claimMediaRetry: async () => { throw new Error('must not claim') }, run: async (sql, params) => { writes.push({sql, params}) }},
    now: () => 1,
    retry: async () => { throw new Error('must not retry') },
  })
  assert.equal(count, 0)
  assert.ok(writes.some(w => JSON.parse(w.params[0]).retry.final === true))
})
