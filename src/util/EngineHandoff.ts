import crypto from 'node:crypto'
import {spawn, type ChildProcess} from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import sqlite3 from 'sqlite3'
import {botPostgresDsn} from '../DatabaseOptions'

export const ENGINE_STATE_FILE = '.engine-state.json'
const LEGACY_SWITCH_LEDGER = '.wechat2tg-switch-v1.json'
const BACKUP_DIR_NAME = '.handoff-backups'
const MAX_BACKUPS = 3
const RS_DB_NAME = 'wechat2tg.db'
const V6_DB_FILES = [
    'wx2tg.db',
    'webui-messages.db',
    'puppet.db',
    'telegram-outbox.db',
    'red-packets.db',
    'transfers.db',
    'moments.db',
] as const
const ROUTE_TABLES = ['bind_group', 'chat_topic', 'official_account_topic'] as const
const MODIFIABLE_TABLES = ['configuration', 'app_settings', 'blacklist'] as const
const VALID_FORUM_MODES = new Set(['off', 'official_only', 'categorized', 'unified'])
const UUID_OID_NAMESPACE = Buffer.from('6ba7b8129dad11d180b400c04fd430c8', 'hex')
const SAFE_ATTACHMENT_RE = /^[A-Za-z0-9_.-]{1,160}$/
const UUID_RE = /^[a-f0-9-]{36}$/

export interface EngineState {
    version: number
    active: 'v6' | 'rs'
    generation: number
    updatedAt: number
}

export interface ConsumerLockHandle {
    lockPath: string
    release: () => void
}

export type NodeHandoffResult =
    | {status: 'not_applicable'}
    | {status: 'disabled'; lock?: ConsumerLockHandle}
    | {status: 'already_v6'; generation: number; lock?: ConsumerLockHandle}
    | {
        status: 'migrated_from_rs'
        generation: number
        mode: string
        bindingsExported: number
        inboxRows: number
        backupDir: string
        lock?: ConsumerLockHandle
    }

export interface NodeHandoffOptions {
    storageDir?: string
    env?: NodeJS.ProcessEnv
    skipLock?: boolean
    logger?: {info?: (msg: string) => void; warn?: (msg: string) => void}
}

interface ActiveRoute {
    chatId: number
    topicId: number | null
    enabled: number
    forwardOthers: number
    title: string
    isRoom: number
    avatarHash: string
}

interface RouteTuple {
    chatId: number
    topicId: number | null
    enabled: number
    forwardOthers: number
}

let activeProcessLock: ConsumerLockHandle | undefined

class SqlDb {
    private readonly db: sqlite3.Database

    private constructor(db: sqlite3.Database) {
        this.db = db
    }

    static open(filePath: string, mode = sqlite3.OPEN_READWRITE | sqlite3.OPEN_CREATE): Promise<SqlDb> {
        return new Promise((resolve, reject) => {
            const db = new sqlite3.Database(filePath, mode, error => {
                if (error) return reject(error)
                resolve(new SqlDb(db))
            })
        })
    }

    exec(sql: string): Promise<void> {
        return new Promise((resolve, reject) => {
            this.db.exec(sql, error => (error ? reject(error) : resolve()))
        })
    }

    run(sql: string, params: unknown[] = []): Promise<void> {
        return new Promise((resolve, reject) => {
            this.db.run(sql, params, error => (error ? reject(error) : resolve()))
        })
    }

    get<T = Record<string, unknown>>(sql: string, params: unknown[] = []): Promise<T | undefined> {
        return new Promise((resolve, reject) => {
            this.db.get(sql, params, (error, row) => (error ? reject(error) : resolve(row as T | undefined)))
        })
    }

    all<T = Record<string, unknown>>(sql: string, params: unknown[] = []): Promise<T[]> {
        return new Promise((resolve, reject) => {
            this.db.all(sql, params, (error, rows) => (error ? reject(error) : resolve((rows ?? []) as T[])))
        })
    }

    close(): Promise<void> {
        return new Promise((resolve, reject) => {
            this.db.close(error => (error ? reject(error) : resolve()))
        })
    }
}

function isTruthyEnv(value: string | undefined): boolean {
    if (!value) return false
    return ['1', 'true', 'yes', 'on'].includes(value.trim().toLowerCase())
}

function seconds(stamp: unknown): number {
    const num = Number(stamp ?? 0)
    if (!Number.isFinite(num) || num <= 0) return 0
    return num > 100_000_000_000 ? Math.trunc(num / 1000) : Math.trunc(num)
}

function sha256File(filePath: string): string {
    const hash = crypto.createHash('sha256')
    hash.update(fs.readFileSync(filePath))
    return hash.digest('hex')
}

function uuidv5Oid(name: string): string {
    const hash = crypto.createHash('sha1')
    hash.update(UUID_OID_NAMESPACE)
    hash.update(Buffer.from(name, 'utf8'))
    const bytes = hash.digest().subarray(0, 16)
    bytes[6] = (bytes[6] & 0x0f) | 0x50
    bytes[8] = (bytes[8] & 0x3f) | 0x80
    const hex = bytes.toString('hex')
    return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20, 32)}`
}

function randomSigned63BitId(): string {
    const buf = crypto.randomBytes(8)
    const val = buf.readBigUInt64BE(0) & ((1n << 63n) - 1n)
    return (val === 0n ? 1n : val).toString()
}

function safeAttachmentId(key: unknown): key is string {
    return typeof key === 'string' && SAFE_ATTACHMENT_RE.test(key) && !key.includes('..') && key !== '.'
}

function copySqliteWithSidecars(srcDb: string, dstDb: string): void {
    fs.mkdirSync(path.dirname(dstDb), {recursive: true})
    fs.copyFileSync(srcDb, dstDb)
    for (const suffix of ['-wal', '-shm', '-journal']) {
        const srcSide = `${srcDb}${suffix}`
        if (fs.existsSync(srcSide) && fs.statSync(srcSide).isFile()) {
            fs.copyFileSync(srcSide, `${dstDb}${suffix}`)
        }
    }
}

function removeSqliteSidecars(dbPath: string): void {
    for (const suffix of ['-wal', '-shm', '-journal']) {
        try {
            fs.unlinkSync(`${dbPath}${suffix}`)
        } catch {
            // ignore missing sidecars
        }
    }
}

function atomicReplaceFile(srcPath: string, dstPath: string): void {
    fs.mkdirSync(path.dirname(dstPath), {recursive: true})
    try {
        fs.renameSync(srcPath, dstPath)
        return
    } catch {
        // Windows / cross-device fallback: replace via same-directory temp file
    }
    const tmpDst = `${dstPath}.handoff-${process.pid}-${Date.now()}.tmp`
    fs.copyFileSync(srcPath, tmpDst)
    try {
        if (fs.existsSync(dstPath)) {
            fs.unlinkSync(dstPath)
        }
        fs.renameSync(tmpDst, dstPath)
    } catch (error) {
        try {
            fs.unlinkSync(tmpDst)
        } catch {
            // ignore cleanup failure
        }
        throw error
    }
}

function pruneBackups(backupRoot: string, keep: number): void {
    if (!fs.existsSync(backupRoot)) return
    const dirs = fs.readdirSync(backupRoot, {withFileTypes: true})
        .filter(entry => entry.isDirectory())
        .map(entry => entry.name)
        .sort()
    while (dirs.length > keep) {
        const oldest = dirs.shift()!
        fs.rmSync(path.join(backupRoot, oldest), {recursive: true, force: true})
    }
}

function backupBeforeHandoff(storageDir: string, rsDbPath: string): string {
    const backupRoot = path.join(storageDir, BACKUP_DIR_NAME)
    fs.mkdirSync(backupRoot, {recursive: true})
    const now = new Date()
    const ts = `${now.getUTCFullYear()}${String(now.getUTCMonth() + 1).padStart(2, '0')}${String(now.getUTCDate()).padStart(2, '0')}-${String(now.getUTCHours()).padStart(2, '0')}${String(now.getUTCMinutes()).padStart(2, '0')}${String(now.getUTCSeconds()).padStart(2, '0')}-${String(now.getUTCMilliseconds()).padStart(3, '0')}`
    const backupDir = path.join(backupRoot, `rs-to-v6-${ts}`)
    const backupV6Dir = path.join(backupDir, 'db')
    fs.mkdirSync(backupV6Dir, {recursive: true})
    const v6Dir = path.join(storageDir, 'db')
    for (const name of V6_DB_FILES) {
        const src = path.join(v6Dir, name)
        if (fs.existsSync(src) && fs.statSync(src).isFile()) {
            copySqliteWithSidecars(src, path.join(backupV6Dir, name))
        }
    }
    if (fs.existsSync(rsDbPath) && fs.statSync(rsDbPath).size > 0) {
        copySqliteWithSidecars(rsDbPath, path.join(backupDir, RS_DB_NAME))
    }
    pruneBackups(backupRoot, MAX_BACKUPS)
    return backupDir
}

export function readEngineState(storageDir: string): EngineState | null {
    for (const candidate of [ENGINE_STATE_FILE, LEGACY_SWITCH_LEDGER]) {
        const filePath = path.join(storageDir, candidate)
        if (!fs.existsSync(filePath)) continue
        try {
            const parsed = JSON.parse(fs.readFileSync(filePath, 'utf8')) as Partial<EngineState>
            if (parsed.active !== 'v6' && parsed.active !== 'rs') continue
            return {
                version: typeof parsed.version === 'number' ? parsed.version : 1,
                active: parsed.active,
                generation: typeof parsed.generation === 'number' && Number.isFinite(parsed.generation) ? parsed.generation : 0,
                updatedAt: typeof parsed.updatedAt === 'number' && Number.isFinite(parsed.updatedAt) ? parsed.updatedAt : 0,
            }
        } catch {
            // ignore corrupt candidate and fall through
        }
    }
    return null
}

export function writeEngineState(storageDir: string, active: 'v6' | 'rs', generation: number): void {
    fs.mkdirSync(storageDir, {recursive: true})
    const payload: EngineState = {
        version: 1,
        active,
        generation,
        updatedAt: Math.floor(Date.now() / 1000),
    }
    const target = path.join(storageDir, ENGINE_STATE_FILE)
    const tmp = path.join(storageDir, `${ENGINE_STATE_FILE}.${process.pid}.${Date.now()}.tmp`)
    fs.writeFileSync(tmp, JSON.stringify(payload, null, 2), 'utf8')
    atomicReplaceFile(tmp, target)
}

/**
 * Acquires the shared exclusive OS consumer lock `<storage>/wechat2tg.db.consumer.lock`
 * using POSIX `flock -n` on Unix (interoperable with Rust `File::try_lock()`).
 * On Windows, returns a graceful no-op lock handle.
 */
export async function acquireConsumerLock(
    storageDir: string,
    logger?: {warn?: (msg: string) => void},
): Promise<ConsumerLockHandle> {
    const resolvedDir = path.resolve(storageDir)
    fs.mkdirSync(resolvedDir, {recursive: true})
    const realDir = fs.realpathSync(resolvedDir)
    const lockPath = path.join(realDir, `${RS_DB_NAME}.consumer.lock`)

    if (process.platform === 'win32') {
        return {lockPath, release: () => {}}
    }

    return new Promise((resolve, reject) => {
        let settled = false
        let released = false
        let child: ChildProcess
        try {
            child = spawn('flock', ['-n', lockPath, 'sh', '-c', 'printf "LOCKED\\n"; exec cat'], {
                stdio: ['pipe', 'pipe', 'pipe'],
            })
        } catch (error) {
            logger?.warn?.(`[EngineHandoff] flock unavailable (${String(error)}); continuing without POSIX file lock`)
            return resolve({lockPath, release: () => {}})
        }

        const release = () => {
            if (released) return
            released = true
            try {
                child.stdin?.end()
            } catch {
                // ignore
            }
            try {
                child.kill('SIGTERM')
            } catch {
                // ignore
            }
        }

        let stdoutBuf = ''
        let stderrBuf = ''
        child.stdout?.on('data', (chunk: Buffer | string) => {
            stdoutBuf += chunk.toString()
            if (!settled && stdoutBuf.includes('LOCKED')) {
                settled = true
                // Keep pipe open until process exit or release(), without blocking clean event-loop exit.
                child.unref()
                ;(child.stdin as unknown as {unref?: () => void})?.unref?.()
                ;(child.stdout as unknown as {unref?: () => void})?.unref?.()
                ;(child.stderr as unknown as {unref?: () => void})?.unref?.()
                process.once('exit', release)
                resolve({lockPath, release})
            }
        })
        child.stderr?.on('data', (chunk: Buffer | string) => {
            stderrBuf += chunk.toString()
        })
        child.once('error', (error: NodeJS.ErrnoException) => {
            if (settled) return
            settled = true
            if (error.code === 'ENOENT') {
                logger?.warn?.('[EngineHandoff] flock binary not found; continuing without POSIX file lock')
                resolve({lockPath, release: () => {}})
            } else {
                reject(error)
            }
        })
        child.once('exit', code => {
            if (settled) return
            settled = true
            const detail = stderrBuf.trim()
            reject(Object.assign(new Error(
                `另一个 wechat2tg (v6 或 Rust) 实例正在占用当前存储目录 (${lockPath})，请先停止旧容器后再启动。`
                + (detail ? ` [${detail}]` : ` [exit=${code ?? 'null'}]`),
            ), {code: 'ENGINE_CONSUMER_LOCKED'}))
        })
    })
}

async function checkpointSqliteFile(dbPath: string): Promise<void> {
    const db = await SqlDb.open(dbPath, sqlite3.OPEN_READWRITE)
    try {
        await db.exec('PRAGMA busy_timeout=5000;')
        const row = await db.get<{busy?: number}>('PRAGMA wal_checkpoint(TRUNCATE)')
        if (row && Number(row.busy ?? 0) !== 0) {
            throw new Error(`SQLite checkpoint busy on ${dbPath} (另一个进程仍在占用数据库)`)
        }
        await db.exec('PRAGMA journal_mode=DELETE;')
    } finally {
        await db.close()
    }
    removeSqliteSidecars(dbPath)
}

async function tableExists(db: SqlDb, name: string, schema = 'main'): Promise<boolean> {
    const row = await db.get<{ok?: number}>(
        `SELECT 1 AS ok FROM ${schema}.sqlite_master WHERE type='table' AND name=?`,
        [name],
    )
    return Boolean(row?.ok)
}

async function tableCols(db: SqlDb, table: string, schema = 'main'): Promise<Map<string, string>> {
    const rows = await db.all<{name: string}>(`PRAGMA ${schema}.table_info("${table}")`)
    const map = new Map<string, string>()
    for (const row of rows) {
        map.set(row.name.toLowerCase(), row.name)
    }
    return map
}

async function scalar<T = unknown>(db: SqlDb, sql: string, params: unknown[] = []): Promise<T | undefined> {
    const row = await db.get<Record<string, unknown>>(sql, params)
    if (!row) return undefined
    const keys = Object.keys(row)
    return keys.length > 0 ? (row[keys[0]] as T) : undefined
}

async function overwriteProjection(db: SqlDb, table: string, srcSchema: string, srcTable = table): Promise<void> {
    const dstCols = await tableCols(db, table, 'main')
    const srcCols = await tableCols(db, srcTable, srcSchema)
    const shared = [...dstCols.keys()]
        .filter(k => srcCols.has(k) && /^[a-z0-9_]+$/i.test(k))
        .sort()
    if (shared.length === 0) {
        throw new Error(`表 ${table} 缺少兼容列，无法自动切换`)
    }
    const dstNames = shared.map(k => `"${dstCols.get(k)!}"`).join(',')
    const srcNames = shared.map(k => `"${srcCols.get(k)!}"`).join(',')
    await db.run(`DELETE FROM main."${table}"`)
    await db.run(`INSERT INTO main."${table}" (${dstNames}) SELECT ${srcNames} FROM ${srcSchema}."${srcTable}"`)
}

async function putRow(
    db: SqlDb,
    table: string,
    keys: Record<string, unknown>,
    values: Record<string, unknown>,
): Promise<void> {
    const columns = await tableCols(db, table, 'main')
    const keyEntries: Array<[string, unknown]> = []
    for (const [k, v] of Object.entries(keys)) {
        const real = columns.get(k.toLowerCase())
        if (!real) throw new Error(`v6 表 ${table} 缺少主键列 ${k}`)
        keyEntries.push([real, v])
    }
    const valEntries: Array<[string, unknown]> = []
    for (const [k, v] of Object.entries(values)) {
        const real = columns.get(k.toLowerCase())
        if (real) valEntries.push([real, v])
    }
    const whereClause = keyEntries.map(([k]) => `"${k}"=?`).join(' AND ')
    const keyParams = keyEntries.map(([, v]) => v)
    const existing = await scalar<number>(db, `SELECT 1 FROM "${table}" WHERE ${whereClause}`, keyParams)
    if (existing) {
        if (valEntries.length > 0) {
            const setClause = valEntries.map(([k]) => `"${k}"=?`).join(',')
            await db.run(
                `UPDATE "${table}" SET ${setClause} WHERE ${whereClause}`,
                [...valEntries.map(([, v]) => v), ...keyParams],
            )
        }
    } else {
        const merged = new Map<string, unknown>()
        for (const [k, v] of valEntries) merged.set(k, v)
        for (const [k, v] of keyEntries) merged.set(k, v)
        const names = [...merged.keys()].map(k => `"${k}"`).join(',')
        const placeholders = [...merged.keys()].map(() => '?').join(',')
        await db.run(
            `INSERT INTO "${table}" (${names}) VALUES (${placeholders})`,
            [...merged.values()],
        )
    }
}

async function ensureBootstrapMainSchema(dbPath: string): Promise<void> {
    const db = await SqlDb.open(dbPath)
    try {
        await db.exec(`
            CREATE TABLE IF NOT EXISTS "configuration" (
                "id" integer PRIMARY KEY NOT NULL,
                "chatId" bigint NOT NULL DEFAULT (0),
                "botId" bigint NOT NULL DEFAULT (0),
                "compression" boolean NOT NULL DEFAULT (1),
                "useFileHelper" boolean NOT NULL DEFAULT (1),
                "receivePublicAccount" boolean NOT NULL DEFAULT (1),
                "emojiPicture" boolean NOT NULL DEFAULT (0),
                "selfMessage" boolean NOT NULL DEFAULT (1),
                "syncWechat" boolean NOT NULL DEFAULT (1),
                "deleteAvatarNotices" boolean NOT NULL DEFAULT (0),
                "deleteTitleNotices" boolean NOT NULL DEFAULT (0),
                "autoTranscript" boolean NOT NULL DEFAULT (1),
                "botUiEmoji" boolean NOT NULL DEFAULT (1),
                "collapseConsecutiveSender" boolean NOT NULL DEFAULT (1),
                "autoArchive" boolean NOT NULL DEFAULT (0),
                "forumTopicsMode" text NOT NULL DEFAULT ('off'),
                "onboardingCompleted" boolean NOT NULL DEFAULT (0),
                "onlyReceiveOfficialNotify" boolean NOT NULL DEFAULT (0),
                "language" varchar NOT NULL DEFAULT ('zh-CN'),
                "aiContextLimit" integer NOT NULL DEFAULT (20)
            );
            CREATE TABLE IF NOT EXISTS "app_settings" (
                "name" TEXT PRIMARY KEY NOT NULL,
                "value" TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS "blacklist" (
                "id" integer PRIMARY KEY AUTOINCREMENT NOT NULL,
                "wxId" varchar NOT NULL UNIQUE,
                "name" varchar NOT NULL DEFAULT (''),
                "type" integer NOT NULL DEFAULT (0),
                "note" varchar NOT NULL DEFAULT (''),
                "source" varchar NOT NULL DEFAULT ('manual'),
                "createdAt" bigint NOT NULL DEFAULT (0),
                "updatedAt" bigint NOT NULL DEFAULT (0)
            );
            CREATE TABLE IF NOT EXISTS "bind_group" (
                "id" integer PRIMARY KEY AUTOINCREMENT NOT NULL,
                "chatId" bigint NOT NULL,
                "name" varchar NOT NULL,
                "alias" varchar,
                "wxId" varchar NOT NULL,
                "avatarLink" varchar,
                "avatarHash" varchar,
                "avatarDHash" varchar,
                "avatarNoticeIds" varchar,
                "titleNoticeIds" varchar,
                "type" integer NOT NULL,
                "isReceive" boolean NOT NULL DEFAULT (1),
                "isForwardOthers" boolean NOT NULL DEFAULT (0),
                "preferStandalone" boolean NOT NULL DEFAULT (0)
            );
            CREATE INDEX IF NOT EXISTS "idx_bind_group_chat_id" ON "bind_group" ("chatId");
            CREATE INDEX IF NOT EXISTS "idx_bind_group_wx_id" ON "bind_group" ("wxId");
            CREATE TABLE IF NOT EXISTS "chat_forum" (
                "category" text PRIMARY KEY NOT NULL,
                "chatId" bigint,
                "title" text NOT NULL DEFAULT (''),
                "creationStatus" text NOT NULL DEFAULT ('creating')
            );
            CREATE TABLE IF NOT EXISTS "chat_topic" (
                "wxId" text PRIMARY KEY NOT NULL,
                "category" text NOT NULL DEFAULT ('unified'),
                "chatId" bigint NOT NULL,
                "threadId" integer,
                "type" integer NOT NULL DEFAULT (0),
                "name" text NOT NULL,
                "alias" text,
                "avatarLink" text,
                "status" text NOT NULL DEFAULT ('creating'),
                "randomId" text NOT NULL,
                "isReceive" boolean NOT NULL DEFAULT (1),
                "isForwardOthers" boolean NOT NULL DEFAULT (0),
                "migratedFromChatId" bigint,
                "migratedLastMsgId" integer NOT NULL DEFAULT (0),
                "topicLastSyncedMsgId" integer NOT NULL DEFAULT (0),
                "legacyAnchorMsgId" integer,
                "migrationStatus" text NOT NULL DEFAULT ('none')
            );
            CREATE UNIQUE INDEX IF NOT EXISTS "IDX_chat_topic_destination" ON "chat_topic" ("chatId", "threadId");
            CREATE INDEX IF NOT EXISTS "IDX_chat_topic_chat_id" ON "chat_topic" ("chatId");
            CREATE TABLE IF NOT EXISTS "official_account_forum" (
                "id" integer PRIMARY KEY NOT NULL,
                "chatId" bigint,
                "creationStatus" text NOT NULL DEFAULT ('creating')
            );
            CREATE TABLE IF NOT EXISTS "official_account_topic" (
                "wxId" text PRIMARY KEY NOT NULL,
                "chatId" bigint NOT NULL,
                "threadId" integer,
                "name" text NOT NULL,
                "status" text NOT NULL DEFAULT ('creating'),
                "randomId" text NOT NULL,
                "isReceive" boolean NOT NULL DEFAULT (1),
                "isForwardOthers" boolean NOT NULL DEFAULT (0)
            );
            CREATE UNIQUE INDEX IF NOT EXISTS "IDX_official_account_topic_destination" ON "official_account_topic" ("chatId", "threadId");
            CREATE TABLE IF NOT EXISTS "message" (
                "id" integer PRIMARY KEY AUTOINCREMENT NOT NULL,
                "chatId" bigint NOT NULL DEFAULT (0),
                "threadId" integer,
                "conversationWxId" varchar,
                "wxMsgId" varchar NOT NULL DEFAULT ('0'),
                "wxSenderId" varchar DEFAULT (''),
                "content" varchar DEFAULT (''),
                "tgBotMsgId" integer DEFAULT (0),
                "type" integer DEFAULT (0),
                "fhMsgId" varchar DEFAULT (''),
                "source_text" varchar DEFAULT (''),
                "source_type" varchar,
                "sender" varchar DEFAULT (''),
                "toWxid" varchar,
                "msgId" varchar,
                "createTime" bigint
            );
            CREATE INDEX IF NOT EXISTS "idx_message_chat_history" ON "message" ("chatId", "id");
            CREATE INDEX IF NOT EXISTS "idx_message_topic_history" ON "message" ("chatId", "threadId", "id");
            CREATE INDEX IF NOT EXISTS "idx_message_wechat_receipt" ON "message" ("wxMsgId", "tgBotMsgId");
            CREATE INDEX IF NOT EXISTS "idx_message_bot_lookup" ON "message" ("chatId", "tgBotMsgId");
            CREATE INDEX IF NOT EXISTS "idx_message_create_time" ON "message" ("createTime");
        `)
    } finally {
        await db.close()
    }
}

async function ensureBootstrapWebSchema(dbPath: string): Promise<void> {
    const db = await SqlDb.open(dbPath)
    try {
        await db.exec(`
            CREATE TABLE IF NOT EXISTS inbox (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                requestId TEXT UNIQUE,
                wxId TEXT NOT NULL,
                remoteId TEXT,
                senderId TEXT,
                senderName TEXT,
                body TEXT NOT NULL,
                direction TEXT NOT NULL,
                type TEXT,
                status TEXT NOT NULL,
                timestamp INTEGER NOT NULL,
                attachmentId TEXT,
                telegramStatus TEXT DEFAULT 'none',
                source TEXT,
                details TEXT,
                telegramTracked INTEGER DEFAULT 0,
                bodyFormat TEXT DEFAULT 'plain',
                hidden INTEGER DEFAULT 0,
                revokeStatus TEXT DEFAULT 'none',
                revokeRequestId TEXT,
                revokedAt INTEGER,
                revokeTelegramStatus TEXT DEFAULT 'none',
                UNIQUE(wxId, remoteId)
            );
            CREATE INDEX IF NOT EXISTS inbox_conversation ON inbox(wxId, id);
            CREATE INDEX IF NOT EXISTS inbox_chronology ON inbox(wxId, timestamp, id);
            CREATE INDEX IF NOT EXISTS inbox_remote ON inbox(remoteId);
            CREATE UNIQUE INDEX IF NOT EXISTS inbox_revoke_request ON inbox(revokeRequestId);
            CREATE TABLE IF NOT EXISTS media(id TEXT PRIMARY KEY,name TEXT,kind TEXT,mime TEXT,size INTEGER,digest TEXT);
            CREATE TABLE IF NOT EXISTS transcript_media(cacheKey TEXT PRIMARY KEY,attachmentId TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS telegram_recalls(key TEXT PRIMARY KEY,status TEXT NOT NULL);
        `)
    } finally {
        await db.close()
    }
}

async function ensureBootstrapPuppetSchema(dbPath: string): Promise<void> {
    const db = await SqlDb.open(dbPath)
    try {
        await db.exec(`
            CREATE TABLE IF NOT EXISTS "config" (
                "id" integer PRIMARY KEY AUTOINCREMENT NOT NULL,
                "uuid" varchar,
                "wxid" varchar,
                "deviceId" varchar,
                "DeviceName" varchar,
                "DeviceType" varchar
            );
            CREATE TABLE IF NOT EXISTS "contact" (
                "userName" text PRIMARY KEY NOT NULL,
                "nickName" text,
                "pyInitial" text,
                "quanPin" text,
                "sex" integer,
                "verifyFlag" integer,
                "serviceType" integer,
                "officialMenu" text,
                "remark" text,
                "remarkPyInitial" text,
                "remarkQuanPin" text,
                "signature" text,
                "alias" text,
                "snsBgImg" text,
                "country" text,
                "bigHeadImgUrl" text,
                "smallHeadImgUrl" text,
                "description" text,
                "cardImgUrl" text,
                "labelList" text,
                "province" text,
                "city" text,
                "phoneNumList" text
            );
            CREATE TABLE IF NOT EXISTS "room" (
                "chatroomId" text PRIMARY KEY NOT NULL,
                "nickName" text,
                "pyInitial" text,
                "quanPin" text,
                "sex" integer,
                "remark" text,
                "remarkPyInitial" text,
                "remarkQuanPin" text,
                "chatRoomNotify" integer,
                "chatRoomOwner" text,
                "smallHeadImgUrl" text,
                "memberList" text
            );
        `)
    } finally {
        await db.close()
    }
}

async function computeV6Routes(db: SqlDb, mode: string): Promise<Map<string, RouteTuple>> {
    const candidates = new Map<string, {score: number; route: RouteTuple}>()
    const priorities: Array<[typeof ROUTE_TABLES[number], number]> = [
        ['bind_group', 1],
        ['chat_topic', 3],
        ['official_account_topic', 2],
    ]
    for (const [table, priority] of priorities) {
        if (!(await tableExists(db, table)) || (mode === 'off' && priority > 1)) continue
        const rows = await db.all<Record<string, unknown>>(`SELECT * FROM "${table}"`)
        for (const raw of rows) {
            const lower: Record<string, unknown> = {}
            for (const [k, v] of Object.entries(raw)) lower[k.toLowerCase()] = v
            const key = String(lower.wxid ?? '')
            const chat = Number(lower.chatid ?? 0)
            if (!key || !chat) continue
            const topicRaw = lower.threadid
            const topic = topicRaw === null || topicRaw === undefined ? null : Number(topicRaw)
            if (priority > 1) {
                if (!topic || topic <= 1 || lower.status !== 'ready') continue
                if (
                    mode === 'official_only'
                    && priority === 3
                    && (lower.category !== 'official' || Number(lower.type ?? 0) !== 0 || key.endsWith('@openim'))
                ) {
                    continue
                }
            }
            const score = Number(lower.preferstandalone ?? 0) ? 4 : priority
            const existing = candidates.get(key)
            if (existing && existing.score > score) continue
            candidates.set(key, {
                score,
                route: {
                    chatId: chat,
                    topicId: topic,
                    enabled: Number(lower.isreceive ?? 1),
                    forwardOthers: Number(lower.isforwardothers ?? 0),
                },
            })
        }
    }
    const result = new Map<string, RouteTuple>()
    for (const [k, v] of candidates.entries()) result.set(k, v.route)
    return result
}

async function resolveEffectiveForumMode(
    db: SqlDb,
    expected: Map<string, ActiveRoute>,
    env: NodeJS.ProcessEnv,
): Promise<string> {
    const envForum = env.FORUM_TOPICS_MODE?.trim().toLowerCase()
    if (envForum && VALID_FORUM_MODES.has(envForum)) return envForum

    let savedEnvMap: Record<string, string> = {}
    if (await tableExists(db, 'app_settings')) {
        const rawEnvJson = await scalar<string>(db, 'SELECT value FROM app_settings WHERE name=?', ['environment'])
        if (rawEnvJson) {
            try {
                const parsed = JSON.parse(rawEnvJson)
                if (parsed && typeof parsed === 'object') {
                    for (const [k, v] of Object.entries(parsed)) {
                        if (typeof v === 'string' && v.trim()) savedEnvMap[k] = v.trim()
                    }
                }
            } catch {
                // ignore malformed environment JSON
            }
        }
        const savedForum = (
            savedEnvMap.FORUM_TOPICS_MODE
            || (await scalar<string>(db, 'SELECT value FROM app_settings WHERE name=?', ['FORUM_TOPICS_MODE']))
        )
            ?.trim()
            .toLowerCase()
        if (savedForum && VALID_FORUM_MODES.has(savedForum)) return savedForum
    }

    if (await tableExists(db, 'configuration')) {
        const dbMode = (await scalar<string>(db, 'SELECT forumTopicsMode FROM configuration ORDER BY id LIMIT 1'))
            ?.trim()
            .toLowerCase()
        if (dbMode && dbMode !== 'off' && VALID_FORUM_MODES.has(dbMode)) return dbMode
    }

    const officialEnvRaw = env.OFFICIAL_ACCOUNT_FORUM_ENABLED ?? env.OFFICIAL_ACCOUNT_TOPICS_ENABLED
    if (officialEnvRaw !== undefined && officialEnvRaw.trim() !== '') {
        if (isTruthyEnv(officialEnvRaw)) return 'official_only'
    } else if (await tableExists(db, 'app_settings')) {
        const savedOfficial = savedEnvMap.OFFICIAL_ACCOUNT_FORUM_ENABLED
            || savedEnvMap.OFFICIAL_ACCOUNT_TOPICS_ENABLED
            || (await scalar<string>(
                db,
                'SELECT value FROM app_settings WHERE name IN (\'OFFICIAL_ACCOUNT_FORUM_ENABLED\',\'OFFICIAL_ACCOUNT_TOPICS_ENABLED\') LIMIT 1',
            ))
        if (isTruthyEnv(savedOfficial)) return 'official_only'
    }

    // If Rust has active topic bindings even though forumTopicsMode says 'off', infer the matching topic mode.
    const topicRoutes = [...expected.entries()].filter(([, r]) => r.topicId && r.topicId > 1)
    if (topicRoutes.length > 0) {
        const categories = new Set<string>()
        for (const [wxId, route] of topicRoutes) {
            const activeCat = await scalar<string>(db, 'SELECT value FROM rs.app_kv WHERE key=?', [`active-topic:${wxId}`])
            const forumCat = activeCat
                || (await scalar<string>(db, 'SELECT SUBSTR(key,7) FROM rs.app_kv WHERE key LIKE \'forum:%\' AND value=?', [String(route.chatId)]))
            if (forumCat) categories.add(forumCat)
        }
        if (categories.size === 1 && categories.has('official')) return 'official_only'
        if (categories.has('unified')) return 'unified'
        return 'categorized'
    }

    return 'off'
}

async function exportDirectory(puppetDbPath: string, rsDbPath: string): Promise<void> {
    const db = await SqlDb.open(puppetDbPath)
    try {
        await db.run('ATTACH DATABASE ? AS rs', [rsDbPath])
        await db.exec('BEGIN IMMEDIATE')

        if (await tableExists(db, 'config')) {
            const session = (await tableExists(db, 'account_session', 'rs'))
                ? await db.get<{wxid?: string; device_id?: string; device_name?: string; device_type?: string}>(
                    'SELECT wxid, device_id, device_name, device_type FROM rs.account_session LIMIT 1',
                )
                : undefined
            const kvWxid = (await tableExists(db, 'app_kv', 'rs'))
                ? (await scalar<string>(db, 'SELECT value FROM rs.app_kv WHERE key=\'account-owner\''))
                  || (await scalar<string>(db, 'SELECT value FROM rs.app_kv WHERE key=\'v6-wxid\''))
                : undefined
            const wxid = (session?.wxid || kvWxid || '').trim()
            if (wxid) {
                const existing = await db.get<{id: number; wxid?: string; deviceId?: string; DeviceName?: string; DeviceType?: string}>(
                    'SELECT id, wxid, deviceId, DeviceName, DeviceType FROM config ORDER BY id LIMIT 1',
                )
                if (!existing) {
                    await db.run(
                        'INSERT INTO config (uuid, wxid, deviceId, DeviceName, DeviceType) VALUES (?, ?, ?, ?, ?)',
                        [
                            crypto.randomUUID(),
                            wxid,
                            session?.device_id || null,
                            session?.device_name || null,
                            session?.device_type || null,
                        ],
                    )
                } else if (!existing.wxid || existing.wxid !== wxid) {
                    await db.run(
                        'UPDATE config SET wxid=?, deviceId=COALESCE(NULLIF(?,\'\'), deviceId), DeviceName=COALESCE(NULLIF(?,\'\'), DeviceName), DeviceType=COALESCE(NULLIF(?,\'\'), DeviceType) WHERE id=?',
                        [
                            wxid,
                            session?.device_id || '',
                            session?.device_name || '',
                            session?.device_type || '',
                            existing.id,
                        ],
                    )
                }
            }
        }

        if ((await tableExists(db, 'contact')) && (await tableExists(db, 'contacts', 'rs'))) {
            const contacts = await db.all<{
                wxid: string
                nickname: string | null
                remark: string | null
                alias: string | null
                avatar_url: string | null
                verify_flag: number | null
            }>('SELECT wxid, nickname, remark, alias, avatar_url, verify_flag FROM rs.contacts WHERE wxid <> \'\'')
            const hasAppSettings = await tableExists(db, 'app_settings', 'rs')
            for (const c of contacts) {
                if (c.wxid.endsWith('@chatroom')) continue
                const fields: Record<string, unknown> = {remark: c.remark ?? ''}
                if (c.nickname) fields.nickName = c.nickname
                if (c.alias) fields.alias = c.alias
                if (c.verify_flag !== null && c.verify_flag !== undefined) fields.verifyFlag = c.verify_flag
                if (c.avatar_url) {
                    const existingHead = await scalar<string>(db, 'SELECT bigHeadImgUrl FROM contact WHERE userName=?', [c.wxid])
                    if (!existingHead) fields.bigHeadImgUrl = c.avatar_url
                }
                if (hasAppSettings) {
                    const menu = await scalar<string>(db, 'SELECT value FROM rs.app_settings WHERE name=?', [`official-menu:${c.wxid}`])
                    if (menu) fields.officialMenu = menu
                    const svcTypeRaw = await scalar<string>(db, 'SELECT value FROM rs.app_settings WHERE name=?', [`official-service-type:${c.wxid}`])
                    if (svcTypeRaw !== undefined && svcTypeRaw !== null && /^\d+$/.test(String(svcTypeRaw).trim())) {
                        fields.serviceType = Number(String(svcTypeRaw).trim())
                    }
                }
                await putRow(db, 'contact', {userName: c.wxid}, fields)
            }
        }

        if ((await tableExists(db, 'room')) && (await tableExists(db, 'rooms', 'rs'))) {
            const rooms = await db.all<{
                chatroom_id: string
                name: string | null
                remark: string | null
                avatar_url: string | null
            }>('SELECT chatroom_id, name, remark, avatar_url FROM rs.rooms')
            for (const r of rooms) {
                const fields: Record<string, unknown> = {remark: r.remark ?? ''}
                if (r.name) fields.nickName = r.name
                if (r.avatar_url) fields.smallHeadImgUrl = r.avatar_url
                await putRow(db, 'room', {chatroomId: r.chatroom_id}, fields)
            }
        }

        await db.exec('COMMIT')
    } catch (error) {
        try {
            await db.exec('ROLLBACK')
        } catch {
            // ignore rollback error
        }
        throw error
    } finally {
        await db.close()
    }
}

async function exportMoments(momentsDbPath: string, rsDbPath: string, storageDir: string): Promise<boolean> {
    const src = await SqlDb.open(rsDbPath, sqlite3.OPEN_READONLY)
    let hasKvMoments = false
    let rows: Array<{key: string; value: string}> = []
    let account = ''
    let owner = 0
    const nicknames = new Map<string, string>()
    try {
        if (await tableExists(src, 'app_kv')) {
            rows = await src.all<{key: string; value: string}>(
                'SELECT key, value FROM app_kv WHERE key LIKE \'moments:%\' OR key LIKE \'moments-daily:%\'',
            )
            hasKvMoments = rows.length > 0
            account = (await scalar<string>(src, 'SELECT value FROM app_kv WHERE key=\'account-owner\''))
                || (await scalar<string>(src, 'SELECT value FROM app_kv WHERE key=\'v6-wxid\''))
                || ''
        }
        if (await tableExists(src, 'configuration')) {
            owner = Number((await scalar<number>(src, 'SELECT chatId FROM configuration ORDER BY id LIMIT 1')) ?? 0)
        }
        if (hasKvMoments && (await tableExists(src, 'contacts'))) {
            const cRows = await src.all<{wxid: string; nickname: string | null}>('SELECT wxid, nickname FROM contacts')
            for (const r of cRows) {
                if (r.nickname) nicknames.set(r.wxid, r.nickname)
            }
        }
    } finally {
        await src.close()
    }

    if (!fs.existsSync(momentsDbPath) && !hasKvMoments) {
        return false
    }

    const dst = await SqlDb.open(momentsDbPath)
    try {
        await dst.exec(`
            CREATE TABLE IF NOT EXISTS moments_contacts(scope TEXT NOT NULL,target TEXT NOT NULL,name TEXT NOT NULL,enabled INTEGER NOT NULL,PRIMARY KEY(scope,target));
            CREATE TABLE IF NOT EXISTS moments_posts(scope TEXT NOT NULL,target TEXT NOT NULL,id TEXT NOT NULL,published INTEGER NOT NULL,post TEXT NOT NULL,images TEXT NOT NULL,bytes INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(scope,target,id));
            CREATE TABLE IF NOT EXISTS moments_daily(scope TEXT NOT NULL,target TEXT NOT NULL,last_attempt INTEGER NOT NULL,PRIMARY KEY(scope,target));
        `)
        if (hasKvMoments && account) {
            await dst.exec('BEGIN IMMEDIATE')
            const scope = JSON.stringify([owner, account])
            for (const {key, value} of rows) {
                const firstColon = key.indexOf(':')
                const secondColon = key.indexOf(':', firstColon + 1)
                if (firstColon < 0 || secondColon < 0) continue
                const kind = key.slice(0, firstColon)
                const accountId = key.slice(firstColon + 1, secondColon)
                const target = key.slice(secondColon + 1)
                if (accountId !== account) continue
                const name = nicknames.get(target) || target
                await dst.run(
                    'INSERT OR IGNORE INTO moments_contacts(scope,target,name,enabled) VALUES (?,?,?,0)',
                    [scope, target, name],
                )
                if (kind === 'moments-daily') {
                    await dst.run(
                        'UPDATE moments_contacts SET enabled=? WHERE scope=? AND target=?',
                        [value === 'true' ? 1 : 0, scope, target],
                    )
                    continue
                }
                let parsedPosts: Record<string, Record<string, unknown>>
                try {
                    parsedPosts = JSON.parse(value) as Record<string, Record<string, unknown>>
                } catch {
                    continue
                }
                const folderHash = crypto.createHash('sha256').update(`${account}:${target}`).digest('hex')
                const folder = path.join(storageDir, 'moments', folderHash)
                for (const [mid, post] of Object.entries(parsedPosts)) {
                    if (!/^\d+$/.test(mid)) continue
                    const photos = Array.isArray(post.photos) ? post.photos : []
                    const images: string[] = []
                    for (let idx = 0; idx < photos.length; idx++) {
                        const photoPath = path.join(folder, `${mid}-${idx}.jpg`)
                        if (fs.existsSync(photoPath) && fs.statSync(photoPath).isFile()) {
                            images.push(fs.readFileSync(photoPath).toString('base64'))
                        }
                    }
                    const record = JSON.stringify({
                        post: {...post, id: mid, target, name, photos: [], otherMedia: false},
                        expectedPhotos: photos.length,
                    })
                    const data = JSON.stringify(images)
                    const byteLen = Buffer.byteLength(data, 'utf8') + Buffer.byteLength(record, 'utf8')
                    await dst.run(
                        'INSERT OR IGNORE INTO moments_posts(scope,target,id,published,post,images,bytes) VALUES(?,?,?,?,?,?,?)',
                        [scope, target, mid, Number(post.time ?? 0), record, data, byteLen],
                    )
                }
            }
            await dst.exec('COMMIT')
        }
    } catch (error) {
        try {
            await dst.exec('ROLLBACK')
        } catch {
            // ignore
        }
        throw error
    } finally {
        await dst.close()
    }
    return true
}

async function exportRoutes(db: SqlDb, expected: Map<string, ActiveRoute>, mode: string): Promise<void> {
    const old = await computeV6Routes(db, mode)
    const retired = new Set<string>()
    if (await tableExists(db, 'retired_bindings', 'rs')) {
        const retiredRows = await db.all<{wxid: string}>('SELECT wxid FROM rs.retired_bindings')
        for (const r of retiredRows) retired.add(r.wxid)
    }

    const toCheck = new Set<string>([...old.keys(), ...retired])
    for (const wx of toCheck) {
        const exp = expected.get(wx)
        const prev = old.get(wx)
        const sameDest = exp && prev && exp.chatId === prev.chatId && (exp.topicId ?? null) === (prev.topicId ?? null)
        if (!sameDest) {
            for (const table of ROUTE_TABLES) {
                if (await tableExists(db, table)) {
                    await db.run(`DELETE FROM "${table}" WHERE wxId=?`, [wx])
                }
            }
        }
    }

    const hasOfficialTopic = await tableExists(db, 'official_account_topic')
    const hasChatTopic = await tableExists(db, 'chat_topic')
    const hasChatForum = await tableExists(db, 'chat_forum')

    for (const [wx, route] of expected.entries()) {
        const common: Record<string, unknown> = {
            name: route.title,
            type: route.isRoom,
            isReceive: route.enabled,
            isForwardOthers: route.forwardOthers,
        }
        const prev = old.get(wx)
        if (!route.topicId) {
            const prior = await db.get<{name?: string; alias?: string}>('SELECT name, alias FROM bind_group WHERE wxId=?', [wx])
            if (prior && prior.alias) {
                common.name = prior.name
                common.alias = route.title
            }
            // Clear any stale inactive owner holding this standalone chatId.
            const conflicting = await db.all<{wxId: string}>('SELECT wxId FROM bind_group WHERE chatId=? AND wxId<>?', [route.chatId, wx])
            for (const c of conflicting) {
                if (expected.has(c.wxId) && expected.get(c.wxId)!.chatId === route.chatId && !expected.get(c.wxId)!.topicId) {
                    throw new Error(`独立群 chatId=${route.chatId} 同时属于多个活跃会话`)
                }
                await db.run('DELETE FROM bind_group WHERE wxId=? AND chatId=?', [c.wxId, route.chatId])
            }
            if (!prev || prev.chatId !== route.chatId || prev.topicId !== null) {
                common.preferStandalone = 1
            }
            if (route.avatarHash.length === 16) {
                common.avatarDHash = route.avatarHash
            }
            await putRow(db, 'bind_group', {wxId: wx}, {...common, chatId: route.chatId})
            continue
        }

        if (route.topicId <= 1) {
            throw new Error(`无效的话题 threadId=${route.topicId} (${wx})`)
        }
        const same = Boolean(prev && prev.chatId === route.chatId && prev.topicId === route.topicId)
        if (
            same
            && hasOfficialTopic
            && (await scalar<number>(
                db,
                'SELECT 1 FROM official_account_topic WHERE wxId=? AND chatId=? AND threadId=?',
                [wx, route.chatId, route.topicId],
            ))
        ) {
            await putRow(db, 'official_account_topic', {wxId: wx}, common)
            if (
                !hasChatTopic
                || !(await scalar<number>(
                    db,
                    'SELECT 1 FROM chat_topic WHERE wxId=? AND chatId=? AND threadId=?',
                    [wx, route.chatId, route.topicId],
                ))
            ) {
                continue
            }
        }
        if (!hasChatTopic || !hasChatForum) {
            throw new Error('v6 chat_topic / chat_forum 表缺失，无法导出话题绑定')
        }
        let category = await scalar<string>(db, 'SELECT value FROM rs.app_kv WHERE key=?', [`active-topic:${wx}`])
        if (!category) {
            category = await scalar<string>(db, 'SELECT category FROM chat_forum WHERE chatId=?', [route.chatId])
        }
        if (!category) {
            category = await scalar<string>(
                db,
                'SELECT SUBSTR(key,7) FROM rs.app_kv WHERE key LIKE \'forum:%\' AND value=?',
                [String(route.chatId)],
            )
        }
        if (!category && (mode === 'unified' || mode === 'official_only')) {
            category = mode === 'unified' ? 'unified' : 'official'
        }
        if (!category) {
            category = route.isRoom ? 'room' : 'contact'
        }
        await putRow(db, 'chat_forum', {category}, {chatId: route.chatId, creationStatus: 'ready'})
        if (!same) {
            common.randomId = randomSigned63BitId()
            if (prev && !prev.topicId) {
                common.migratedFromChatId = prev.chatId
            }
        }
        await putRow(db, 'chat_topic', {wxId: wx}, {
            ...common,
            chatId: route.chatId,
            threadId: route.topicId,
            category,
            status: 'ready',
        })
    }
}

async function exportReceipts(db: SqlDb): Promise<void> {
    if (!(await tableExists(db, 'message')) || !(await tableExists(db, 'message_links', 'rs'))) return
    const links = await db.all<{
        wx_msg_id: string
        wx_conversation_id: string
        wx_sender_id: string | null
        wx_client_msg_id: number | null
        tg_chat_id: number
        tg_topic_id: number | null
        tg_message_id: number
        created_at: number | null
    }>(`
        SELECT wx_msg_id, wx_conversation_id, wx_sender_id, wx_client_msg_id,
               tg_chat_id, tg_topic_id, tg_message_id, created_at
        FROM rs.message_links
        WHERE tg_message_id > 0 AND wx_msg_id NOT IN ('', '0')
    `)
    const hasRsInbox = await tableExists(db, 'inbox', 'rs')
    const kindToCode: Record<string, number> = {
        text: 1, image: 3, voice: 34, video: 43, emoji: 47, location: 48, contact: 42, file: 49, link: 49,
    }
    for (const link of links) {
        const existing = await db.get<{conversationWxId?: string; wxMsgId?: string; threadId?: number | null}>(
            'SELECT conversationWxId, wxMsgId, threadId FROM message WHERE chatId=? AND tgBotMsgId=? LIMIT 1',
            [link.tg_chat_id, link.tg_message_id],
        )
        if (existing) continue

        const inboxRow = hasRsInbox
            ? await db.get<{
                body?: string
                sendername?: string
                type?: string
                source?: string
                timestamp?: number
            }>('SELECT body, sendername, type, source, timestamp FROM rs.inbox WHERE wxid=? AND remoteid=? LIMIT 1', [
                link.wx_conversation_id,
                link.wx_msg_id,
            ])
            : undefined

        const body = inboxRow?.body ?? ''
        const senderName = inboxRow?.sendername ?? ''
        const kind = inboxRow?.type ?? 'text'
        let data: Record<string, unknown> = {}
        try {
            const parsed = JSON.parse(inboxRow?.source || '{}')
            if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
                data = parsed as Record<string, unknown>
            }
        } catch {
            // ignore non-JSON source
        }
        let rawContent: unknown = data.Content ?? data.xml ?? body
        if (rawContent && typeof rawContent === 'object') {
            rawContent = (rawContent as Record<string, unknown>).string ?? body
        }
        const code = data.MsgType ?? kindToCode[kind] ?? 1
        await putRow(
            db,
            'message',
            {chatId: link.tg_chat_id, tgBotMsgId: link.tg_message_id},
            {
                conversationWxId: link.wx_conversation_id,
                wxMsgId: link.wx_msg_id,
                wxSenderId: link.wx_sender_id ?? '',
                msgId: link.wx_client_msg_id ? String(link.wx_client_msg_id) : null,
                threadId: link.tg_topic_id ?? null,
                createTime: seconds(inboxRow?.timestamp ?? link.created_at),
                type: kind === 'text' || kind === 'system' ? 0 : 1,
                content: body,
                sender: senderName || link.wx_sender_id || '',
                toWxid: typeof data.ToUserName === 'string' ? data.ToUserName : null,
                source_type: String(code),
                source_text: String(rawContent ?? ''),
            },
        )
    }
}

async function exportMain(
    wx2tgDbPath: string,
    rsDbPath: string,
    env: NodeJS.ProcessEnv,
): Promise<{mode: string; bindingsExported: number}> {
    const db = await SqlDb.open(wx2tgDbPath)
    try {
        await db.run('ATTACH DATABASE ? AS rs', [rsDbPath])
        await db.exec('BEGIN IMMEDIATE')

        for (const table of MODIFIABLE_TABLES) {
            if ((await tableExists(db, table)) && (await tableExists(db, table, 'rs'))) {
                await overwriteProjection(db, table, 'rs')
            }
        }

        const expected = new Map<string, ActiveRoute>()
        if (await tableExists(db, 'bindings', 'rs')) {
            const rows = await db.all<{
                wxid: string
                tg_chat_id: number
                tg_topic_id: number | null
                enabled: number
                forward_others: number
                title: string | null
                is_room: number | null
                avatar_hash: string | null
            }>('SELECT wxid, tg_chat_id, tg_topic_id, enabled, forward_others, title, is_room, avatar_hash FROM rs.bindings')
            for (const row of rows) {
                expected.set(row.wxid, {
                    chatId: Number(row.tg_chat_id),
                    topicId: row.tg_topic_id === null || row.tg_topic_id === undefined ? null : Number(row.tg_topic_id),
                    enabled: Number(row.enabled ?? 1),
                    forwardOthers: Number(row.forward_others ?? 0),
                    title: row.title ?? '',
                    isRoom: Number(row.is_room ?? 0),
                    avatarHash: row.avatar_hash ?? '',
                })
            }
        }

        const mode = await resolveEffectiveForumMode(db, expected, env)
        await exportRoutes(db, expected, mode)
        await exportReceipts(db)
        await db.exec('COMMIT')
        return {mode, bindingsExported: expected.size}
    } catch (error) {
        try {
            await db.exec('ROLLBACK')
        } catch {
            // ignore
        }
        throw error
    } finally {
        await db.close()
    }
}

async function exportRevokeInfo(db: SqlDb): Promise<void> {
    await db.run('UPDATE inbox SET timestamp = CAST(timestamp / 1000 AS INTEGER) WHERE timestamp > 100000000000')
    const hasLinks = await tableExists(db, 'message_links', 'rs')
    const rows = hasLinks
        ? await db.all<{id: number; timestamp: number; source: string | null; details: string | null; wx_client_msg_id: number | null}>(`
            SELECT i.id, i.timestamp, i.source, i.details, l.wx_client_msg_id
            FROM inbox i
            LEFT JOIN rs.message_links l ON i.wxId = l.wx_conversation_id AND i.remoteId = l.wx_msg_id
            WHERE i.direction = 'outgoing' AND i.status = 'submitted' AND i.remoteId NOT IN ('', '0')
        `)
        : await db.all<{id: number; timestamp: number; source: string | null; details: string | null; wx_client_msg_id?: null}>(`
            SELECT id, timestamp, source, details
            FROM inbox
            WHERE direction = 'outgoing' AND status = 'submitted' AND remoteId NOT IN ('', '0')
        `)

    for (const row of rows) {
        let receipt: Record<string, unknown> = {}
        try {
            const p = JSON.parse(row.details || '{}')
            if (p && typeof p === 'object' && !Array.isArray(p)) receipt = p as Record<string, unknown>
        } catch {
            // ignore
        }
        let origin: Record<string, unknown>
        try {
            const p = JSON.parse(row.source || '{}')
            origin = p && typeof p === 'object' && !Array.isArray(p) ? (p as Record<string, unknown>) : {origin: p}
        } catch {
            origin = {origin: row.source}
        }
        const nativeId = origin.ClientMsgId ?? origin.MsgId ?? receipt.clientMsgId ?? row.wx_client_msg_id
        if (!nativeId || !/^\d+$/.test(String(nativeId)) || Number(nativeId) <= 0) continue
        origin.ClientMsgId = String(nativeId)
        origin.CreateTime = seconds(origin.CreateTime ?? receipt.createTime ?? row.timestamp)
        await db.run('UPDATE inbox SET source=? WHERE id=?', [JSON.stringify(origin), row.id])
    }
}

async function validateExportMedia(db: SqlDb, storageDir: string): Promise<void> {
    const mediaDir = path.join(storageDir, 'webui-media')
    await db.exec('CREATE TABLE IF NOT EXISTS media(id TEXT PRIMARY KEY,name TEXT,kind TEXT,mime TEXT,size INTEGER,digest TEXT)')
    const inboxRows = await db.all<{attachmentId: string; type: string | null; details: string | null}>(
        'SELECT attachmentId, type, details FROM inbox WHERE attachmentId IS NOT NULL AND attachmentId <> \'\' ORDER BY id',
    )
    const ids = new Map<string, {msgKind: string | null; details: string | null}>()
    for (const r of inboxRows) {
        ids.set(r.attachmentId, {msgKind: r.type, details: r.details})
    }
    if (fs.existsSync(mediaDir)) {
        for (const entry of fs.readdirSync(mediaDir)) {
            if (!entry.endsWith('.meta.json')) continue
            const base = entry.slice(0, -10)
            if (!ids.has(base)) ids.set(base, {msgKind: null, details: null})
        }
    }

    const hasTranscriptMedia = await tableExists(db, 'transcript_media')
    for (const [rawId, metaInfo] of ids.entries()) {
        if (!safeAttachmentId(rawId)) continue
        const filePath = path.join(mediaDir, rawId)
        if (!fs.existsSync(filePath) || !fs.statSync(filePath).isFile()) continue

        const metaPath = path.join(mediaDir, `${rawId}.meta.json`)
        let sidecar: Record<string, unknown> = {}
        if (fs.existsSync(metaPath) && fs.statSync(metaPath).isFile()) {
            try {
                const parsed = JSON.parse(fs.readFileSync(metaPath, 'utf8'))
                if (parsed && typeof parsed === 'object') sidecar = parsed as Record<string, unknown>
            } catch {
                // ignore malformed sidecar
            }
        }
        const existing = await db.get<{name?: string; kind?: string; mime?: string; size?: number; digest?: string}>(
            'SELECT name, kind, mime, size, digest FROM media WHERE id=?',
            [rawId],
        )
        const size = fs.statSync(filePath).size
        const checksum = sha256File(filePath)
        let name = existing?.name || undefined
        let kind = existing?.kind || undefined
        let mime = existing?.mime || undefined

        if (!name) {
            let info: Record<string, unknown> = {}
            try {
                const parsed = JSON.parse(metaInfo.details || '{}')
                if (parsed && typeof parsed === 'object') info = parsed as Record<string, unknown>
            } catch {
                // ignore
            }
            name = (typeof sidecar.name === 'string' && sidecar.name)
                || (typeof info.title === 'string' && info.title)
                || undefined
        }

        const fd = fs.openSync(filePath, 'r')
        const header = Buffer.alloc(16)
        try {
            fs.readSync(fd, header, 0, 16, 0)
        } finally {
            fs.closeSync(fd)
        }
        let inferred: [string, string, string]
        if (header[0] === 0xff && header[1] === 0xd8 && header[2] === 0xff) {
            inferred = ['image', 'image/jpeg', '.jpg']
        } else if (header.subarray(0, 4).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47]))) {
            inferred = ['image', 'image/png', '.png']
        } else if (header.subarray(0, 4).toString('ascii') === 'GIF8') {
            inferred = ['image', 'image/gif', '.gif']
        } else if (header.subarray(0, 4).toString('ascii') === 'OggS') {
            inferred = [metaInfo.msgKind === 'voice' ? 'voice' : 'audio', 'audio/ogg', '.ogg']
        } else if (header.subarray(4, 8).toString('ascii') === 'ftyp') {
            inferred = ['video', 'video/mp4', '.mp4']
        } else {
            inferred = ['file', 'application/octet-stream', '.bin']
        }
        kind = kind || (typeof sidecar.kind === 'string' ? sidecar.kind : undefined) || inferred[0]
        mime = mime || (typeof sidecar.mime === 'string' ? sidecar.mime : undefined) || inferred[1]
        const finalName = String(name || `${kind}-${rawId}${inferred[2]}`).replace(/\\/g, '/').split('/').pop()!

        let mediaId = rawId
        if (!UUID_RE.test(mediaId)) {
            const replacement = uuidv5Oid(`${mediaId}:${checksum}`)
            const dst = path.join(mediaDir, replacement)
            if (fs.existsSync(dst)) {
                if (sha256File(dst) !== checksum) {
                    throw new Error(`附件别名冲突: ${replacement}`)
                }
            } else {
                fs.copyFileSync(filePath, dst)
            }
            await db.run('UPDATE inbox SET attachmentId=? WHERE attachmentId=?', [replacement, mediaId])
            if (hasTranscriptMedia) {
                await db.run('UPDATE transcript_media SET attachmentId=? WHERE attachmentId=?', [replacement, mediaId])
            }
            mediaId = replacement
        }
        await putRow(db, 'media', {id: mediaId}, {name: finalName, kind, mime, size, digest: checksum})
    }
}

async function exportWebMessages(webDbPath: string, rsDbPath: string, storageDir: string): Promise<number> {
    const db = await SqlDb.open(webDbPath)
    try {
        await db.run('ATTACH DATABASE ? AS rs', [rsDbPath])
        await db.exec('BEGIN IMMEDIATE')

        if (await tableExists(db, 'inbox', 'rs')) {
            await overwriteProjection(db, 'inbox', 'rs')
            await db.exec(`
                UPDATE inbox SET
                    status = CASE
                        WHEN status = 'sent' THEN 'submitted'
                        WHEN status = 'sending' THEN 'unknown'
                        ELSE status
                    END,
                    telegramStatus = CASE
                        WHEN telegramStatus IN ('queued', 'pending', 'syncing') THEN 'unknown'
                        WHEN telegramStatus = 'skipped' THEN 'unverified'
                        ELSE telegramStatus
                    END,
                    revokeStatus = CASE
                        WHEN revokeStatus = 'revoking' THEN 'unknown'
                        ELSE revokeStatus
                    END,
                    revokeTelegramStatus = CASE
                        WHEN revokeTelegramStatus = 'syncing' THEN 'unknown'
                        ELSE revokeTelegramStatus
                    END;
            `)
            await exportRevokeInfo(db)
        }

        for (const table of ['media', 'transcript_media', 'telegram_recalls'] as const) {
            if ((await tableExists(db, table)) && (await tableExists(db, table, 'rs'))) {
                await overwriteProjection(db, table, 'rs')
            }
        }
        if (await tableExists(db, 'telegram_recalls')) {
            await db.run('UPDATE telegram_recalls SET status=\'unknown\' WHERE status=\'syncing\'')
        }
        await validateExportMedia(db, storageDir)
        const count = Number((await scalar<number>(db, 'SELECT COUNT(*) FROM inbox')) ?? 0)
        await db.exec('COMMIT')
        return count
    } catch (error) {
        try {
            await db.exec('ROLLBACK')
        } catch {
            // ignore
        }
        throw error
    } finally {
        await db.close()
    }
}

async function exportRedPackets(stageRedPackets: string, rsDbPath: string): Promise<boolean> {
    const src = await SqlDb.open(rsDbPath, sqlite3.OPEN_READONLY)
    const entries = new Map<string, {
        key: string
        token: string
        account: string
        owner: number
        conversation: string
        remoteId: string
        state: string
        amount: number | null
        reason: string | null
        updatedAt: number
    }>()
    try {
        const hasKv = await tableExists(src, 'app_kv')
        const account = hasKv
            ? ((await scalar<string>(src, 'SELECT value FROM app_kv WHERE key=\'account-owner\''))
                || (await scalar<string>(src, 'SELECT value FROM app_kv WHERE key=\'v6-wxid\''))
                || '')
            : ''
        const ownerId = (await tableExists(src, 'configuration'))
            ? Number((await scalar<number>(src, 'SELECT chatId FROM configuration ORDER BY id ASC LIMIT 1')) ?? 0) || 0
            : 0
        if (await tableExists(src, 'red_packets')) {
            const rows = await src.all<{
                key?: string
                token?: string
                account?: string
                owner?: number
                conversation?: string
                remoteId?: string
                state?: string
                amount?: number | null
                reason?: string | null
                updatedAt?: number
            }>('SELECT key, token, account, owner, conversation, remoteId, state, amount, reason, updatedAt FROM red_packets')
            for (const r of rows) {
                let st = String(r.state || '').trim()
                if (st === 'opened') st = 'received'
                else if (st === 'opening') st = 'unknown'
                if (!['received', 'unavailable', 'unknown'].includes(st)) continue
                const k = String(r.key || '').trim()
                if (!k) continue
                entries.set(k, {
                    key: k,
                    token: String(r.token || k.slice(0, 32)),
                    account: String(r.account || account),
                    owner: Number(r.owner || ownerId || 0),
                    conversation: String(r.conversation || ''),
                    remoteId: String(r.remoteId || ''),
                    state: st,
                    amount: r.amount ?? null,
                    reason: r.reason ?? null,
                    updatedAt: Number(r.updatedAt || Date.now()),
                })
            }
        }
        if (hasKv) {
            const kvRows = await src.all<{key: string; value: string}>(
                'SELECT key, value FROM app_kv WHERE key LIKE \'rp-state:%\'',
            )
            for (const row of kvRows) {
                const parts = row.key.split(':')
                const sendId = (parts[parts.length - 1] || '').trim()
                if (!sendId) continue
                let data: Record<string, unknown>
                try {
                    data = JSON.parse(row.value)
                } catch {
                    continue
                }
                if (!data || typeof data !== 'object') continue
                let st = String(data.state || data.status || '').trim()
                if (st === 'opened') st = 'received'
                else if (st === 'opening') st = 'unknown'
                if (!['received', 'unavailable', 'unknown'].includes(st)) continue
                const acc = String(data.account || (parts.length >= 3 ? parts[1] : '') || account).trim()
                if (!acc) continue
                const v6Key = crypto.createHash('sha256').update(JSON.stringify([acc, sendId])).digest('hex')
                const prev = entries.get(v6Key)
                const rawAmt = data.amountFen ?? data.amount
                const amt = typeof rawAmt === 'number' && Number.isFinite(rawAmt) ? rawAmt : (prev?.amount ?? null)
                const reason = typeof data.reason === 'string' && data.reason ? data.reason : (prev?.reason ?? null)
                const updatedAt = Math.max(Number(data.updatedAt || Date.now()), prev?.updatedAt ?? 0)
                entries.set(v6Key, {
                    key: v6Key,
                    token: prev?.token || v6Key.slice(0, 32),
                    account: acc,
                    owner: prev?.owner || ownerId || 0,
                    conversation: String(data.conversation || prev?.conversation || ''),
                    remoteId: String(data.remoteId || prev?.remoteId || ''),
                    state: prev?.state === 'received' && st !== 'received' ? 'received' : st,
                    amount: amt,
                    reason,
                    updatedAt,
                })
            }
        }
    } finally {
        await src.close()
    }
    if (entries.size === 0) return false
    const dst = await SqlDb.open(stageRedPackets)
    try {
        await dst.exec(`
            CREATE TABLE IF NOT EXISTS red_packets (
                key TEXT PRIMARY KEY, token TEXT NOT NULL UNIQUE, account TEXT NOT NULL, owner INTEGER NOT NULL,
                conversation TEXT NOT NULL, remoteId TEXT NOT NULL, xml TEXT, state TEXT NOT NULL,
                amount INTEGER, reason TEXT, chatId INTEGER, threadId INTEGER, updatedAt INTEGER NOT NULL
            )
        `)
        await dst.exec('BEGIN IMMEDIATE')
        for (const item of entries.values()) {
            await dst.run(
                `INSERT INTO red_packets (key, token, account, owner, conversation, remoteId, xml, state, amount, reason, updatedAt)
                 VALUES (?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?)
                 ON CONFLICT(key) DO UPDATE SET
                   state = excluded.state,
                   amount = COALESCE(excluded.amount, red_packets.amount),
                   reason = COALESCE(excluded.reason, red_packets.reason),
                   xml = NULL,
                   updatedAt = excluded.updatedAt
                 WHERE red_packets.state NOT IN ('received')`,
                [
                    item.key,
                    item.token,
                    item.account,
                    item.owner,
                    item.conversation,
                    item.remoteId,
                    item.state,
                    item.amount,
                    item.reason,
                    item.updatedAt,
                ],
            )
        }
        await dst.exec('COMMIT')
        return true
    } catch (error) {
        try {
            await dst.exec('ROLLBACK')
        } catch {
            // ignore
        }
        throw error
    } finally {
        await dst.close()
    }
}

async function exportStickers(storageDir: string, rsDbPath: string): Promise<void> {
    const src = await SqlDb.open(rsDbPath, sqlite3.OPEN_READONLY)
    let itemRows: {key: string; value: string}[] = []
    let packRows: {key: string; value: string}[] = []
    try {
        if (!(await tableExists(src, 'app_kv'))) return
        itemRows = await src.all<{key: string; value: string}>(
            "SELECT key, value FROM app_kv WHERE key LIKE 'stickers:%' AND value <> ''"
        )
        packRows = await src.all<{key: string; value: string}>(
            "SELECT key, value FROM app_kv WHERE key LIKE 'sticker-pack-idx:%' AND value <> ''"
        )
        if (itemRows.length === 0 && packRows.length === 0) return
    } finally {
        await src.close()
    }
    const target = path.join(storageDir, 'telegram-sticker-collection.json')
    let existing: Record<string, unknown> = {}
    if (fs.existsSync(target)) {
        try {
            const parsed = JSON.parse(fs.readFileSync(target, 'utf8'))
            if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) existing = parsed
        } catch {
            existing = {}
        }
    }
    const messages: Record<string, unknown> =
        existing.messages && typeof existing.messages === 'object' && !Array.isArray(existing.messages)
            ? (existing.messages as Record<string, unknown>)
            : {}
    const items: Record<string, Record<string, unknown>> =
        existing.items && typeof existing.items === 'object' && !Array.isArray(existing.items)
            ? (existing.items as Record<string, Record<string, unknown>>)
            : {}
    const packs: Record<string, number> =
        existing.packs && typeof existing.packs === 'object' && !Array.isArray(existing.packs)
            ? (existing.packs as Record<string, number>)
            : {}
    existing.messages = messages
    existing.items = items
    existing.packs = packs
    let changed = false
    for (const row of itemRows) {
        // Rust `collection.rs` stores `stickers:{bot_id}:{owner}:{digest}` -> `{"set": name, "id": unique_id, "done": bool}`
        const itemKey = row.key.slice('stickers:'.length)
        if (!itemKey || itemKey.split(':').length < 3) continue
        let payload: Record<string, unknown>
        try {
            payload = JSON.parse(row.value)
        } catch {
            continue
        }
        const setName = typeof payload.set === 'string' ? payload.set.trim() : ''
        const uniqueId = typeof payload.id === 'string' ? payload.id.trim() : ''
        if (!setName || !uniqueId) continue
        const status: 'done' | 'pending' = payload.done === true ? 'done' : 'pending'
        const prev = items[itemKey]
        if (!prev || (prev.status !== 'done' && status === 'done')) {
            items[itemKey] = {set: setName, uniqueId, status}
            changed = true
        }
    }
    for (const row of packRows) {
        const scope = row.key.slice('sticker-pack-idx:'.length)
        const idx = Number.parseInt(String(row.value || '').trim(), 10)
        if (!scope || !Number.isFinite(idx) || idx < 1 || idx > 100) continue
        const prevIdx = Number(packs[scope] || 0)
        if (idx > prevIdx) {
            packs[scope] = idx
            changed = true
        }
    }
    if (changed) {
        const tmp = `${target}.tmp-${process.pid}-${Date.now()}`
        fs.writeFileSync(tmp, JSON.stringify(existing, null, 2), {encoding: 'utf8', mode: 0o600})
        atomicReplaceFile(tmp, target)
    }
}

async function verifyQuickCheck(dbPath: string): Promise<void> {
    const db = await SqlDb.open(dbPath, sqlite3.OPEN_READONLY)
    try {
        const res = await scalar<string>(db, 'PRAGMA quick_check')
        if (String(res || '').toLowerCase() !== 'ok') {
            throw new Error(`SQLite quick_check 失败 (${dbPath}): ${String(res)}`)
        }
    } finally {
        await db.close()
    }
}

/**
 * Runs at the very start of `src/app.ts` BEFORE TypeORM, `WebMessageStore`, or `wx2tg-puppet`
 * open any SQLite file. Acquires the shared consumer lock and automatically exports
 * `storage/wechat2tg.db` -> `storage/db/*.db` whenever the last active engine was Rust.
 */
export async function prepareNodeStartupHandoff(options: NodeHandoffOptions = {}): Promise<NodeHandoffResult> {
    const env = options.env ?? process.env
    const logger = options.logger ?? console

    if (botPostgresDsn(env)) {
        return {status: 'not_applicable'}
    }

    const storageDir = path.resolve(options.storageDir ?? (env.STORAGE_DIR?.trim() || 'storage'))
    const lock = options.skipLock ? undefined : await acquireConsumerLock(storageDir, logger)
    if (lock && !options.storageDir) {
        activeProcessLock = lock
    }

    if (isTruthyEnv(env.WECHAT2TG_DISABLE_AUTO_HANDOFF)) {
        return {status: 'disabled', lock}
    }

    const rsDbPath = path.join(storageDir, RS_DB_NAME)
    const v6DbDir = path.join(storageDir, 'db')
    const v6MainPath = path.join(v6DbDir, 'wx2tg.db')
    const rsHasData = fs.existsSync(rsDbPath) && fs.statSync(rsDbPath).size > 0
    const v6HasData = fs.existsSync(v6MainPath) && fs.statSync(v6MainPath).size > 0
    const state = readEngineState(storageDir)

    const shouldMigrateFromRs = state
        ? state.active === 'rs' && rsHasData
        : rsHasData && !v6HasData

    if (!shouldMigrateFromRs) {
        const generation = state ? Math.max(state.generation, 1) : 1
        if (!state || state.active !== 'v6' || !fs.existsSync(path.join(storageDir, ENGINE_STATE_FILE))) {
            writeEngineState(storageDir, 'v6', generation)
        }
        return {status: 'already_v6', generation, lock}
    }

    const prevGen = state?.generation ?? 0
    const backupDir = backupBeforeHandoff(storageDir, rsDbPath)
    const stageRoot = path.join(storageDir, `.handoff-stage-v6-${process.pid}-${Date.now()}`)
    const stageDbDir = path.join(stageRoot, 'db')
    fs.mkdirSync(stageDbDir, {recursive: true})

    try {
        // 1. Copy & cleanly checkpoint Rust SQLite DB into staging (safe even after SIGKILL/power loss).
        const stageRs = path.join(stageRoot, RS_DB_NAME)
        copySqliteWithSidecars(rsDbPath, stageRs)
        await checkpointSqliteFile(stageRs)

        // 2. Stage existing v6 DBs (checkpointing copies) or bootstrap missing schemas for fresh Rust installs.
        for (const name of ['wx2tg.db', 'webui-messages.db', 'puppet.db', 'moments.db', 'red-packets.db'] as const) {
            const src = path.join(v6DbDir, name)
            const dst = path.join(stageDbDir, name)
            if (fs.existsSync(src) && fs.statSync(src).size > 0) {
                copySqliteWithSidecars(src, dst)
                await checkpointSqliteFile(dst)
            }
        }
        const stageMain = path.join(stageDbDir, 'wx2tg.db')
        const stageWeb = path.join(stageDbDir, 'webui-messages.db')
        const stagePuppet = path.join(stageDbDir, 'puppet.db')
        const stageMoments = path.join(stageDbDir, 'moments.db')
        const stageRedPackets = path.join(stageDbDir, 'red-packets.db')

        if (!fs.existsSync(stageMain)) await ensureBootstrapMainSchema(stageMain)
        if (!fs.existsSync(stageWeb)) await ensureBootstrapWebSchema(stageWeb)
        if (!fs.existsSync(stagePuppet)) await ensureBootstrapPuppetSchema(stagePuppet)

        // 3. Export Rust state -> v6 split DBs faithfully.
        await exportDirectory(stagePuppet, stageRs)
        const momentsWritten = await exportMoments(stageMoments, stageRs, storageDir)
        const redPacketsWritten = await exportRedPackets(stageRedPackets, stageRs)
        const {mode, bindingsExported} = await exportMain(stageMain, stageRs, env)
        const inboxRows = await exportWebMessages(stageWeb, stageRs, storageDir)
        await exportStickers(storageDir, stageRs)

        // 4. Integrity check + checkpoint all staged outputs cleanly before publishing.
        await verifyQuickCheck(stageMain)
        await verifyQuickCheck(stageWeb)
        const outputs = [
            'wx2tg.db',
            'webui-messages.db',
            'puppet.db',
            ...(momentsWritten ? ['moments.db'] : []),
            ...(redPacketsWritten ? ['red-packets.db'] : []),
        ]
        for (const name of outputs) {
            await checkpointSqliteFile(path.join(stageDbDir, name))
        }

        // 5. Atomically swap staged DBs into storage/db/ and update `.engine-state.json`.
        fs.mkdirSync(v6DbDir, {recursive: true})
        for (const name of outputs) {
            const target = path.join(v6DbDir, name)
            removeSqliteSidecars(target)
            atomicReplaceFile(path.join(stageDbDir, name), target)
        }
        const generation = prevGen + 1
        writeEngineState(storageDir, 'v6', generation)

        logger.info?.(
            `[EngineHandoff] 已自动从 Rust (wechat2tg.db) 切换回 Node v6 (generation=${generation}, mode=${mode}, bindings=${bindingsExported}, inbox=${inboxRows}, backup=${backupDir})`,
        )

        return {
            status: 'migrated_from_rs',
            generation,
            mode,
            bindingsExported,
            inboxRows,
            backupDir,
            lock,
        }
    } finally {
        fs.rmSync(stageRoot, {recursive: true, force: true})
    }
}

export function releaseActiveConsumerLock(): void {
    activeProcessLock?.release()
    activeProcessLock = undefined
}
