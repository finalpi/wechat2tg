/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const {
    DEFAULT_AUTO_ARCHIVE_DAYS,
    TelegramAutoArchiveService,
    selectAutoArchiveCandidates,
} = require('../dist/service/TelegramAutoArchiveService')

const DAY = 86400

test('selectAutoArchiveCandidates archives only unbound-excluded, non-pinned, non-forum, >=7d inactive bound groups', () => {
    const now = 1_800_000_000
    const bound = new Set([-1001, -1002, -1003, -1004, -1005, -1006, -1007, 5555])
    const managedForum = new Set([-1006])
    const dialogs = [
        {chatId: -1001, inputEntity: {id: 1}, date: now - 10 * DAY, archived: false, pinned: false}, // eligible (oldest)
        {chatId: -1002, inputEntity: {id: 2}, date: now - 7 * DAY, archived: false, pinned: false},  // eligible (exact 7d)
        {chatId: -1003, inputEntity: {id: 3}, date: now - 6 * DAY, archived: false, pinned: false},  // too recent
        {chatId: -1004, inputEntity: {id: 4}, date: now - 20 * DAY, archived: false, pinned: true},  // pinned -> skip
        {chatId: -1005, inputEntity: {id: 5}, date: now - 20 * DAY, archived: true, folderId: 1, pinned: false}, // already archived -> skip
        {chatId: -1006, inputEntity: {id: 6}, date: now - 30 * DAY, archived: false, pinned: false}, // official forum -> skip
        {chatId: -1007, inputEntity: {id: 7}, date: 0, archived: false, pinned: false},              // unknown date -> skip
        {chatId: -9999, inputEntity: {id: 8}, date: now - 30 * DAY, archived: false, pinned: false}, // unbound TG group -> skip
        {chatId: 5555, inputEntity: {id: 9}, date: now - 30 * DAY, archived: false, pinned: false},  // positive user/bot -> skip
    ]
    const selected = selectAutoArchiveCandidates(dialogs, bound, managedForum, now, DEFAULT_AUTO_ARCHIVE_DAYS)
    assert.deepEqual(selected.map(d => d.chatId), [-1001, -1002])
})

test('TelegramAutoArchiveService does nothing when disabled by default', async () => {
    let listed = false
    let archived = false
    const service = new TelegramAutoArchiveService({
        isEnabled: async () => false,
        getBoundChatIds: async () => new Set([-1001]),
        getManagedForumIds: async () => new Set(),
        listActiveDialogs: async () => { listed = true; return [] },
        archivePeers: async () => { archived = true },
    })
    const res = await service.sweep()
    assert.deepEqual(res, {status: 'disabled', scanned: 0, archived: 0})
    assert.equal(listed, false)
    assert.equal(archived, false)
})

test('TelegramAutoArchiveService batches archive RPCs and honors FloodWait cooldown', async () => {
    const nowMs = 1_800_000_000_000
    const nowSec = Math.floor(nowMs / 1000)
    const bound = new Set()
    const dialogs = []
    for (let i = 1; i <= 25; i++) {
        const id = -2000 - i
        bound.add(id)
        dialogs.push({chatId: id, inputEntity: {peer: id}, date: nowSec - (8 + i) * DAY, archived: false, pinned: false})
    }
    const batches = []
    const service = new TelegramAutoArchiveService({
        isEnabled: async () => true,
        getBoundChatIds: async () => bound,
        getManagedForumIds: async () => new Set(),
        listActiveDialogs: async () => dialogs,
        archivePeers: async peers => { batches.push(peers.length) },
        nowMs: () => nowMs,
    })
    const res = await service.sweep()
    assert.deepEqual(res, {status: 'done', scanned: 25, archived: 25})
    assert.deepEqual(batches, [20, 5])

    // FloodWait enters cooldown cleanly without re-calling archivePeers
    let calls = 0
    let clock = nowMs
    const floodService = new TelegramAutoArchiveService({
        isEnabled: async () => true,
        getBoundChatIds: async () => new Set([-3001]),
        getManagedForumIds: async () => new Set(),
        listActiveDialogs: async () => [{chatId: -3001, inputEntity: {peer: -3001}, date: nowSec - 10 * DAY, archived: false, pinned: false}],
        archivePeers: async () => {
            calls++
            const err = new Error('FLOOD_WAIT_30')
            err.seconds = 30
            throw err
        },
        nowMs: () => clock,
    })
    const first = await floodService.sweep()
    assert.equal(first.status, 'unavailable')
    assert.equal(calls, 1)

    const duringCooldown = await floodService.sweep()
    assert.equal(duringCooldown.status, 'cooldown')
    assert.equal(calls, 1)

    clock += 40_000
    const afterCooldown = await floodService.sweep()
    assert.equal(afterCooldown.status, 'unavailable')
    assert.equal(calls, 2)
})
