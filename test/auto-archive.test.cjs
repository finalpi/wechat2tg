/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const {
    TelegramAutoArchiveService,
    loadAutoArchivedStateFile,
    saveAutoArchivedStateFile,
} = require('../dist/service/TelegramAutoArchiveService')

test('auto-archived bound chat is persisted and unarchived on activity, while manually archived chats trigger zero calls', async t => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'auto-archive-test-'))
    t.after(() => fs.rmSync(dir, {recursive: true, force: true}))
    const stateFile = path.join(dir, 'auto-archived-chats.json')

    const archivedPeers = []
    const unarchivedChats = []
    const nowMs = 1_700_000_000_000
    const oldDate = Math.floor(nowMs / 1000) - 10 * 86400

    const service = new TelegramAutoArchiveService({
        isEnabled: async () => true,
        getBoundChatIds: async () => new Set([-100111, -100222]),
        getManagedForumIds: async () => new Set(),
        listActiveDialogs: async () => [
            {chatId: -100111, inputEntity: {id: -100111}, date: oldDate, archived: false, pinned: false},
            {chatId: -555, inputEntity: {id: -555}, date: oldDate, archived: false, pinned: false, isBasicChat: true, participantsCount: 2},
        ],
        archivePeers: async peers => { archivedPeers.push(...peers) },
        unarchiveChat: async chatId => { unarchivedChats.push(chatId); return true },
        verifyOrphanChat: async chatId => chatId === -555,
        loadTrackedAutoArchived: () => loadAutoArchivedStateFile(stateFile),
        saveTrackedAutoArchived: ids => saveAutoArchivedStateFile(ids, stateFile),
        nowMs: () => nowMs,
    })

    const res = await service.sweep()
    assert.equal(res.status, 'done')
    assert.equal(res.archived, 2)
    assert.equal(res.archivedOrphans, 1)
    assert.equal(archivedPeers.length, 2)

    // Persisted state tracks ONLY the bound chat (-100111), NEVER the unbound orphan (-555).
    const persisted = loadAutoArchivedStateFile(stateFile)
    assert.deepEqual([...persisted], [-100111])

    // Manually archived / untracked chat (-100222) and orphan (-555) trigger ZERO unarchive calls.
    assert.equal(await service.unarchiveIfAutoArchived(-100222), false)
    assert.equal(await service.unarchiveIfAutoArchived(-555), false)
    assert.equal(unarchivedChats.length, 0)

    // Simulated restart: fresh instance loads persisted tracked set and unarchives -100111 on activity.
    const restarted = new TelegramAutoArchiveService({
        isEnabled: async () => true,
        getBoundChatIds: async () => new Set([-100111]),
        getManagedForumIds: async () => new Set(),
        listActiveDialogs: async () => [],
        archivePeers: async () => undefined,
        unarchiveChat: async chatId => { unarchivedChats.push(chatId); return true },
        loadTrackedAutoArchived: () => loadAutoArchivedStateFile(stateFile),
        saveTrackedAutoArchived: ids => saveAutoArchivedStateFile(ids, stateFile),
        nowMs: () => nowMs,
    })

    assert.equal(await restarted.unarchiveIfAutoArchived(-100111), true)
    assert.deepEqual(unarchivedChats, [-100111])
    assert.deepEqual([...loadAutoArchivedStateFile(stateFile)], [])

    // Subsequent activity on already-unarchived chat triggers ZERO extra calls.
    assert.equal(await restarted.unarchiveIfAutoArchived(-100111), false)
    assert.equal(unarchivedChats.length, 1)
})

test('sweep prunes chats that were already manually unarchived and preserves tracking across FloodWait', async () => {
    let tracked = new Set([-100111, -100333])
    let now = 1_700_000_000_000
    let failFlood = true
    const unarchived = []

    const service = new TelegramAutoArchiveService({
        isEnabled: async () => true,
        getBoundChatIds: async () => new Set([-100111, -100333]),
        getManagedForumIds: async () => new Set(),
        listActiveDialogs: async () => [
            // -100333 is already back in main list (freshly active)
            {chatId: -100333, inputEntity: {id: -100333}, date: Math.floor(now / 1000) - 60, archived: false, pinned: false},
        ],
        archivePeers: async () => undefined,
        unarchiveChat: async chatId => {
            if (failFlood) throw Object.assign(new Error('FLOOD_WAIT_30'), {seconds: 30})
            unarchived.push(chatId)
            return true
        },
        loadTrackedAutoArchived: () => new Set(tracked),
        saveTrackedAutoArchived: ids => { tracked = new Set(ids) },
        nowMs: () => now,
    })

    await service.sweep()
    assert.deepEqual([...tracked], [-100111], 'already-active chat should be pruned from tracked set')

    // FloodWait pauses unarchive and keeps -100111 tracked for retry after cooldown.
    assert.equal(await service.unarchiveIfAutoArchived(-100111), false)
    assert.deepEqual([...tracked], [-100111])

    // Still in cooldown -> skipped without calling unarchiveChat.
    failFlood = false
    now += 10_000
    assert.equal(await service.unarchiveIfAutoArchived(-100111), false)
    assert.equal(unarchived.length, 0)

    // After cooldown expires -> succeeds and clears tracking.
    now += 30_000
    assert.equal(await service.unarchiveIfAutoArchived(-100111), true)
    assert.deepEqual(unarchived, [-100111])
    assert.deepEqual([...tracked], [])
})

test('sweep adopts pre-existing archived bound chats, immediately unarchives recently active ones, and ignores blacklisted/unbound chats', async () => {
    let tracked = new Set()
    const unarchivedBatchPeers = []
    const unarchivedSingle = []
    const nowMs = 1_700_000_000_000
    const nowSec = Math.floor(nowMs / 1000)

    const service = new TelegramAutoArchiveService({
        isEnabled: async () => true,
        getBoundChatIds: async () => new Set([-10010, -10020, -10030]),
        // -10030 is excluded (e.g. blacklisted or superseded by topic mode)
        getEligibleUnarchiveChatIds: async () => new Set([-10010, -10020]),
        getManagedForumIds: async () => new Set(),
        listActiveDialogs: async () => [],
        listArchivedDialogs: async () => [
            // Recently active pre-upgrade archived bound chat -> must be unarchived immediately
            {chatId: -10010, inputEntity: {id: -10010}, date: nowSec - 600, archived: true, pinned: false},
            // Still inactive pre-upgrade archived bound chat -> must be adopted into tracked set
            {chatId: -10020, inputEntity: {id: -10020}, date: nowSec - 10 * 86400, archived: true, pinned: false},
            // Blacklisted/topic-superseded archived chat -> must NOT be unarchived or adopted even if active
            {chatId: -10030, inputEntity: {id: -10030}, date: nowSec - 60, archived: true, pinned: false},
            // Unbound non-WeChat archived chat -> must NEVER be touched
            {chatId: -10099, inputEntity: {id: -10099}, date: nowSec - 60, archived: true, pinned: false},
        ],
        archivePeers: async () => undefined,
        unarchivePeers: async peers => { unarchivedBatchPeers.push(...peers) },
        unarchiveChat: async chatId => { unarchivedSingle.push(chatId); return true },
        loadTrackedAutoArchived: () => new Set(tracked),
        saveTrackedAutoArchived: ids => { tracked = new Set(ids) },
        nowMs: () => nowMs,
    })

    const res = await service.sweep()
    assert.equal(res.status, 'done')
    assert.equal(res.unarchived, 1)
    assert.equal(res.adoptedArchived, 1)
    assert.deepEqual(unarchivedBatchPeers, [{id: -10010}])
    assert.deepEqual([...tracked], [-10020])

    // When adopted chat -10020 later becomes active, notify/unarchive fires immediately
    assert.equal(await service.unarchiveIfAutoArchived(-10020), true)
    assert.deepEqual(unarchivedSingle, [-10020])
    assert.deepEqual([...tracked], [])

    // Blacklisted -10030 and unbound -10099 still trigger zero calls
    assert.equal(await service.unarchiveIfAutoArchived(-10030), false)
    assert.equal(await service.unarchiveIfAutoArchived(-10099), false)
    assert.equal(unarchivedSingle.length, 1)
})
