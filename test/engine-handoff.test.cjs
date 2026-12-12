const test = require('node:test')
const assert = require('node:assert/strict')
const crypto = require('node:crypto')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const sqlite3 = require('sqlite3')

const {
    prepareNodeStartupHandoff,
    readEngineState,
    writeEngineState,
    ENGINE_STATE_FILE,
} = require('../dist/util/EngineHandoff')

function openDb(filePath) {
    return new Promise((resolve, reject) => {
        const db = new sqlite3.Database(filePath, err => (err ? reject(err) : resolve(db)))
    })
}

function execDb(db, sql) {
    return new Promise((resolve, reject) => db.exec(sql, err => (err ? reject(err) : resolve())))
}

function runDb(db, sql, params = []) {
    return new Promise((resolve, reject) => db.run(sql, params, err => (err ? reject(err) : resolve())))
}

function allDb(db, sql, params = []) {
    return new Promise((resolve, reject) => db.all(sql, params, (err, rows) => (err ? reject(err) : resolve(rows))))
}

function getDb(db, sql, params = []) {
    return new Promise((resolve, reject) => db.get(sql, params, (err, row) => (err ? reject(err) : resolve(row))))
}

function closeDb(db) {
    return new Promise((resolve, reject) => db.close(err => (err ? reject(err) : resolve())))
}

async function createSampleRustDb(storageDir, {withUnflushedWal = true} = {}) {
    const rsPath = path.join(storageDir, 'wechat2tg.db')
    const db = await openDb(rsPath)
    await execDb(db, `
        PRAGMA journal_mode=WAL;
        CREATE TABLE configuration (
            id INTEGER PRIMARY KEY, chatId INTEGER, botId INTEGER,
            compression INTEGER, useFileHelper INTEGER, receivePublicAccount INTEGER,
            emojiPicture INTEGER, selfMessage INTEGER, syncWechat INTEGER,
            deleteAvatarNotices INTEGER, deleteTitleNotices INTEGER, autoTranscript INTEGER,
            botUiEmoji INTEGER, collapseConsecutiveSender INTEGER, autoArchive INTEGER,
            forumTopicsMode TEXT, onboardingCompleted INTEGER, onlyReceiveOfficialNotify INTEGER,
            language TEXT, aiContextLimit INTEGER
        );
        INSERT INTO configuration VALUES (1, 123456, 999999, 1, 1, 1, 0, 1, 1, 0, 0, 1, 1, 1, 1, 'categorized', 1, 0, 'zh-CN', 20);

        CREATE TABLE app_settings (name TEXT PRIMARY KEY, value TEXT NOT NULL);
        INSERT INTO app_settings VALUES ('environment', '{"WEBUI_PORT":"17863"}'), ('official-menu:gh_news', '{"button":[]}');

        CREATE TABLE blacklist (
            id INTEGER PRIMARY KEY AUTOINCREMENT, wxId TEXT NOT NULL UNIQUE,
            name TEXT, type INTEGER, note TEXT, source TEXT, createdAt INTEGER, updatedAt INTEGER
        );
        INSERT INTO blacklist (wxId, name, type, note, source, createdAt, updatedAt)
        VALUES ('wxid_spam', 'Spammer', 0, 'muted', 'manual', 1700000000, 1700000000);

        CREATE TABLE account_session (
            id INTEGER PRIMARY KEY, wxid TEXT, nickname TEXT, device_type TEXT,
            device_id TEXT, device_name TEXT, updated_at INTEGER
        );
        INSERT INTO account_session VALUES (1, 'wxid_self_demo', 'Self', 'ipad', 'dev-rs-1', 'Rust iPad', 1700000100);

        CREATE TABLE app_kv (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER);
        INSERT INTO app_kv VALUES
            ('account-owner', 'wxid_self_demo', 1700000100),
            ('v6-wxid', 'wxid_self_demo', 1700000100),
            ('forum:official', '-100999000', 1700000100),
            ('active-topic:gh_news', 'official', 1700000100),
            ('moments-daily:wxid_self_demo:wxid_alice', 'true', 1700000100),
            ('moments:wxid_self_demo:wxid_alice', '{"9001":{"time":1700000200,"text":"sunny","photos":["u1"]}}', 1700000100);

        CREATE TABLE contacts (
            wxid TEXT PRIMARY KEY, nickname TEXT, remark TEXT, alias TEXT,
            avatar_url TEXT, verify_flag INTEGER, kind TEXT, updated_at INTEGER
        );
        INSERT INTO contacts VALUES
            ('wxid_alice', 'Alice Updated', 'Ali Remark', 'alice_id', 'https://img/alice.jpg', 0, 'personal', 1700000100),
            ('gh_news', 'Daily News', '', '', 'https://img/news.jpg', 8, 'official', 1700000100);

        CREATE TABLE rooms (
            chatroom_id TEXT PRIMARY KEY, name TEXT, remark TEXT, avatar_url TEXT, updated_at INTEGER
        );
        INSERT INTO rooms VALUES ('room1@chatroom', 'Dev Group RS', 'Dev', 'https://img/room1.jpg', 1700000100);

        CREATE TABLE bindings (
            wxid TEXT PRIMARY KEY, tg_chat_id INTEGER NOT NULL, tg_topic_id INTEGER,
            title TEXT NOT NULL, is_room INTEGER NOT NULL DEFAULT 0, enabled INTEGER NOT NULL DEFAULT 1,
            forward_others INTEGER NOT NULL DEFAULT 0, avatar_hash TEXT, updated_at INTEGER
        );
        INSERT INTO bindings VALUES
            ('wxid_alice', -1001001, NULL, 'Ali Display', 0, 1, 0, '0123456789abcdef', 1700000100),
            ('gh_news', -100999000, 42, 'Daily News', 0, 1, 0, '', 1700000100);

        CREATE TABLE retired_bindings (
            wxid TEXT PRIMARY KEY, tg_chat_id INTEGER, tg_topic_id INTEGER, reason TEXT
        );
        INSERT INTO retired_bindings VALUES ('wxid_old_deleted', -1007777, NULL, 'unbound');

        CREATE TABLE message_links (
            id INTEGER PRIMARY KEY AUTOINCREMENT, wx_msg_id TEXT, wx_conversation_id TEXT,
            wx_sender_id TEXT, wx_client_msg_id INTEGER, tg_chat_id INTEGER,
            tg_topic_id INTEGER, tg_message_id INTEGER, created_at INTEGER
        );
        INSERT INTO message_links (wx_msg_id, wx_conversation_id, wx_sender_id, wx_client_msg_id, tg_chat_id, tg_topic_id, tg_message_id, created_at)
        VALUES ('50001', 'wxid_alice', 'wxid_self_demo', 88001122, -1001001, NULL, 777, 1700000300000);

        CREATE TABLE inbox (
            id INTEGER PRIMARY KEY AUTOINCREMENT, requestid TEXT, wxid TEXT NOT NULL,
            remoteid TEXT, senderid TEXT, sendername TEXT, body TEXT NOT NULL,
            direction TEXT NOT NULL, type TEXT, status TEXT NOT NULL, timestamp INTEGER NOT NULL,
            attachmentid TEXT, telegramstatus TEXT, source TEXT, details TEXT,
            telegramtracked INTEGER DEFAULT 0, bodyformat TEXT, hidden INTEGER DEFAULT 0,
            revokestatus TEXT DEFAULT 'none', revokerequestid TEXT, revokedat INTEGER,
            revoketelegramstatus TEXT
        );
        INSERT INTO inbox (wxid, remoteid, senderid, sendername, body, direction, type, status, timestamp, attachmentid, telegramstatus, source, details, revokestatus, revoketelegramstatus)
        VALUES
            ('wxid_alice', '50001', 'wxid_self_demo', 'Self', 'sent from rs', 'outgoing', 'text', 'sent', 1700000300000, 'legacy-img-1', 'synced', '{}', '{"clientMsgId":"88001122","createTime":1700000300}', 'none', 'none'),
            ('wxid_alice', '50002', 'wxid_self_demo', 'Self', 'crashed inflight', 'outgoing', 'text', 'sending', 1700000301000, NULL, 'queued', '{}', '{}', 'revoking', 'syncing');

        CREATE TABLE media(id TEXT PRIMARY KEY,name TEXT,kind TEXT,mime TEXT,size INTEGER,digest TEXT);
        CREATE TABLE transcript_media(cacheKey TEXT PRIMARY KEY,attachmentId TEXT NOT NULL);
        INSERT INTO transcript_media VALUES ('k1', 'legacy-img-1');
        CREATE TABLE telegram_recalls(key TEXT PRIMARY KEY,status TEXT NOT NULL);
        INSERT INTO telegram_recalls VALUES ('r1', 'syncing');
    `)

    if (withUnflushedWal) {
        await execDb(db, `
            PRAGMA wal_autocheckpoint = 0;
            INSERT INTO bindings VALUES ('wxid_wal_rs', -1001009, NULL, 'WalFromRs', 0, 1, 0, '', 1700000200);
        `)
        const walPath = `${rsPath}-wal`
        const walBytes = fs.readFileSync(walPath)
        assert.ok(walBytes.length > 0, 'expected non-empty Rust WAL')
        const mainBytes = fs.readFileSync(rsPath)
        await closeDb(db)
        fs.writeFileSync(rsPath, mainBytes)
        fs.writeFileSync(walPath, walBytes)
    } else {
        await closeDb(db)
    }

    // Write a non-UUID PNG attachment file in storage/webui-media
    const mediaDir = path.join(storageDir, 'webui-media')
    fs.mkdirSync(mediaDir, {recursive: true})
    const pngBytes = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d])
    fs.writeFileSync(path.join(mediaDir, 'legacy-img-1'), pngBytes)

    // Write a Moments photo file in storage/moments/<sha256(account:target)>/9001-0.jpg
    const momentHash = crypto.createHash('sha256').update('wxid_self_demo:wxid_alice').digest('hex')
    const momentDir = path.join(storageDir, 'moments', momentHash)
    fs.mkdirSync(momentDir, {recursive: true})
    fs.writeFileSync(path.join(momentDir, '9001-0.jpg'), Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10]))
}

test('rs -> v6 auto-handoff exports unflushed WAL, preserves v6 columns, normalizes crashes, and skips repeat v6 startup', async t => {
    const storageDir = fs.mkdtempSync(path.join(os.tmpdir(), 'wechat2tg-v6-handoff-'))
    t.after(() => fs.rmSync(storageDir, {recursive: true, force: true}))

    // Pre-populate an existing v6 storage/db snapshot with v6-only metadata that MUST survive!
    const dbDir = path.join(storageDir, 'db')
    fs.mkdirSync(dbDir, {recursive: true})
    const wx2tgPath = path.join(dbDir, 'wx2tg.db')
    const v6Main = await openDb(wx2tgPath)
    await execDb(v6Main, `
        CREATE TABLE configuration (id INTEGER PRIMARY KEY, chatId INTEGER, botId INTEGER, forumTopicsMode TEXT, autoArchive INTEGER, language TEXT);
        INSERT INTO configuration VALUES (1, 123456, 999999, 'off', 0, 'zh-CN');
        CREATE TABLE app_settings (name TEXT PRIMARY KEY, value TEXT NOT NULL);
        CREATE TABLE blacklist (id INTEGER PRIMARY KEY AUTOINCREMENT, wxId TEXT UNIQUE, name TEXT, type INTEGER, note TEXT, source TEXT, createdAt INTEGER, updatedAt INTEGER);
        CREATE TABLE bind_group (
            id INTEGER PRIMARY KEY AUTOINCREMENT, chatId INTEGER, name TEXT, alias TEXT, wxId TEXT,
            avatarLink TEXT, avatarHash TEXT, avatarDHash TEXT, avatarNoticeIds TEXT, titleNoticeIds TEXT,
            type INTEGER, isReceive INTEGER, isForwardOthers INTEGER, preferStandalone INTEGER DEFAULT 0
        );
        INSERT INTO bind_group (chatId, name, alias, wxId, avatarNoticeIds, titleNoticeIds, type, isReceive, isForwardOthers)
        VALUES
            (-1001001, 'Alice Original Name', 'Old Alias', 'wxid_alice', '[11,12]', '[13]', 0, 1, 0),
            (-1007777, 'Deleted In Rust', NULL, 'wxid_old_deleted', NULL, NULL, 0, 1, 0);
        CREATE TABLE chat_forum (category TEXT PRIMARY KEY, chatId INTEGER, title TEXT DEFAULT '', creationStatus TEXT);
        CREATE TABLE chat_topic (
            wxId TEXT PRIMARY KEY, category TEXT, chatId INTEGER, threadId INTEGER, type INTEGER DEFAULT 0,
            name TEXT, alias TEXT, status TEXT, randomId TEXT, isReceive INTEGER, isForwardOthers INTEGER, migratedFromChatId INTEGER
        );
        CREATE TABLE official_account_topic (wxId TEXT PRIMARY KEY, chatId INTEGER, threadId INTEGER, name TEXT, status TEXT, randomId TEXT, isReceive INTEGER, isForwardOthers INTEGER);
        CREATE TABLE message (
            id INTEGER PRIMARY KEY AUTOINCREMENT, chatId INTEGER, threadId INTEGER, conversationWxId TEXT,
            wxMsgId TEXT, wxSenderId TEXT, content TEXT, tgBotMsgId INTEGER, type INTEGER, fhMsgId TEXT,
            source_text TEXT, source_type TEXT, sender TEXT, toWxid TEXT, msgId TEXT, createTime INTEGER
        );
    `)
    await closeDb(v6Main)

    const puppetPath = path.join(dbDir, 'puppet.db')
    const v6Puppet = await openDb(puppetPath)
    await execDb(v6Puppet, `
        CREATE TABLE config (id INTEGER PRIMARY KEY AUTOINCREMENT, uuid TEXT, wxid TEXT, deviceId TEXT, DeviceName TEXT, DeviceType TEXT);
        INSERT INTO config (uuid, wxid, deviceId, DeviceName, DeviceType) VALUES ('orig-uuid-1', 'wxid_self_demo', 'v6-dev-1', 'v6 iPad', 'ipad');
        CREATE TABLE contact (userName TEXT PRIMARY KEY, nickName TEXT, remark TEXT, alias TEXT, signature TEXT, bigHeadImgUrl TEXT, verifyFlag INTEGER, officialMenu TEXT);
        INSERT INTO contact VALUES ('wxid_alice', 'Alice Old', 'Old Remark', '', 'keep-my-signature', 'https://keep/old-head.jpg', 0, NULL);
        CREATE TABLE room (chatroomId TEXT PRIMARY KEY, nickName TEXT, remark TEXT, smallHeadImgUrl TEXT, chatRoomOwner TEXT);
        INSERT INTO room VALUES ('room1@chatroom', 'Dev Old', '', '', 'wxid_owner_keep');
    `)
    await closeDb(v6Puppet)

    const webPath = path.join(dbDir, 'webui-messages.db')
    const v6Web = await openDb(webPath)
    await execDb(v6Web, `
        CREATE TABLE inbox (
            id INTEGER PRIMARY KEY AUTOINCREMENT, requestId TEXT UNIQUE, wxId TEXT NOT NULL,
            remoteId TEXT, senderId TEXT, senderName TEXT, body TEXT NOT NULL,
            direction TEXT NOT NULL, type TEXT, status TEXT NOT NULL, timestamp INTEGER NOT NULL,
            attachmentId TEXT, telegramStatus TEXT DEFAULT 'none', source TEXT, details TEXT,
            telegramTracked INTEGER DEFAULT 0, bodyFormat TEXT DEFAULT 'plain', hidden INTEGER DEFAULT 0,
            revokeStatus TEXT DEFAULT 'none', revokeRequestId TEXT, revokedAt INTEGER,
            revokeTelegramStatus TEXT DEFAULT 'none'
        );
        CREATE TABLE media(id TEXT PRIMARY KEY,name TEXT,kind TEXT,mime TEXT,size INTEGER,digest TEXT);
        CREATE TABLE transcript_media(cacheKey TEXT PRIMARY KEY,attachmentId TEXT NOT NULL);
        CREATE TABLE telegram_recalls(key TEXT PRIMARY KEY,status TEXT NOT NULL);
    `)
    await closeDb(v6Web)

    await createSampleRustDb(storageDir, {withUnflushedWal: true})
    writeEngineState(storageDir, 'rs', 1)

    // 1. First Node v6 startup after Rust -> must auto-handoff!
    const res1 = await prepareNodeStartupHandoff({
        storageDir,
        env: {},
        skipLock: true,
        logger: {info: () => {}, warn: () => {}},
    })
    assert.equal(res1.status, 'migrated_from_rs')
    assert.equal(res1.generation, 2)
    assert.equal(res1.mode, 'categorized')
    assert.equal(res1.bindingsExported, 3)
    assert.equal(res1.inboxRows, 2)
    assert.ok(fs.existsSync(path.join(res1.backupDir, 'db', 'wx2tg.db')))
    assert.ok(fs.existsSync(path.join(res1.backupDir, 'wechat2tg.db')))

    const stateAfter = readEngineState(storageDir)
    assert.equal(stateAfter.active, 'v6')
    assert.equal(stateAfter.generation, 2)

    // Verify wx2tg.db exported state
    const checkMain = await openDb(wx2tgPath)
    try {
        const cfg = await getDb(checkMain, 'SELECT chatId, forumTopicsMode, autoArchive FROM configuration WHERE id=1')
        assert.equal(cfg.chatId, 123456)
        assert.equal(cfg.forumTopicsMode, 'categorized')
        assert.equal(cfg.autoArchive, 1)

        const alice = await getDb(checkMain, 'SELECT name, alias, avatarDHash, avatarNoticeIds, titleNoticeIds FROM bind_group WHERE wxId=?', ['wxid_alice'])
        assert.equal(alice.name, 'Alice Original Name')
        assert.equal(alice.alias, 'Ali Display')
        assert.equal(alice.avatarDHash, '0123456789abcdef')
        assert.equal(alice.avatarNoticeIds, '[11,12]')
        assert.equal(alice.titleNoticeIds, '[13]')

        const walBind = await getDb(checkMain, 'SELECT chatId, name, preferStandalone FROM bind_group WHERE wxId=?', ['wxid_wal_rs'])
        assert.equal(walBind.chatId, -1001009)
        assert.equal(walBind.name, 'WalFromRs')
        assert.equal(walBind.preferStandalone, 1)

        const retiredRow = await getDb(checkMain, 'SELECT * FROM bind_group WHERE wxId=?', ['wxid_old_deleted'])
        assert.equal(retiredRow, undefined)

        const topic = await getDb(checkMain, 'SELECT chatId, threadId, category, status FROM chat_topic WHERE wxId=?', ['gh_news'])
        assert.equal(topic.chatId, -100999000)
        assert.equal(topic.threadId, 42)
        assert.equal(topic.category, 'official')
        assert.equal(topic.status, 'ready')

        const forum = await getDb(checkMain, 'SELECT chatId, creationStatus FROM chat_forum WHERE category=?', ['official'])
        assert.equal(forum.chatId, -100999000)
        assert.equal(forum.creationStatus, 'ready')

        const receipt = await getDb(checkMain, 'SELECT conversationWxId, wxMsgId, msgId, createTime, content FROM message WHERE chatId=? AND tgBotMsgId=?', [-1001001, 777])
        assert.equal(receipt.conversationWxId, 'wxid_alice')
        assert.equal(receipt.wxMsgId, '50001')
        assert.equal(receipt.msgId, '88001122')
        assert.equal(receipt.createTime, 1700000300)
        assert.equal(receipt.content, 'sent from rs')

        const bl = await allDb(checkMain, 'SELECT wxId FROM blacklist')
        assert.equal(bl.length, 1)
        assert.equal(bl[0].wxId, 'wxid_spam')
    } finally {
        await closeDb(checkMain)
    }

    // Verify webui-messages.db exported state (statuses, revoke info, UUIDv5 media alias)
    const checkWeb = await openDb(webPath)
    try {
        const rows = await allDb(checkWeb, 'SELECT remoteId, status, telegramStatus, revokeStatus, revokeTelegramStatus, timestamp, attachmentId, source FROM inbox ORDER BY id')
        assert.equal(rows.length, 2)
        assert.equal(rows[0].status, 'submitted')
        assert.equal(rows[0].timestamp, 1700000300)
        assert.match(rows[0].attachmentId, /^[a-f0-9-]{36}$/)
        assert.ok(fs.existsSync(path.join(storageDir, 'webui-media', rows[0].attachmentId)))
        const srcJson = JSON.parse(rows[0].source)
        assert.equal(srcJson.ClientMsgId, '88001122')
        assert.equal(srcJson.CreateTime, 1700000300)

        assert.equal(rows[1].status, 'unknown')
        assert.equal(rows[1].telegramStatus, 'unknown')
        assert.equal(rows[1].revokeStatus, 'unknown')
        assert.equal(rows[1].revokeTelegramStatus, 'unknown')

        const mediaRow = await getDb(checkWeb, 'SELECT id, kind, mime, size FROM media WHERE id=?', [rows[0].attachmentId])
        assert.equal(mediaRow.kind, 'image')
        assert.equal(mediaRow.mime, 'image/png')
        assert.equal(mediaRow.size, 12)

        const tm = await getDb(checkWeb, 'SELECT attachmentId FROM transcript_media WHERE cacheKey=?', ['k1'])
        assert.equal(tm.attachmentId, rows[0].attachmentId)

        const recall = await getDb(checkWeb, 'SELECT status FROM telegram_recalls WHERE key=?', ['r1'])
        assert.equal(recall.status, 'unknown')
    } finally {
        await closeDb(checkWeb)
    }

    // Verify puppet.db preserved v6-only columns while updating directory + officialMenu
    const checkPuppet = await openDb(puppetPath)
    try {
        const cfg = await getDb(checkPuppet, 'SELECT uuid, wxid, deviceId FROM config LIMIT 1')
        assert.equal(cfg.uuid, 'orig-uuid-1')
        assert.equal(cfg.deviceId, 'v6-dev-1')

        const alice = await getDb(checkPuppet, 'SELECT nickName, remark, signature, bigHeadImgUrl FROM contact WHERE userName=?', ['wxid_alice'])
        assert.equal(alice.nickName, 'Alice Updated')
        assert.equal(alice.remark, 'Ali Remark')
        assert.equal(alice.signature, 'keep-my-signature')
        assert.equal(alice.bigHeadImgUrl, 'https://keep/old-head.jpg')

        const news = await getDb(checkPuppet, 'SELECT nickName, officialMenu FROM contact WHERE userName=?', ['gh_news'])
        assert.equal(news.nickName, 'Daily News')
        assert.equal(news.officialMenu, '{"button":[]}')

        const room = await getDb(checkPuppet, 'SELECT nickName, chatRoomOwner FROM room WHERE chatroomId=?', ['room1@chatroom'])
        assert.equal(room.nickName, 'Dev Group RS')
        assert.equal(room.chatRoomOwner, 'wxid_owner_keep')
    } finally {
        await closeDb(checkPuppet)
    }

    // Verify moments.db exported with base64 photo
    const momentsPath = path.join(dbDir, 'moments.db')
    assert.ok(fs.existsSync(momentsPath))
    const checkMoments = await openDb(momentsPath)
    try {
        const mc = await getDb(checkMoments, 'SELECT enabled, name FROM moments_contacts WHERE target=?', ['wxid_alice'])
        assert.equal(mc.enabled, 1)
        const mp = await getDb(checkMoments, 'SELECT images, published FROM moments_posts WHERE target=? AND id=?', ['wxid_alice', '9001'])
        assert.equal(mp.published, 1700000200)
        assert.equal(JSON.parse(mp.images).length, 1)
    } finally {
        await closeDb(checkMoments)
    }

    // 2. Subsequent Node v6 startup -> already_v6 (no rewrite)
    const res2 = await prepareNodeStartupHandoff({
        storageDir,
        env: {},
        skipLock: true,
        logger: {info: () => {}, warn: () => {}},
    })
    assert.equal(res2.status, 'already_v6')
    assert.equal(res2.generation, 2)
})

test('rs -> v6 auto-handoff bootstraps storage/db from scratch for a fresh Rust-only storage directory', async t => {
    const storageDir = fs.mkdtempSync(path.join(os.tmpdir(), 'wechat2tg-rs-only-'))
    t.after(() => fs.rmSync(storageDir, {recursive: true, force: true}))

    await createSampleRustDb(storageDir, {withUnflushedWal: false})
    // No .engine-state.json and no storage/db/ at all!
    const res = await prepareNodeStartupHandoff({
        storageDir,
        env: {},
        skipLock: true,
        logger: {info: () => {}, warn: () => {}},
    })
    assert.equal(res.status, 'migrated_from_rs')
    assert.equal(res.generation, 1)
    assert.ok(fs.existsSync(path.join(storageDir, ENGINE_STATE_FILE)))
    assert.ok(fs.existsSync(path.join(storageDir, 'db', 'wx2tg.db')))
    assert.ok(fs.existsSync(path.join(storageDir, 'db', 'webui-messages.db')))
    assert.ok(fs.existsSync(path.join(storageDir, 'db', 'puppet.db')))

    const pDb = await openDb(path.join(storageDir, 'db', 'puppet.db'))
    try {
        const cfg = await getDb(pDb, 'SELECT wxid, deviceId, DeviceType FROM config LIMIT 1')
        assert.equal(cfg.wxid, 'wxid_self_demo')
        assert.equal(cfg.deviceId, 'dev-rs-1')
        assert.equal(cfg.DeviceType, 'ipad')
    } finally {
        await closeDb(pDb)
    }
})
