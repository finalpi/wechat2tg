/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const crypto = require('node:crypto')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const bigInt = require('big-integer')
const {downloadDocumentInParallel, downloadDocumentInParallelToFile, resolveLargeFileDownloadWorkers} = require('../dist/util/FileUtils')

test('resolveLargeFileDownloadWorkers defaults to 6 and clamps invalid/high values', () => {
  assert.equal(resolveLargeFileDownloadWorkers(undefined), 6)
  assert.equal(resolveLargeFileDownloadWorkers(''), 6)
  assert.equal(resolveLargeFileDownloadWorkers('0'), 6)
  assert.equal(resolveLargeFileDownloadWorkers('-2'), 6)
  assert.equal(resolveLargeFileDownloadWorkers('4'), 4)
  assert.equal(resolveLargeFileDownloadWorkers('99'), 12)
})

test('downloadDocumentInParallel reassembles out-of-order chunks with real parallelism and exact byte integrity', async () => {
  const chunkSize = 16 * 1024
  const payload = crypto.randomBytes(chunkSize * 7 + 1234)
  let inFlight = 0
  let peakInFlight = 0
  const progressEvents = []

  const client = {
    session: {dcId: 4},
    async getSender(dcId) {
      return {dcId}
    },
    async invokeWithSender(request) {
      inFlight++
      peakInFlight = Math.max(peakInFlight, inFlight)
      const offset = Number(request.offset.toJSNumber())
      // Delay earlier chunks slightly longer to force out-of-order completion.
      const delayMs = offset % (chunkSize * 2) === 0 ? 15 : 2
      await new Promise(resolve => setTimeout(resolve, delayMs))
      inFlight--
      return {bytes: payload.subarray(offset, Math.min(payload.length, offset + request.limit))}
    },
  }

  const out = await downloadDocumentInParallel({
    client,
    document: {
      id: bigInt(12345),
      accessHash: bigInt(67890),
      fileReference: Buffer.from('ref-1'),
      size: bigInt(payload.length),
      dcId: 4,
    },
    chunkSize,
    workers: 4,
    onProgress: (downloaded, total) => progressEvents.push([downloaded, total]),
  })

  assert.equal(out.length, payload.length)
  assert.equal(Buffer.compare(out, payload), 0)
  assert(peakInFlight >= 2, `expected parallel requests, saw peak=${peakInFlight}`)
  assert.deepEqual(progressEvents.at(-1), [payload.length, payload.length])
})

test('downloadDocumentInParallelToFile streams out-of-order chunks directly to disk with exact byte integrity', async () => {
  const chunkSize = 16 * 1024
  const payload = crypto.randomBytes(chunkSize * 5 + 333)
  const outPath = path.join(os.tmpdir(), `wx2tg-tg-dl-${process.pid}-${Date.now()}.bin`)
  const client = {
    session: {dcId: 4},
    async getSender(dcId) { return {dcId} },
    async invokeWithSender(request) {
      const offset = Number(request.offset.toJSNumber())
      await new Promise(resolve => setTimeout(resolve, offset === 0 ? 15 : 2))
      return {bytes: payload.subarray(offset, Math.min(payload.length, offset + request.limit))}
    },
  }
  try {
    const written = await downloadDocumentInParallelToFile({
      client,
      outputPath: outPath,
      document: {
        id: bigInt(777),
        accessHash: bigInt(888),
        fileReference: Buffer.from('ref-disk'),
        size: bigInt(payload.length),
        dcId: 4,
      },
      chunkSize,
      workers: 4,
    })
    assert.equal(written, payload.length)
    const diskBytes = await fs.promises.readFile(outPath)
    assert.equal(Buffer.compare(diskBytes, payload), 0)
  } finally {
    await fs.promises.unlink(outPath).catch(() => undefined)
  }
})

test('downloadDocumentInParallel recovers from FileMigrateError, TIMEOUT, FloodWait, and FILE_REFERENCE_EXPIRED', async () => {
  const chunkSize = 8 * 1024
  const payload = crypto.randomBytes(chunkSize * 3 + 77)
  let migrated = false
  let timedOutOnce = false
  let floodWaitedOnce = false
  let expiredOnce = false
  let refreshCalls = 0
  const seenDcs = new Set()

  const client = {
    session: {dcId: 2},
    async getSender(dcId) {
      return {dcId}
    },
    async invokeWithSender(request, sender) {
      seenDcs.add(sender.dcId)
      const offset = Number(request.offset.toJSNumber())
      if (!migrated && offset === 0) {
        migrated = true
        const err = new Error('FILE_MIGRATE_4')
        err.newDc = 4
        throw err
      }
      if (!timedOutOnce && offset === chunkSize) {
        timedOutOnce = true
        const err = new Error('TIMEOUT')
        err.errorMessage = 'TIMEOUT'
        throw err
      }
      if (!floodWaitedOnce && offset === chunkSize * 2) {
        floodWaitedOnce = true
        const err = new Error('FLOOD_WAIT_1')
        err.seconds = 1
        throw err
      }
      if (!expiredOnce && offset === chunkSize * 3) {
        expiredOnce = true
        const err = new Error('FILE_REFERENCE_EXPIRED')
        err.errorMessage = 'FILE_REFERENCE_EXPIRED'
        throw err
      }
      if (expiredOnce && offset === chunkSize * 3) {
        assert.equal(request.location.fileReference.toString(), 'ref-fresh')
      }
      return {bytes: payload.subarray(offset, Math.min(payload.length, offset + request.limit))}
    },
  }

  const out = await downloadDocumentInParallel({
    client,
    document: {
      id: bigInt(999),
      accessHash: bigInt(888),
      fileReference: Buffer.from('ref-stale'),
      size: bigInt(payload.length),
      dcId: 2,
    },
    chunkSize,
    workers: 3,
    sleep: async () => undefined,
    refreshFileReference: async () => {
      refreshCalls++
      return Buffer.from('ref-fresh')
    },
  })

  assert.equal(Buffer.compare(out, payload), 0)
  assert.equal(refreshCalls, 1)
  assert(seenDcs.has(4))
})

test('downloadDocumentInParallel invokes beforePart yield hook before claiming chunks', async () => {
  const chunkSize = 8 * 1024
  const payload = crypto.randomBytes(chunkSize * 3 + 123)
  let yieldCalls = 0
  let releaseGate
  let gateOpen = false
  const gate = new Promise(resolve => { releaseGate = () => { gateOpen = true; resolve() } })
  let fetchedBeforeRelease = 0

  const client = {
    session: {dcId: 5},
    async getSender(dcId) { return {dcId} },
    async invokeWithSender(request) {
      if (!gateOpen) fetchedBeforeRelease++
      const offset = Number(request.offset.toJSNumber())
      return {bytes: payload.subarray(offset, Math.min(payload.length, offset + request.limit))}
    },
  }

  const downloadPromise = downloadDocumentInParallel({
    client,
    document: {
      id: bigInt(321),
      accessHash: bigInt(654),
      fileReference: Buffer.from('ref-yield'),
      size: bigInt(payload.length),
      dcId: 5,
    },
    chunkSize,
    workers: 2,
    beforePart: async () => {
      yieldCalls++
      await gate
    },
  })

  await new Promise(resolve => setTimeout(resolve, 15))
  assert.equal(fetchedBeforeRelease, 0, 'workers must wait for beforePart gate before claiming parts')
  releaseGate()

  const out = await downloadPromise
  assert.equal(Buffer.compare(out, payload), 0)
  assert(yieldCalls >= 4, `expected at least 4 beforePart calls, got ${yieldCalls}`)
})
