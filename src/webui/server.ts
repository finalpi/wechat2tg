import http, {IncomingMessage, ServerResponse} from 'node:http'
import fs from 'node:fs'
import path from 'node:path'
import {createHash, timingSafeEqual} from 'node:crypto'
import {fields, groups, validatePatch} from './schema'
import {getAccessToken, readOverrides, settingsPath, writeOverrides} from './store'
import {SettingsDatabase,settingsDatabase,startupOverrides} from './settings-db'
import type {MessageCenterAdapter} from './messages'
import {CONTACT_KINDS} from './contact-directory'
import {createAIConnector} from './ai-connector'
import {createMcpHandler} from '../mcp/http'
import {McpSettings} from '../mcp/settings'
import {MESSAGE_TEMPLATE_DEFAULTS, resolveMessageTemplates} from '../util/MessageTemplates'
import {createMiniAppAuth, normalizeMiniAppUrl} from './mini-app-auth'
import {createMessageStreamHandler} from './message-stream'
import {safeErrorDetails} from '../util/SafeError'
import {AutomationEngine} from '../automation/engine'
import {AutomationError} from '../automation/contracts'
import {isDisplayMode,TelegramDisplayPolicy} from '../util/TelegramDisplayPolicy'
import {
    isValidOfficialAccountUsername,
    OfficialFollowDeps,
    OfficialFollowError,
    OfficialReplyMessage,
    OfficialReplyWaiter,
    sendTextToOfficialAccount,
    waitForOfficialAccountReplies,
} from '../service/WechatOfficialFollowService'

export interface RuntimeAdapter {
    read(): Promise<Record<string, unknown>>
    save(patch: Record<string, unknown>): Promise<void>
}
interface Options {
    environment: Record<string, unknown>
    runtime?: RuntimeAdapter
    token?: string
    file?: string
    database?: SettingsDatabase
    envOverrides?: Record<string,string>
    publicDirectory?: string
    messages?: MessageCenterAdapter
    mcpTokens?: {write:string,read:string}
    automation?: AutomationEngine
    display?: TelegramDisplayPolicy
    officialFollowDeps?: OfficialFollowDeps
    /** Only the isolated dev entry point enables this; never inferred from an outage. */
    demo?: boolean
}

const aliases = {PROXY_PROTOCOL: 'PROTOCOL', PROXY_HOST: 'HOST', PROXY_PORT: 'PORT', PROXY_USERNAME: 'USERNAME', PROXY_PASSWORD: 'PASSWORD'}

export function createWebUIServer(options: Options) {
    const database = options.database
    const envOverrides = options.envOverrides || {}
    const CREATE_TEMPLATE_DEFAULTS: Record<string, string> = {
        CREATE_ROOM_NAME: '#[alias_first]',
        CREATE_CONTACT_NAME: '#[alias]#[[name]]',
    }
    const LIVE_TEMPLATE_KEYS = new Set<string>([
        ...Object.keys(MESSAGE_TEMPLATE_DEFAULTS),
        ...Object.keys(CREATE_TEMPLATE_DEFAULTS),
    ])
    const LIVE_ENVIRONMENT_KEYS = new Set<string>([
        ...LIVE_TEMPLATE_KEYS,
        'OPEN_API_KEY',
    ])
    const effectiveOpenApiKey = (): string => {
        const saved = effectiveValues(readSaved())
        const raw = String(saved.OPEN_API_KEY ?? options.environment.OPEN_API_KEY ?? '').trim()
        return raw.length >= 16 ? raw : ''
    }
    const normalizeMessageRow = (row: any): (OfficialReplyMessage & {timestamp?: number}) | undefined => {
        if (!row || typeof row !== 'object') return undefined
        const rawDir = String(row.direction || '').toLowerCase()
        const direction: 'in' | 'out' | undefined = rawDir === 'incoming' || rawDir === 'in'
            ? 'in'
            : rawDir === 'outgoing' || rawDir === 'out'
                ? 'out'
                : undefined
        const tsNum = typeof row.timestamp === 'number' && Number.isFinite(row.timestamp)
            ? row.timestamp
            : typeof row.createdAt === 'number' && Number.isFinite(row.createdAt)
                ? row.createdAt
                : Date.parse(String(row.createdAt || ''))
        const timestamp = Number.isFinite(tsNum) ? tsNum : undefined
        const createdAt = row.createdAt ? String(row.createdAt) : (timestamp ? new Date(timestamp).toISOString() : undefined)
        return {
            ...(row.id !== undefined ? {id: Number(row.id)} : {}),
            ...(direction ? {direction} : {}),
            type: String(row.type || 'text'),
            body: String(row.body || ''),
            ...(timestamp !== undefined ? {timestamp} : {}),
            ...(createdAt ? {createdAt} : {}),
        }
    }
    const searchFollowedOfficialAccounts = async (query: string, limit = 20): Promise<Array<{username: string; name: string; nickname: string}>> => {
        if (!options.messages?.contacts) {
            throw new OfficialFollowError('messagesUnavailable', 503, '消息服务尚未就绪')
        }
        const boundedLimit = Math.max(1, Math.min(100, Math.floor(Number(limit) || 20)))
        const collected: Array<{username: string; name: string; nickname: string}> = []
        const seen = new Set<string>()
        let offset = 0
        for (let page = 0; page < 5 && collected.length < boundedLimit; page++) {
            const res: any = await options.messages.contacts(query, 'official', offset)
            const list: any[] = Array.isArray(res?.contacts) ? res.contacts : []
            for (const item of list) {
                const wxId = String(item?.wxId || '').trim()
                if (!isValidOfficialAccountUsername(wxId) || seen.has(wxId)) continue
                seen.add(wxId)
                collected.push({
                    username: wxId,
                    name: String(item?.name || item?.nickname || wxId),
                    nickname: String(item?.nickname || item?.name || wxId),
                })
                if (collected.length >= boundedLimit) break
            }
            if (!res?.hasMore || !list.length) break
            offset = Number(res?.offset) || (offset + list.length)
        }
        return collected
    }
    const resolveFollowedOfficialTarget = async (usernameInput?: string, nameInput?: string): Promise<{username: string; name: string}> => {
        const rawUsername = String(usernameInput || '').trim()
        const rawName = String(nameInput || '').trim()
        if (rawUsername) {
            if (!isValidOfficialAccountUsername(rawUsername)) {
                throw new OfficialFollowError('invalidOfficialUsername', 400, '仅允许操作有效的公众号 ID（gh_...）')
            }
            return {username: rawUsername, name: rawName || rawUsername}
        }
        if (!rawName || rawName.length > 100) {
            throw new OfficialFollowError('invalidRequest', 400, '请提供公众号 username（gh_...）或公众号名称 name')
        }
        const candidates = await searchFollowedOfficialAccounts(rawName, 20)
        if (!candidates.length) {
            throw new OfficialFollowError('officialNotFound', 404, `未找到已关注的公众号：${rawName}`)
        }
        const lower = rawName.toLowerCase()
        const exact = candidates.filter(c => c.name.toLowerCase() === lower || c.nickname.toLowerCase() === lower)
        if (exact.length === 1) return {username: exact[0].username, name: exact[0].name}
        if (candidates.length === 1) return {username: candidates[0].username, name: candidates[0].name}
        throw new OfficialFollowError('officialAmbiguous', 409, '匹配到多个已关注公众号，请改用精确 username', candidates.slice(0, 10))
    }
    const officialReplyWaiter = (): OfficialReplyWaiter | undefined => {
        if (!options.messages?.history) return undefined
        return {
            subscribe: options.messages.subscribe?.bind(options.messages),
            fetchRecentIncoming: async (username: string, sinceMs: number) => {
                const hist: any = await options.messages!.history(username, 0, '')
                const rows: any[] = Array.isArray(hist?.messages) ? hist.messages : Array.isArray(hist) ? hist : []
                return rows
                    .map(normalizeMessageRow)
                    .filter((m): m is (OfficialReplyMessage & {timestamp?: number}) => Boolean(m && m.direction === 'in' && (m.timestamp === undefined || m.timestamp >= sinceMs)))
            },
        }
    }
    const token = options.token || (database ? process.env.WEBUI_TOKEN || database.document('webui-token').read() : getAccessToken())
    if(!token || token.length < 16 && !options.token)throw new Error('WebUI 访问令牌无效')
    const file = options.file || settingsPath()
    const readSaved = ()=>database ? database.savedEnvironment() : readOverrides(file)
    const effectiveValues = (saved:Record<string,string>)=>({...saved,...envOverrides})
    const assetDirectory = options.publicDirectory || path.join(__dirname, 'public')
    const startedAt = new Date().toISOString()
    const miniAppUrl = options.demo ? '' : normalizeMiniAppUrl(options.environment.WEBUI_MINI_APP_URL || process.env.WEBUI_MINI_APP_URL)
    const miniAppAuth = createMiniAppAuth({
        botToken: String(options.environment.BOT_TOKEN || ''),
        ownerId: async () => (await options.runtime?.read())?.chatId,
    })
    const stream = createMessageStreamHandler()
    const mcpSettings = new McpSettings(path.join(path.dirname(file),'mcp-settings.json'),options.mcpTokens,database)
    const mcp = options.messages && !options.demo ? createMcpHandler(options.messages,undefined,mcpSettings) : undefined
    const ai = createAIConnector(()=>{const saved = effectiveValues(readSaved());return {url:saved.AI_API_URL ?? String(options.environment.AI_API_URL || ''),key:saved.AI_API_KEY ?? String(options.environment.AI_API_KEY || ''),model:saved.AI_MODEL ?? String(options.environment.AI_MODEL || '')}})
    let automation = options.automation
    const automationService = () => automation || (automation = new AutomationEngine(path.join(path.dirname(file),'automations.json'),undefined,undefined,database?.document('automations')))
    let queue = Promise.resolve()
    const attempts = new Map<string, {count: number, until: number}>()
    const digest = (value: string) => createHash('sha256').update(value).digest()
    const snapshot = async () => {
        const overrides = readSaved()
        const environment = Object.fromEntries(fields.filter(f => f.source === 'environment').map(f => [f.key, overrides[f.key] ?? (envOverrides[f.key] === undefined ? options.environment[aliases[f.key] || f.key] : undefined) ?? f.defaultValue ?? (Object.prototype.hasOwnProperty.call(MESSAGE_TEMPLATE_DEFAULTS, f.key) ? undefined : '')]))
        // Unset templates use defaults; explicit empty prefix strings disable the prefix.
        Object.assign(environment, resolveMessageTemplates(environment))
        const runtime = options.runtime ? await options.runtime.read() : {}
        // Only editable preferences belong to the WebUI revision. Login/account
        // metadata (chatId, botId, etc.) can change without changing this form.
        const preferences = Object.fromEntries(fields.filter(f => f.source === 'runtime').map(f => {
            const raw = runtime[f.key] === undefined ? f.defaultValue : runtime[f.key]
            return [f.key, f.type === 'boolean' ? raw === true || raw === 'true' : raw ?? '']
        }))
        const revision = digest(JSON.stringify({environment, runtime: preferences})).toString('hex')
        const values = {}
        const secrets = {}
        for (const f of fields) {
            const raw = (f.source === 'environment' ? environment : runtime)[f.key]
            const value = raw === undefined && f.source === 'runtime' ? f.defaultValue : raw
            if (f.type === 'password') {
                values[f.key] = ''
                secrets[f.key] = Boolean(value)
            } else values[f.key] = f.type === 'boolean' ? value === true || value === 'true' : value ?? ''
        }
        // Message templates and OPEN_API_KEY apply immediately in memory and never require a restart.
        const restartRequired = Object.entries(overrides).some(([key, value]) => envOverrides[key] === undefined && !LIVE_ENVIRONMENT_KEYS.has(key) && (
            String(options.environment[aliases[key] || key] ?? fields.find(field=>field.key === key)?.defaultValue ?? '') !== value))
        const envOverridden = fields.filter(f=>f.source === 'environment' && envOverrides[f.key] !== undefined).map(f=>f.key)
        return {revision, values, secrets, envOverridden, restartRequired, runtimeAvailable: Boolean(options.runtime), startedAt, templateDefaults: MESSAGE_TEMPLATE_DEFAULTS, ...(options.demo ? {demo: true} : {})}
    }
    const respond = (res: ServerResponse, status: number, data: unknown) => {
        res.writeHead(status, {'Content-Type': 'application/json; charset=utf-8'})
        res.end(JSON.stringify(data))
    }
    const readJsonBody = async (req: IncomingMessage, maxBytes: number, allowEmpty = false): Promise<any> => {
        const chunks: Buffer[] = []
        let size = 0
        for await (const chunk of req) {
            const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
            size += buf.length
            if (size > maxBytes) {
                req.resume()
                throw Object.assign(new Error('tooLarge'), {code: 'tooLarge', status: 413})
            }
            chunks.push(buf)
        }
        const raw = Buffer.concat(chunks).toString('utf8')
        if (allowEmpty && !raw) return {}
        try { return JSON.parse(raw) } catch { throw Object.assign(new Error('invalidJson'), {code: 'invalidJson', status: 400}) }
    }
    const recordAuthFailure = (ip: string, now: number) => {
        const entry = attempts.get(ip) || {count: 0, until: now + 60000}
        entry.count++
        attempts.delete(ip)
        if (attempts.size >= 1024) attempts.delete(attempts.keys().next().value)
        attempts.set(ip, entry)
    }
    const parsePositiveId = (raw: string): number | undefined => {
        if (!/^[1-9]\d*$/.test(raw)) return undefined
        const id = Number(raw)
        return Number.isSafeInteger(id) && id > 0 ? id : undefined
    }
    return http.createServer(async (req: IncomingMessage, res: ServerResponse) => {
        res.setHeader('Cache-Control', 'no-store')
        res.setHeader('X-Content-Type-Options', 'nosniff')
        res.setHeader('Referrer-Policy', 'no-referrer')
        res.setHeader('Content-Security-Policy', `default-src 'self'; script-src 'self'${miniAppUrl ? ' https://telegram.org' : ''}; worker-src 'self'; style-src 'self'; img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self'; frame-ancestors ${miniAppUrl ? 'https://web.telegram.org https://*.web.telegram.org' : '\'none\''}; base-uri 'none'; form-action 'self'`)
        const route = req.url?.split('?')[0]
        if(route === '/mcp' || route?.startsWith('/mcp/')){
            if(!mcp)return respond(res,503,{error:'messagesUnavailable'})
            return mcp(req,res)
        }
        if (!route?.startsWith('/api/')) {
            const emoji = route?.match(/^\/assets\/wechat-emoji\/(emoji-[a-f0-9]{16}\.(png|webp))$/)
            if(emoji){
                if(!['GET','HEAD'].includes(req.method))return respond(res,404,{error:'notFound'})
                try{
                    const content = fs.readFileSync(path.join(assetDirectory,'emoji',emoji[1]))
                    res.writeHead(200,{'Content-Type':emoji[2] === 'webp' ? 'image/webp' : 'image/png','Content-Length':content.length,'Cache-Control':'public, max-age=31536000, immutable'})
                    res.end(req.method === 'HEAD' ? undefined : content)
                }catch(error){respond(res,error?.code === 'ENOENT' ? 404 : 500,{error:error?.code === 'ENOENT' ? 'notFound' : 'assetsUnavailable'})}
                return
            }
            if (!['GET', 'HEAD'].includes(req.method)) return respond(res, 404, {error: 'notFound'})
            // Static files: the React SPA bundle plus the emoji image directory.
            const relative = ['/', '/chat', '/manage'].includes(route) ? 'index.html' : route.replace(/^\/+/, '')
            if (relative.includes('..') || relative.includes('\0')) return respond(res, 404, {error: 'notFound'})
            const mime = {'.html':'text/html; charset=utf-8', '.js':'text/javascript; charset=utf-8', '.css':'text/css; charset=utf-8', '.svg':'image/svg+xml', '.png':'image/png', '.webp':'image/webp', '.ico':'image/x-icon', '.woff':'font/woff', '.woff2':'font/woff2', '.json':'application/json', '.webmanifest':'application/manifest+json; charset=utf-8'}[path.extname(relative)] || 'application/octet-stream'
            try {
                const content = fs.readFileSync(path.join(assetDirectory, relative))
                if (relative === 'sw.js') res.setHeader('Cache-Control', 'no-cache, no-store, must-revalidate')
                res.writeHead(200, {'Content-Type': mime, 'Content-Length': content.length})
                res.end(req.method === 'HEAD' ? undefined : content)
            } catch { respond(res, 404, {error: 'notFound'}) }
            return
        }
        // Reject cross-origin requests and require the credential in a header, never in a URL.
        if (req.headers.origin && req.headers.origin !== `http://${req.headers.host}` && req.headers.origin !== `https://${req.headers.host}`) return respond(res, 403, {error: 'forbidden'})
        const ip = req.socket.remoteAddress || 'unknown'
        const now = Date.now()
        for (const [address, entry] of attempts) if (entry.until < now) attempts.delete(address)
        if (route === '/api/auth/telegram') {
            if ((attempts.get(ip)?.count || 0) >= 20) return respond(res, 429, {error: 'rateLimited'})
            if (req.method !== 'POST') return respond(res, 405, {error: 'invalidRequest'})
            if (!miniAppUrl) return respond(res, 503, {error: 'miniAppUnavailable'})
            if (!req.headers['content-type']?.startsWith('application/json')) return respond(res, 415, {error: 'jsonRequired'})
            try {
                const body = await readJsonBody(req, 20000)
                const session = await miniAppAuth.exchange(body?.initData)
                return respond(res, 200, session)
            } catch (error) {
                if (error?.status === 413 || error?.code === 'invalidJson') return respond(res, error.status, {error: error.code})
                recordAuthFailure(ip, now)
                const status = [401, 403, 503].includes(error?.status) ? error.status : 401
                return respond(res, status, {error: status === 503 ? 'miniAppUnavailable' : status === 403 ? 'miniAppForbidden' : 'miniAppUnauthorized'})
            }
        }
        if (route?.startsWith('/api/open/')) {
            if (options.demo) return respond(res, 403, {error: 'demoReadOnly'})
            const headerKey = typeof req.headers['x-api-key'] === 'string' ? req.headers['x-api-key'].trim() : ''
            const bearerMatch = /^Bearer (\S+)$/.exec(req.headers.authorization || '')
            const candidateKey = headerKey || bearerMatch?.[1] || ''
            const configuredOpenKey = effectiveOpenApiKey()
            const keyMatches = Boolean(candidateKey) && (
                (Boolean(configuredOpenKey) && timingSafeEqual(digest(candidateKey), digest(configuredOpenKey)))
                || timingSafeEqual(digest(candidateKey), digest(token))
            )
            if (!keyMatches) {
                if ((attempts.get(ip)?.count || 0) >= 20) return respond(res, 429, {error: 'rateLimited'})
                recordAuthFailure(ip, now)
                return respond(res, 401, {error: 'unauthorized'})
            }
            if (route === '/api/open/capabilities') {
                if (req.method !== 'GET') return respond(res, 405, {error: 'methodNotAllowed'})
                return respond(res, 200, {
                    ok: true,
                    capabilities: [
                        'official.accounts',
                        'official.send',
                        'official.messages',
                    ],
                })
            }
            if (!route.startsWith('/api/open/official/')) {
                return respond(res, 404, {error: 'notFound'})
            }
            try {
                if (route === '/api/open/official/accounts') {
                    if (req.method !== 'GET') return respond(res, 405, {error: 'methodNotAllowed'})
                    const params = new URL(req.url, 'http://localhost').searchParams
                    const q = (params.get('q') || '').trim()
                    const limit = Number(params.get('limit') || '20')
                    if (q.length > 100 || !Number.isFinite(limit) || limit < 1 || limit > 100) {
                        return respond(res, 400, {error: 'invalidRequest'})
                    }
                    const accounts = await searchFollowedOfficialAccounts(q, limit)
                    return respond(res, 200, {ok: true, accounts, total: accounts.length})
                }
                if (route === '/api/open/official/messages') {
                    if (req.method !== 'GET') return respond(res, 405, {error: 'methodNotAllowed'})
                    if (!options.messages?.history) return respond(res, 503, {error: 'messagesUnavailable'})
                    const params = new URL(req.url, 'http://localhost').searchParams
                    const target = await resolveFollowedOfficialTarget(params.get('username') || '', params.get('name') || '')
                    const dirParam = (params.get('direction') || 'all').toLowerCase()
                    if (!['all', 'in', 'out', 'incoming', 'outgoing'].includes(dirParam)) {
                        return respond(res, 400, {error: 'invalidRequest'})
                    }
                    const wantDir = dirParam === 'in' || dirParam === 'incoming' ? 'in' : dirParam === 'out' || dirParam === 'outgoing' ? 'out' : 'all'
                    const afterId = Number(params.get('afterId') || '0')
                    const since = Number(params.get('since') || '0')
                    const limit = Math.max(1, Math.min(50, Math.floor(Number(params.get('limit') || '20'))))
                    if (!Number.isFinite(afterId) || afterId < 0 || !Number.isFinite(since) || since < 0) {
                        return respond(res, 400, {error: 'invalidRequest'})
                    }
                    const hist: any = await options.messages.history(target.username, 0, '')
                    const rows: any[] = Array.isArray(hist?.messages) ? hist.messages : Array.isArray(hist) ? hist : []
                    const messages = rows
                        .map(normalizeMessageRow)
                        .filter((m): m is (OfficialReplyMessage & {timestamp?: number}) => {
                            if (!m) return false
                            if (wantDir !== 'all' && m.direction !== wantDir) return false
                            if (afterId > 0 && (!m.id || m.id <= afterId)) return false
                            if (since > 0 && (m.timestamp === undefined || m.timestamp < since)) return false
                            return true
                        })
                        .slice(-limit)
                    return respond(res, 200, {ok: true, username: target.username, name: target.name, messages})
                }
                if (route === '/api/open/official/send') {
                    if (req.method !== 'POST') return respond(res, 405, {error: 'methodNotAllowed'})
                    if (!req.headers['content-type']?.startsWith('application/json')) return respond(res, 415, {error: 'jsonRequired'})
                    const body = await readJsonBody(req, 65536)
                    if (!body || typeof body !== 'object' || Array.isArray(body)) {
                        return respond(res, 400, {error: 'invalidRequest'})
                    }
                    const target = await resolveFollowedOfficialTarget(
                        typeof body.username === 'string' ? body.username : '',
                        typeof body.name === 'string' ? body.name : '',
                    )
                    const messageText = typeof body.message === 'string' ? body.message : ''
                    const sentAt = Date.now()
                    const sentRes = await sendTextToOfficialAccount(target.username, messageText, undefined, options.officialFollowDeps)
                    const waitReplyMs = body.waitReplyMs !== undefined ? Number(body.waitReplyMs) : 0
                    const replies = waitReplyMs > 0
                        ? await waitForOfficialAccountReplies(sentRes.username, sentAt - 1000, waitReplyMs, officialReplyWaiter())
                        : []
                    return respond(res, 200, {
                        ok: true,
                        username: sentRes.username,
                        name: target.name,
                        sent: true,
                        message: sentRes.text,
                        ...(sentRes.newMsgId ? {newMsgId: sentRes.newMsgId} : {}),
                        replies,
                    })
                }
                return respond(res, 404, {error: 'notFound'})
            } catch (error) {
                if (error instanceof OfficialFollowError) {
                    return respond(res, error.status, {
                        error: error.code,
                        message: error.message,
                        ...(error.details !== undefined ? {candidates: error.details} : {}),
                    })
                }
                if (error?.status && typeof error?.code === 'string') {
                    return respond(res, error.status, {error: error.code})
                }
                console.error('[WebUI] %s %s failed', req.method, route, safeErrorDetails(error))
                return respond(res, 500, {error: 'serverError'})
            }
        }
        const authMatch = /^Bearer (\S+)$/.exec(req.headers.authorization || '')
        const supplied = authMatch?.[1] || ''
        const authorized = async () => Boolean(supplied) && (timingSafeEqual(digest(supplied), digest(token))
            || Boolean(miniAppUrl && await miniAppAuth.authorize(supplied)))
        if (!await authorized()) {
            if ((attempts.get(ip)?.count || 0) >= 20) return respond(res, 429, {error: 'rateLimited'})
            recordAuthFailure(ip, now)
            return respond(res, 401, {error: 'unauthorized'})
        }
        // A dev preview may simulate chat mutations, never configuration writes,
        // automation, AI requests, MCP access or calls to real external services.
        if (options.demo && (route.startsWith('/api/telegram/') || route.startsWith('/api/ai/') || route.startsWith('/api/automation')
            || route.startsWith('/api/mcp/') || route === '/api/contacts/delete'
            || ['/api/groups/create', '/api/groups/invite', '/api/groups/name', '/api/groups/announcement', '/api/groups/quit'].includes(route || '')
            || (route === '/api/config' || route?.startsWith('/api/config/')) && req.method !== 'GET')) {
            return respond(res, 403, {error: 'demoReadOnly'})
        }
        try {
            if(route === '/api/telegram/emoji-capability') {
                if(req.method === 'GET') {
                    if(!options.messages?.telegramDisplayStatus)return respond(res,503,{error:'telegramOffline'})
                    return respond(res,200,await options.messages.telegramDisplayStatus())
                }
                if(req.method !== 'POST')return respond(res,405,{error:'methodNotAllowed'})
                const body = await readJsonBody(req,256)
                if(!body || body.confirm !== true || Object.keys(body).some(key=>key !== 'confirm'))return respond(res,400,{error:'invalidRequest'})
                if(!options.messages?.probeTelegramCustomEmoji)return respond(res,503,{error:'telegramOffline'})
                return respond(res,200,await options.messages.probeTelegramCustomEmoji())
            }
            if (route === '/api/config/telegram-display') {
                const display = options.display
                if (req.method === 'GET')return respond(res,200,display?.overrideSnapshot() ?? {available:false})
                if (req.method !== 'PATCH') return respond(res,405,{error:'methodNotAllowed'})
                if (!display?.overrideSnapshot().available)return respond(res,503,{error:'telegramOffline'})
                if (!req.headers['content-type']?.startsWith('application/json'))return respond(res,415,{error:'jsonRequired'})
                const body = await readJsonBody(req,16384)
                if(!body || typeof body.revision !== 'string' || (body.mode !== 'inherit' && !isDisplayMode(body.mode))
                    || (body.chatId !== undefined && (!Number.isSafeInteger(body.chatId) || !body.chatId)))return respond(res,400,{error:'invalidRequest'})
                await display.setMode(body.mode,body.chatId,body.revision)
                return respond(res,200,display.overrideSnapshot())
            }
            if (route === '/api/automation' || route === '/api/automation/test' || route === '/api/automation/generate') {
                if (route === '/api/automation' && req.method === 'GET') return respond(res,200,await automationService().snapshot())
                if (req.method !== 'POST') return respond(res,405,{error:'invalidRequest'})
                if (!req.headers['content-type']?.startsWith('application/json')) return respond(res,415,{error:'jsonRequired'})
                const body = await readJsonBody(req,96000)
                if (!body || typeof body !== 'object' || Array.isArray(body)) return respond(res,400,{error:'invalidRequest'})
                if (route === '/api/automation/generate') {
                    if (typeof body.requirement !== 'string' || !body.requirement.trim() || body.requirement.length > 4000) return respond(res,400,{error:'invalidRequest'})
                    return respond(res,200,await ai('script',{requirement:body.requirement}))
                }
                try {return respond(res,200,route.endsWith('/test') ? await automationService().test(body) : await automationService().command(body))}
                catch (error) {
                    if(error instanceof AutomationError && error.issues)return respond(res,error.status,{error:error.code,issues:error.issues})
                    if(error?.name === 'ZodError')return respond(res,400,{error:'automationValidation'})
                    throw error
                }
            }
            if (route === '/api/auth/logout') {
                if (req.method !== 'POST') return respond(res, 405, {error: 'invalidRequest'})
                miniAppAuth.revoke(supplied)
                return respond(res, 200, {ok: true})
            }
            if (route === '/api/messages/events') {
                if (req.method !== 'GET') return respond(res, 405, {error: 'invalidRequest'})
                return stream(req, res, options.messages?.subscribe?.bind(options.messages), authorized)
            }
            if (route === '/api/messages/updates') {
                if (req.method !== 'GET') return respond(res, 405, {error: 'invalidRequest'})
                if (!options.messages?.updates) return respond(res, 503, {error: 'messagesUnavailable'})
                const params = new URL(req.url, 'http://localhost').searchParams
                const wxId = params.get('wxId') || '', query = params.get('q') || '', rawIds = (params.get('ids') || '').split(',')
                if (!wxId || wxId.length > 256 || query.length > 100 || rawIds.length > 100 || rawIds.some(id => !/^[1-9]\d*$/.test(id) || !Number.isSafeInteger(Number(id)))) return respond(res, 400, {error: 'invalidRequest'})
                return respond(res, 200, await options.messages.updates(wxId, [...new Set(rawIds.map(Number))], query))
            }
            if(route === '/api/mcp/settings' || route === '/api/mcp/token'){
                if(route === '/api/mcp/settings' && req.method === 'GET')return respond(res,200,{...mcpSettings.metadata(),available:Boolean(options.messages)})
                if(req.method !== (route === '/api/mcp/settings' ? 'PATCH' : 'POST'))return respond(res,405,{error:'invalidRequest'})
                if(!req.headers['content-type']?.startsWith('application/json'))return respond(res,415,{error:'jsonRequired'})
                const body = await readJsonBody(req,8192)
                return respond(res,200,route === '/api/mcp/settings' ? await mcpSettings.update(body) : await mcpSettings.token(body))
            }
            if(route === '/api/ai/models' || route === '/api/ai/test'){
                if(req.method !== 'POST')return respond(res,405,{error:'invalidRequest'})
                const body = await readJsonBody(req,20000)
                return respond(res,200,await ai(route.endsWith('/models') ? 'models' : 'test',body))
            }
            if (req.method === 'GET' && route === '/api/config') return respond(res, 200, {...await snapshot(), fields, groups})
            if(route === '/api/avatar'){
                if(req.method !== 'GET' || !options.messages?.avatar)return respond(res,404,{error:'avatarUnavailable'})
                const params = new URL(req.url,'http://localhost').searchParams
                const wxId = params.get('wxId') || '',roomId = params.get('roomId') || undefined
                if(!wxId || wxId.length > 256 || (roomId && (!roomId.endsWith('@chatroom') || roomId.length > 256)))return respond(res,400,{error:'invalidRequest'})
                const image = await options.messages.avatar(wxId,roomId)
                res.writeHead(200,{'Content-Type':'image/png','Content-Length':image.length});res.end(image);return
            }
            const redPacketCoverRoute = route?.match(/^\/api\/media\/red-packet\/([1-9]\d*)$/)
            if(redPacketCoverRoute){
                const id = Number(redPacketCoverRoute[1])
                if(req.method !== 'GET' || !options.messages?.redPacketCover)return respond(res,404,{error:'coverUnavailable'})
                if(!Number.isSafeInteger(id))return respond(res,400,{error:'invalidRequest'})
                const image = await options.messages.redPacketCover(id)
                res.writeHead(200,{'Content-Type':'image/jpeg','Content-Length':image.length,'Cache-Control':'no-store'});res.end(image);return
            }
            const redPacketRoute = route?.match(/^\/api\/messages\/([1-9]\d*)\/red-packet$/)
            if(redPacketRoute){
                const id = Number(redPacketRoute[1])
                if(!Number.isSafeInteger(id))return respond(res,400,{error:'invalidRequest'})
                if(options.demo)return respond(res,403,{error:'demoReadOnly'})
                if(req.method === 'GET'){
                    if(!options.messages?.redPacketStatus)return respond(res,503,{error:'redPacketUnavailable'})
                    return respond(res,200,await options.messages.redPacketStatus(id))
                }
                if(req.method !== 'POST')return respond(res,405,{error:'methodNotAllowed'})
                if(!req.headers['content-type']?.startsWith('application/json'))return respond(res,415,{error:'jsonRequired'})
                const body = await readJsonBody(req,256)
                if(!body || body.confirm !== true || typeof body.confirmation !== 'string' || !/^[a-f0-9]{32}$/.test(body.confirmation)
                    || Object.keys(body).some(key=>!['confirm','confirmation'].includes(key)))return respond(res,400,{error:'invalidRequest'})
                if(!options.messages?.openRedPacket)return respond(res,503,{error:'redPacketUnavailable'})
                return respond(res,200,await options.messages.openRedPacket(id,body.confirmation))
            }
            const articleCoverRoute = route?.match(/^\/api\/media\/article\/([1-9]\d*)\/(\d+)$/)
            if(articleCoverRoute){
                if(req.method !== 'GET' || !options.messages?.articleCover)return respond(res,404,{error:'coverUnavailable'})
                const id = Number(articleCoverRoute[1]),index = Number(articleCoverRoute[2])
                if(!Number.isSafeInteger(id) || !Number.isSafeInteger(index) || index < 0 || index >= 20)return respond(res,400,{error:'invalidRequest'})
                const image = await options.messages.articleCover(id,index)
                res.writeHead(200,{'Content-Type':'image/jpeg','Content-Length':image.length});res.end(image);return
            }
            if(route === '/api/media') {
                if(req.method !== 'POST' || !options.messages?.upload)return respond(res,405,{error:'messagesUnavailable'})
                if(!req.headers['content-type']?.startsWith('application/octet-stream'))return respond(res,415,{error:'binaryRequired'})
                const url = new URL(req.url,'http://localhost'),name = url.searchParams.get('name') || 'attachment.bin',preference = url.searchParams.get('type') || 'auto'
                if(name.length > 240)return respond(res,400,{error:'invalidRequest'})
                return respond(res,201,await options.messages.upload(name,preference,req))
            }
            const attachmentRoute = route?.match(/^\/api\/media\/message\/(\d+)$/)
            if(attachmentRoute) {
                if(req.method !== 'GET' || !options.messages?.attachment)return respond(res,405,{error:'messagesUnavailable'})
                const id = parsePositiveId(attachmentRoute[1])
                if(!id)return respond(res,400,{error:'invalidRequest'})
                const {path,...file} = await options.messages.attachment(id)
                void path // Filesystem paths are private; return metadata only.
                return respond(res,200,file)
            }
            const transcriptRoute = route?.match(/^\/api\/media\/transcript\/(\d+)$/)
            if(transcriptRoute){
                if(req.method !== 'GET' || !options.messages?.transcriptAttachment)return respond(res,404,{error:'mediaMissing'})
                const messageId = parsePositiveId(transcriptRoute[1])
                const query = new URL(req.url,'http://localhost').searchParams,path = query.get('path') || 'root',id = query.get('id') || ''
                if(!messageId || !/^(root|[a-zA-Z0-9_.-]{1,80})$/.test(path) || !/^\d{1,10}$/.test(id))return respond(res,400,{error:'invalidRequest'})
                const {path:ignored,...file} = await options.messages.transcriptAttachment(messageId,path,id)
                void ignored // Filesystem paths are private; return metadata only.
                return respond(res,200,file)
            }
            const thumbnailRoute = route?.match(/^\/api\/media\/([a-f0-9-]{36})\/thumbnail$/)
            if(thumbnailRoute) {
                if(req.method !== 'GET' || !options.messages?.mediaThumbnail)return respond(res,404,{error:'thumbnailUnavailable'})
                const file = await options.messages.mediaThumbnail(thumbnailRoute[1])
                const stat = await fs.promises.stat(file)
                res.writeHead(200,{'Content-Type':'image/jpeg','Content-Length':stat.size})
                const stream = fs.createReadStream(file)
                stream.on('error',()=>res.destroy());res.on('close',()=>stream.destroy());stream.pipe(res);return
            }
            const binaryRoute = route?.match(/^\/api\/media\/([a-f0-9-]{36})$/)
            if(binaryRoute) {
                if(req.method !== 'GET' || !options.messages?.media)return respond(res,405,{error:'messagesUnavailable'})
                const file = await options.messages.media(binaryRoute[1])
                const safeMime = ['image/png','image/jpeg','image/webp','image/gif','video/mp4','audio/mpeg','audio/wav','audio/ogg','audio/mp4','audio/webm'].includes(file.mime) ? file.mime : 'application/octet-stream'
                res.setHeader('Content-Type',safeMime)
                res.setHeader('Content-Disposition',`${safeMime === 'application/octet-stream' ? 'attachment' : 'inline'}; filename*=UTF-8''${encodeURIComponent(file.name)}`)
                res.setHeader('Accept-Ranges','bytes')
                if(file.size <= 0){
                    if(req.headers.range){res.setHeader('Content-Range','bytes */0');res.writeHead(416);res.end();return}
                    res.writeHead(200,{'Content-Length':0});res.end();return
                }
                let start = 0,end = file.size - 1,status = 200
                if(req.headers.range) {
                    const match = /^bytes=(\d*)-(\d*)$/.exec(req.headers.range)
                    if(!match || (!match[1] && !match[2])){res.writeHead(416);res.end();return}
                    if(!match[1])start = Math.max(0,file.size - Number(match[2]))
                    else {start = Number(match[1]);if(match[2])end = Math.min(end,Number(match[2]))}
                    if(!Number.isSafeInteger(start) || start > end || start >= file.size){res.setHeader('Content-Range',`bytes */${file.size}`);res.writeHead(416);res.end();return}
                    status = 206;res.setHeader('Content-Range',`bytes ${start}-${end}/${file.size}`)
                }
                res.writeHead(status,{'Content-Length':end - start + 1})
                const stream = fs.createReadStream(file.path,{start,end});stream.on('error',()=>res.destroy());res.on('close',()=>stream.destroy());stream.pipe(res);return
            }
            const syncRoute = route?.match(/^\/api\/messages\/(\d+)\/sync$/)
            const revokeRoute = route?.match(/^\/api\/messages\/(\d+)\/revoke$/)
            if(revokeRoute){
                if(req.method !== 'POST' || !options.messages)return respond(res,405,{error:'messagesUnavailable'})
                const id = parsePositiveId(revokeRoute[1])
                if(!id)return respond(res,400,{error:'invalidRequest'})
                const body = await readJsonBody(req,2048)
                if(!body || typeof body !== 'object' || body.confirm !== true || typeof body.requestId !== 'string' || !/^[a-zA-Z0-9-]{16,80}$/.test(body.requestId) || (body.confirmUncertain !== undefined && typeof body.confirmUncertain !== 'boolean'))return respond(res,400,{error:'invalidRequest'})
                return respond(res,200,await options.messages.revoke(id,body.requestId,body.confirmUncertain === true))
            }
            if(syncRoute) {
                if(req.method !== 'POST' || !options.messages?.sync)return respond(res,405,{error:'messagesUnavailable'})
                const id = parsePositiveId(syncRoute[1])
                if(!id)return respond(res,400,{error:'invalidRequest'})
                const body = await readJsonBody(req,512,true)
                if(!body || typeof body !== 'object' || (body.confirm !== undefined && typeof body.confirm !== 'boolean'))return respond(res,400,{error:'invalidRequest'})
                return respond(res,202,await options.messages.sync(id,body.confirm === true))
            }
            if (route === '/api/messages/status') {
                return respond(res, 200, options.messages ? await options.messages.status() : {available: false, wechatOnline: false, directoryAvailable: false})
            }
            if(route === '/api/messages/locate'){
                if(req.method !== 'GET')return respond(res,405,{error:'invalidRequest'})
                if(!options.messages?.locate)return respond(res,503,{error:'messagesUnavailable'})
                const url = new URL(req.url,'http://localhost'),wxId = url.searchParams.get('wxId') || '',id = url.searchParams.get('id'),remoteId = url.searchParams.get('remoteId')
                if(!wxId || wxId.length > 256 || (!id && !remoteId) || (id !== null && (!/^[1-9]\d*$/.test(id) || !Number.isSafeInteger(Number(id)))) || (remoteId !== null && (!/^[1-9]\d{0,19}$/.test(remoteId) || BigInt(remoteId) > 18446744073709551615n)))return respond(res,400,{error:'invalidRequest'})
                return respond(res,200,await options.messages.locate(wxId,id === null ? undefined : Number(id),remoteId === null ? undefined : remoteId))
            }
            if (route === '/api/contacts/menu') {
                if (req.method !== 'GET') return respond(res, 405, {error: 'invalidRequest'})
                const params = new URL(req.url, 'http://localhost').searchParams
                const wxId = params.get('wxId') || ''
                if (params.getAll('wxId').length !== 1 || !wxId.trim() || wxId.length > 256) return respond(res, 400, {error: 'invalidRequest'})
                if (!options.messages?.officialMenu) return respond(res, 503, {error: 'messagesUnavailable'})
                return respond(res, 200, await options.messages.officialMenu(wxId))
            }
            if (route === '/api/contacts' || route === '/api/messages') {
                if (!options.messages) return respond(res, 503, {error: 'messagesUnavailable'})
                const url = new URL(req.url, 'http://localhost')
                const query = url.searchParams.get('q') || ''
                const wxId = url.searchParams.get('wxId') || ''
                const number = (key: string) => {
                    const value = url.searchParams.get(key) || '0'
                    if (!/^\d+$/.test(value) || !Number.isSafeInteger(Number(value))) throw Object.assign(new Error(), {code: 'invalidRequest', status: 400})
                    if (key === 'offset' && Number(value) > 10000) throw Object.assign(new Error(), {code: 'invalidRequest', status: 400})
                    return Number(value)
                }
                if (query.length > 100 || wxId.length > 256) return respond(res, 400, {error: 'invalidRequest'})
                if (req.method === 'GET') {
                    if (route === '/api/contacts') {
                        const kind = url.searchParams.get('kind') || 'all'
                        const order = url.searchParams.get('order')
                        if (!CONTACT_KINDS.some(value => value === kind) || (order !== null && order !== 'letter')) return respond(res, 400, {error: 'invalidRequest'})
                        return respond(res, 200, await options.messages.contacts(query, kind, number('offset'), order === 'letter' ? 'letter' : undefined))
                    }
                    if (!wxId) return respond(res, 400, {error: 'invalidRequest'})
                    return respond(res, 200, await options.messages.history(wxId, number('before'), query))
                }
                if (req.method !== 'POST' || route !== '/api/messages') return respond(res, 405, {error: 'invalidRequest'})
                if (!req.headers['content-type']?.startsWith('application/json')) return respond(res, 415, {error: 'jsonRequired'})
                const chunks = []
                let size = 0
                for await (const chunk of req) {
                    size += chunk.length
                    if (size > 20000) return respond(res, 413, {error: 'tooLarge'})
                    chunks.push(Buffer.from(chunk))
                }
                let body
                try {body = JSON.parse(Buffer.concat(chunks).toString('utf8'))} catch {return respond(res, 400, {error: 'invalidJson'})}
                if (!body || typeof body.wxId !== 'string' || !body.wxId || body.wxId.length > 256 || typeof body.body !== 'string' || (!body.body.trim() && !body.attachmentId) || body.body.length > 4000 || (body.attachmentId !== undefined && !/^[a-f0-9-]{36}$/.test(body.attachmentId)) || typeof body.requestId !== 'string' || !/^[a-zA-Z0-9-]{16,80}$/.test(body.requestId)) return respond(res, 400, {error: 'invalidRequest'})
                return respond(res, 202, await options.messages.send(body.wxId, body.body, body.requestId,body.attachmentId,body.mentions,body.replyToId))
            }
            if(route === '/api/groups/members'){
                if(req.method !== 'GET' || !options.messages)return respond(res,405,{error:'messagesUnavailable'})
                const url = new URL(req.url,'http://localhost'),wxId = url.searchParams.get('wxId') || '',q = url.searchParams.get('q') || '',offset = url.searchParams.get('offset') || '0',refresh = url.searchParams.get('refresh') || 'false'
                if(!wxId.endsWith('@chatroom') || wxId.length > 256 || q.length > 100 || !/^\d{1,5}$/.test(offset) || Number(offset) > 10000 || !['true','false'].includes(refresh))return respond(res,400,{error:'invalidRequest'})
                return respond(res,200,await options.messages.groupMembers(wxId,q,Number(offset),refresh === 'true'))
            }
            if (route === '/api/groups/info') {
                if (req.method !== 'GET') return respond(res, 405, {error: 'invalidRequest'})
                if (!options.messages?.groupInfo) return respond(res, 503, {error: 'messagesUnavailable'})
                const wxId = new URL(req.url, 'http://localhost').searchParams.get('wxId') || ''
                if (!wxId.endsWith('@chatroom') || wxId.length > 128) return respond(res, 400, {error: 'invalidRequest'})
                return respond(res, 200, await options.messages.groupInfo(wxId))
            }
            if (route === '/api/groups/create') {
                if (req.method !== 'POST') return respond(res, 405, {error: 'invalidRequest'})
                if (!options.messages?.createGroup) return respond(res, 503, {error: 'messagesUnavailable'})
                const body = await readJsonBody(req, 16384, true)
                if (!body || typeof body !== 'object' || !Array.isArray(body.memberWxIds)
                    || body.memberWxIds.some((id: unknown) => typeof id !== 'string' || !id.trim() || id.length > 128)
                    || (body.name !== undefined && (typeof body.name !== 'string' || body.name.length > 64))) {
                    return respond(res, 400, {error: 'invalidRequest'})
                }
                return respond(res, 200, await options.messages.createGroup(body.memberWxIds, body.name || ''))
            }
            if (route === '/api/groups/invite') {
                if (req.method !== 'POST') return respond(res, 405, {error: 'invalidRequest'})
                if (!options.messages?.inviteGroupMembers) return respond(res, 503, {error: 'messagesUnavailable'})
                const body = await readJsonBody(req, 16384, true)
                if (!body || typeof body !== 'object' || typeof body.wxId !== 'string' || !body.wxId.endsWith('@chatroom') || body.wxId.length > 128
                    || !Array.isArray(body.memberWxIds)
                    || body.memberWxIds.some((id: unknown) => typeof id !== 'string' || !id.trim() || id.length > 128)) {
                    return respond(res, 400, {error: 'invalidRequest'})
                }
                return respond(res, 200, await options.messages.inviteGroupMembers(body.wxId, body.memberWxIds))
            }
            if (route === '/api/groups/name') {
                if (req.method !== 'PATCH') return respond(res, 405, {error: 'invalidRequest'})
                if (!options.messages?.renameGroup) return respond(res, 503, {error: 'messagesUnavailable'})
                const body = await readJsonBody(req, 4096, true)
                if (!body || typeof body !== 'object' || typeof body.wxId !== 'string' || !body.wxId.endsWith('@chatroom') || body.wxId.length > 128
                    || typeof body.name !== 'string' || !body.name.trim() || body.name.length > 64) {
                    return respond(res, 400, {error: 'invalidRequest'})
                }
                return respond(res, 200, await options.messages.renameGroup(body.wxId, body.name))
            }
            if (route === '/api/groups/announcement') {
                if (req.method !== 'PATCH') return respond(res, 405, {error: 'invalidRequest'})
                if (!options.messages?.setGroupAnnouncement) return respond(res, 503, {error: 'messagesUnavailable'})
                const body = await readJsonBody(req, 16384, true)
                if (!body || typeof body !== 'object' || typeof body.wxId !== 'string' || !body.wxId.endsWith('@chatroom') || body.wxId.length > 128
                    || typeof body.announcement !== 'string' || body.announcement.length > 2000) {
                    return respond(res, 400, {error: 'invalidRequest'})
                }
                return respond(res, 200, await options.messages.setGroupAnnouncement(body.wxId, body.announcement))
            }
            if (route === '/api/groups/quit') {
                if (req.method !== 'POST') return respond(res, 405, {error: 'invalidRequest'})
                if (!options.messages?.quitGroup) return respond(res, 503, {error: 'messagesUnavailable'})
                const body = await readJsonBody(req, 1024, true)
                if (!body || typeof body !== 'object' || typeof body.wxId !== 'string' || !body.wxId.endsWith('@chatroom') || body.wxId.length > 128
                    || body.confirm !== true) {
                    return respond(res, 400, {error: 'invalidRequest'})
                }
                return respond(res, 200, await options.messages.quitGroup(body.wxId))
            }
            if (route === '/api/contacts/delete') {
                if (req.method !== 'POST') return respond(res, 405, {error: 'invalidRequest'})
                if (!options.messages?.deleteFriend) return respond(res, 503, {error: 'messagesUnavailable'})
                const body = await readJsonBody(req, 1024, true)
                if (!body || typeof body !== 'object' || typeof body.wxId !== 'string' || !body.wxId.trim() || body.wxId.length > 128
                    || body.confirm !== true) {
                    return respond(res, 400, {error: 'invalidRequest'})
                }
                return respond(res, 200, await options.messages.deleteFriend(body.wxId))
            }
            if (req.method !== 'PATCH' || route !== '/api/config') return respond(res, 404, {error: 'notFound'})
            if (!req.headers['content-type']?.startsWith('application/json')) return respond(res, 415, {error: 'jsonRequired'})
            const chunks: Buffer[] = []
            let size = 0
            for await (const chunk of req) {
                size += chunk.length
                if (size > 65536) return respond(res, 413, {error: 'tooLarge'})
                chunks.push(Buffer.from(chunk))
            }
            let body
            try { body = JSON.parse(Buffer.concat(chunks).toString('utf8')) } catch { return respond(res, 400, {error: 'invalidJson'}) }
            if (!body || typeof body !== 'object' || !['environment', 'runtime'].includes(body.source) || typeof body.revision !== 'string') return respond(res, 400, {error: 'invalidRequest'})
            let patch
            try { patch = validatePatch(body.source, body.values) } catch (error) {
                return respond(res, 400, {error: 'validation', detail: error.message})
            }
            const operation = queue.then(async () => {
                const current = await snapshot()
                if (current.revision !== body.revision) return respond(res, 409, {error: 'conflict'})
                if (body.source === 'runtime') {
                    if (!options.runtime) return respond(res, 503, {error: 'runtimeUnavailable'})
                    await options.runtime.save(patch)
                } else {
                    const overrides = {...readSaved(), ...patch} as Record<string,string>
                    const effective:Record<string,unknown> = {...current.values, ...effectiveValues(overrides)}
                    if (effective.PROXY_PROTOCOL && (!effective.PROXY_HOST || !effective.PROXY_PORT)) return respond(res, 400, {error: 'proxyIncomplete'})
                    if (effective.MODE === 'callback' && Number(effective.CALLBACK_PORT) === Number(process.env.WEBUI_PORT || 17863)) return respond(res, 400, {error: 'portConflict'})
                    if(database)await database.saveEnvironment(overrides)
                    else writeOverrides(overrides,file)
                    for (const key of Object.keys(patch)) {
                        if (!LIVE_ENVIRONMENT_KEYS.has(key) || envOverrides[key] !== undefined) continue
                        if (key === 'OPEN_API_KEY') {
                            options.environment[key] = overrides[key]?.trim() || ''
                        } else if (Object.prototype.hasOwnProperty.call(MESSAGE_TEMPLATE_DEFAULTS, key)) {
                            options.environment[key] = resolveMessageTemplates({[key]: overrides[key]})[key as keyof typeof MESSAGE_TEMPLATE_DEFAULTS]
                        } else {
                            options.environment[key] = overrides[key]?.trim() ? overrides[key] : CREATE_TEMPLATE_DEFAULTS[key]
                        }
                    }
                }
                return respond(res, 200, await snapshot())
            })
            queue = operation.then(() => undefined, () => undefined)
            await operation
        } catch (error) {
            if (!res.headersSent && error?.status && typeof error?.code === 'string') {
                return respond(res, error.status, {
                    error: error.code,
                    ...(error.message && error.message !== error.code ? {detail: error.message} : {}),
                })
            }
            // Log source locations and error categories, never credentials, SQL or request bodies.
            console.error('[WebUI] %s %s failed', req.method, route, safeErrorDetails(error))
            if (!res.headersSent) respond(res, 500, {error: 'serverError'})
            else res.destroy()
        }
    })
}

export function startWebUI(environment: Record<string, unknown>, runtime?: RuntimeAdapter, messages?: MessageCenterAdapter, automation?: AutomationEngine,display?:TelegramDisplayPolicy) {
    if (process.env.WEBUI_ENABLED === 'false') return
    const port = Number(process.env.WEBUI_PORT || 17863)
    if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error('WEBUI_PORT 必须为 1–65535')
    const host = process.env.WEBUI_HOST || '127.0.0.1'
    const server = createWebUIServer({environment, runtime, messages, automation,display,database:settingsDatabase,envOverrides:startupOverrides})
    server.on('error', error => console.error(`WebUI 启动失败：${error.message}`))
    server.listen(port, host, () => {
        console.log(`WebUI: http://${host}:${port} · 访问令牌：WEBUI_TOKEN 或 node dist/settings-cli.js --webui-token`)
    })
    return server
}