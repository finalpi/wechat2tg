/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const {
    TelegramOrphanGroupService,
    isBasicGroupChatId,
    isPotentialOrphanBasicGroupDialog,
    isTwoMemberOwnerBotParticipants,
} = require('../dist/service/TelegramOrphanGroupService')
const {
    TelegramOrphanCommandHandler,
} = require('../dist/service/TelegramOrphanCommandHandler')
const {
    DEFAULT_AUTO_ARCHIVE_DAYS,
    TelegramAutoArchiveService,
} = require('../dist/service/TelegramAutoArchiveService')

const OWNER = 7248595060
const BOT = 8183017762
const DAY = 86400

test('isTwoMemberOwnerBotParticipants strictly enforces 2 members = {owner, bot} and optional creator check', () => {
    const valid = [
        {userId: String(OWNER), isCreator: true},
        {userId: String(BOT), isCreator: false},
    ]
    assert.equal(isTwoMemberOwnerBotParticipants(valid, OWNER, BOT), true)
    assert.equal(isTwoMemberOwnerBotParticipants(valid, OWNER, BOT, {requireOwnerCreator: true}), true)

    // Non-creator owner: allowed for archive, blocked for deletion
    const botCreated = [
        {userId: String(OWNER), isCreator: false},
        {userId: String(BOT), isCreator: true},
    ]
    assert.equal(isTwoMemberOwnerBotParticipants(botCreated, OWNER, BOT), true)
    assert.equal(isTwoMemberOwnerBotParticipants(botCreated, OWNER, BOT, {requireOwnerCreator: true}), false)

    // 3 members -> rejected
    assert.equal(isTwoMemberOwnerBotParticipants([...valid, {userId: '999999', isCreator: false}], OWNER, BOT), false)
    // 1 member -> rejected
    assert.equal(isTwoMemberOwnerBotParticipants([{userId: String(OWNER), isCreator: true}], OWNER, BOT), false)
    // 2 members with another human/bot -> rejected
    assert.equal(isTwoMemberOwnerBotParticipants([
        {userId: String(OWNER), isCreator: true},
        {userId: '123456789', isCreator: false},
    ], OWNER, BOT), false)
    // Duplicate owner -> rejected
    assert.equal(isTwoMemberOwnerBotParticipants([
        {userId: String(OWNER), isCreator: true},
        {userId: String(OWNER), isCreator: false},
    ], OWNER, BOT), false)
    // Missing or invalid config IDs -> fail closed
    assert.equal(isTwoMemberOwnerBotParticipants(valid, undefined, BOT), false)
    assert.equal(isTwoMemberOwnerBotParticipants(valid, OWNER, undefined), false)
    assert.equal(isTwoMemberOwnerBotParticipants(null, OWNER, BOT), false)
})

test('isBasicGroupChatId and isPotentialOrphanBasicGroupDialog reject supergroups, bound chats, forums, and !=2 members', () => {
    assert.equal(isBasicGroupChatId(-5167652740), true)
    assert.equal(isBasicGroupChatId(-1001234567890), false)
    assert.equal(isBasicGroupChatId(12345), false)

    const bound = new Set([-5001])
    const forums = new Set([-5002])
    const base = {chatId: -5167652740, title: 'ojbk', date: 100, archived: false, pinned: false, isBasicChat: true, participantsCount: 2}
    assert.equal(isPotentialOrphanBasicGroupDialog(base, bound, forums, OWNER, BOT), true)
    assert.equal(isPotentialOrphanBasicGroupDialog({...base, chatId: -5001}, bound, forums, OWNER, BOT), false)
    assert.equal(isPotentialOrphanBasicGroupDialog({...base, chatId: -5002}, bound, forums, OWNER, BOT), false)
    assert.equal(isPotentialOrphanBasicGroupDialog({...base, chatId: -1001234567890}, bound, forums, OWNER, BOT), false)
    assert.equal(isPotentialOrphanBasicGroupDialog({...base, isBasicChat: false}, bound, forums, OWNER, BOT), false)
    assert.equal(isPotentialOrphanBasicGroupDialog({...base, participantsCount: 3}, bound, forums, OWNER, BOT), false)
    assert.equal(isPotentialOrphanBasicGroupDialog({...base, participantsCount: 1}, bound, forums, OWNER, BOT), false)
})

test('TelegramOrphanGroupService re-verifies bindings and 2-member creator ownership right before deleting', async () => {
    const bound = new Set([-5001])
    const participantsByChat = new Map([
        [-5101, [{userId: String(OWNER), isCreator: true}, {userId: String(BOT), isCreator: false}]],
        [-5102, [{userId: String(OWNER), isCreator: true}, {userId: String(BOT), isCreator: false}]],
        [-5103, [{userId: String(OWNER), isCreator: false}, {userId: String(BOT), isCreator: true}]],
        [-5104, [{userId: String(OWNER), isCreator: true}, {userId: '55555', isCreator: false}]],
    ])
    const deleted = []
    const service = new TelegramOrphanGroupService({
        getOwnerAndBotIds: async () => ({ownerId: OWNER, botId: BOT}),
        getBoundChatIds: async () => new Set(bound),
        getManagedForumIds: async () => new Set([-100999]),
        listDialogs: async archived => archived ? [
            {chatId: -5102, title: 'archived orphan', date: 10, archived: true, pinned: false, isBasicChat: true, participantsCount: 2, inputEntity: {id: 5102}},
        ] : [
            {chatId: -5001, title: 'bound', date: 20, archived: false, pinned: false, isBasicChat: true, participantsCount: 2, inputEntity: {id: 5001}},
            {chatId: -5101, title: 'active orphan', date: 30, archived: false, pinned: false, isBasicChat: true, participantsCount: 2, inputEntity: {id: 5101}},
            {chatId: -5103, title: 'not creator', date: 40, archived: false, pinned: false, isBasicChat: true, participantsCount: 2, inputEntity: {id: 5103}},
            {chatId: -5104, title: 'friend chat', date: 50, archived: false, pinned: false, isBasicChat: true, participantsCount: 2, inputEntity: {id: 5104}},
        ],
        getChatParticipants: async cid => participantsByChat.get(cid) || null,
        deleteBasicChat: async cid => { deleted.push(cid) },
        archivePeers: async () => undefined,
        sleepMs: async () => undefined,
    })

    const scanned = await service.scanOrphans({includeArchived: true})
    assert.deepEqual(scanned.orphans.map(o => [o.chatId, o.isOwnerCreator]), [
        [-5102, true],
        [-5101, true],
        [-5103, false],
    ])

    // Simulate state changing between scan and confirmed delete:
    // -5102 gets a 3rd member; -5101 stays valid; -5001 is bound; -100999 is supergroup
    participantsByChat.set(-5102, [
        {userId: String(OWNER), isCreator: true},
        {userId: String(BOT), isCreator: false},
        {userId: '88888', isCreator: false},
    ])

    const res = await service.deleteOrphans([-5101, -5102, -5103, -5001, -100999])
    assert.deepEqual(deleted, [-5101])
    assert.deepEqual(res.deleted, [-5101])
    assert.deepEqual(res.skipped, [
        {chatId: -5102, reason: 'members_or_creator_mismatch'},
        {chatId: -5103, reason: 'members_or_creator_mismatch'},
        {chatId: -5001, reason: 'currently_bound'},
        {chatId: -100999, reason: 'not_basic_group'},
    ])
    assert.deepEqual(res.failed, [])
})

test('TelegramAutoArchiveService also archives inactive verified 2-member orphan basic groups only', async () => {
    const nowMs = 1_800_000_000_000
    const nowSec = Math.floor(nowMs / 1000)
    const archivedPeers = []
    const verifiedLookups = []

    const service = new TelegramAutoArchiveService({
        isEnabled: async () => true,
        getBoundChatIds: async () => new Set([-5001]),
        getManagedForumIds: async () => new Set([-100888]),
        listActiveDialogs: async () => [
            {chatId: -5001, inputEntity: {id: 5001}, date: nowSec - 10 * DAY, archived: false, pinned: false, isBasicChat: true, participantsCount: 2},
            {chatId: -5201, inputEntity: {id: 5201}, date: nowSec - 15 * DAY, archived: false, pinned: false, isBasicChat: true, participantsCount: 2}, // verified orphan -> archive
            {chatId: -5202, inputEntity: {id: 5202}, date: nowSec - 15 * DAY, archived: false, pinned: false, isBasicChat: true, participantsCount: 2}, // friend 2-person chat -> verify=false -> skip
            {chatId: -5203, inputEntity: {id: 5203}, date: nowSec - 15 * DAY, archived: false, pinned: false, isBasicChat: true, participantsCount: 3}, // 3 members -> never even verified
            {chatId: -5204, inputEntity: {id: 5204}, date: nowSec - 2 * DAY, archived: false, pinned: false, isBasicChat: true, participantsCount: 2},  // recent -> skip
            {chatId: -5205, inputEntity: {id: 5205}, date: nowSec - 20 * DAY, archived: false, pinned: true, isBasicChat: true, participantsCount: 2},  // pinned -> skip
            {chatId: -100777, inputEntity: {id: 777}, date: nowSec - 20 * DAY, archived: false, pinned: false, isBasicChat: false, participantsCount: 2}, // supergroup -> skip
        ],
        verifyOrphanChat: async cid => {
            verifiedLookups.push(cid)
            return cid === -5201
        },
        archivePeers: async peers => { archivedPeers.push(...peers.map(p => p.id)) },
        nowMs: () => nowMs,
        inactiveDays: () => DEFAULT_AUTO_ARCHIVE_DAYS,
    })

    const res = await service.sweep()
    assert.deepEqual(verifiedLookups, [-5201, -5202])
    assert.deepEqual(archivedPeers, [5001, 5201])
    assert.deepEqual(res, {status: 'done', scanned: 7, archived: 2, archivedOrphans: 1})
})

test('TelegramOrphanCommandHandler requires owner private chat, warning, and two-step confirmation before deletion', async () => {
    const deleteCalls = []
    const archiveCalls = []
    const handler = new TelegramOrphanCommandHandler({
        getOwnerId: async () => OWNER,
        pleaseLoginUserBotText: () => 'please login userbot',
        getService: () => ({
            scanOrphans: async () => ({
                orphans: [
                    {chatId: -5167652740, title: 'ojbk共享群', date: 1784733446, archived: false, pinned: false, isOwnerCreator: true, inputEntity: {id: 1}},
                    {chatId: -5102390279, title: '航宇群', date: 1784733446, archived: true, pinned: false, isOwnerCreator: false, inputEntity: {id: 2}},
                ],
                truncated: false,
            }),
            archiveOrphans: async items => {
                archiveCalls.push(items.map(i => i.chatId))
                return {archived: items.map(i => i.chatId), skipped: []}
            },
            deleteOrphans: async ids => {
                deleteCalls.push(ids)
                return {deleted: ids, skipped: [], failed: []}
            },
        }),
    })

    const makeCtx = (fromId, chatType = 'private') => {
        const sent = []
        const edits = []
        const alerts = []
        return {
            from: {id: fromId},
            chat: {id: fromId, type: chatType},
            reply: async (text, extra) => { sent.push({text, extra}) },
            editMessageText: async (text, extra) => { edits.push({text, extra}) },
            answerCbQuery: async (text, extra) => { alerts.push({text, extra}) },
            sent, edits, alerts,
        }
    }

    // 1. Non-owner rejected
    const nonOwner = makeCtx(11111)
    await handler.handleCommand(nonOwner)
    assert.match(nonOwner.sent[0].text, /仅机器人主人/)

    // 2. Group chat rejected
    const inGroup = makeCtx(OWNER, 'group')
    await handler.handleCommand(inGroup)
    assert.match(inGroup.sent[0].text, /私聊/)

    // 3. Owner in private chat gets preview with archive & delete buttons
    const ownerCtx = makeCtx(OWNER, 'private')
    await handler.handleCommand(ownerCtx)
    assert.equal(ownerCtx.sent.length, 1)
    assert.match(ownerCtx.sent[0].text, /ojbk共享群/)
    assert.match(ownerCtx.sent[0].text, /严格为 2 人/)
    const buttons = ownerCtx.sent[0].extra.reply_markup.inline_keyboard.flat()
    const askBtn = buttons.find(b => b.callback_data.startsWith('orp:ask:'))
    const arcBtn = buttons.find(b => b.callback_data.startsWith('orp:arc:'))
    assert(askBtn && arcBtn)

    // 4. First delete button ONLY shows warning + second confirmation, never deletes!
    await handler.handleCallback(ownerCtx, askBtn.callback_data)
    assert.equal(deleteCalls.length, 0)
    const warnEdit = ownerCtx.edits.at(-1)
    assert.match(warnEdit.text, /危险操作警告/)
    assert.match(warnEdit.text, /删除.*聊天记录/)
    const confirmBtn = warnEdit.extra.reply_markup.inline_keyboard.flat().find(b => b.callback_data.startsWith('orp:del:'))
    assert(confirmBtn)

    // 5. Confirming executes delete ONLY for owner-creator orphans (-5167652740, NOT -5102390279)
    await handler.handleCallback(ownerCtx, confirmBtn.callback_data)
    assert.deepEqual(deleteCalls, [[-5167652740]])
    assert.match(ownerCtx.edits.at(-1).text, /已永久解散并删除：<b>1<\/b>/)

    // 6. Replaying the same confirmation token is rejected (single-use)
    await handler.handleCallback(ownerCtx, confirmBtn.callback_data)
    assert.equal(deleteCalls.length, 1)
    assert.match(ownerCtx.alerts.at(-1).text, /已过期或已执行/)
    assert.equal(archiveCalls.length, 0)
})
