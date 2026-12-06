import jsQR from 'jsqr'
import sharp from 'sharp'
import {isOfficialAccountVerifyFlag} from 'wx2tg-puppet'
import {toolsApi} from 'wx2tg-puppet/dist/api/ToolsApi'
import {friendApi} from 'wx2tg-puppet/dist/api/FriendApi'
import {msgApi} from 'wx2tg-puppet/dist/api/MsgApi'
import {configService as wxConfigService} from 'wx2tg-puppet/dist/services/config.service'

const MAX_QR_IMAGE_BYTES = 10 * 1024 * 1024
const MAX_QR_PIXELS = 25_000_000
const MAX_OFFICIAL_TEXT_LENGTH = 2000
const DEFAULT_FOLLOW_DELAY_MS = 800
const MAX_FOLLOW_DELAY_MS = 5000
const MAX_WAIT_REPLY_MS = 30_000

export class OfficialFollowError extends Error {
    constructor(
        public readonly code: string,
        public readonly status: number,
        message: string,
    ) {
        super(message)
        this.name = 'OfficialFollowError'
    }
}

export interface ResolvedOfficialAccount {
    qrUrl: string
    fullUrl: string
    v1: string
    v2: string
    nickName: string
    signature: string
    alias: string
    verifyFlag: number
    brandFlag: number
    headImgUrl: string
    appId: string
}

export interface OfficialFollowDeps {
    getWxid?: () => Promise<string>
    getA8Key?: (body: Record<string, unknown>) => Promise<{data: any}>
    searchFriend?: (body: Record<string, unknown>) => Promise<{data: any}>
    sendFriendRequest?: (body: Record<string, unknown>) => Promise<{data: any}>
    sendTxt?: (body: Record<string, unknown>) => Promise<{data: any}>
    sleep?: (ms: number) => Promise<void>
}

export interface OfficialReplyMessage {
    id?: number
    type: string
    body: string
    createdAt?: string
}

export interface OfficialReplyWaiter {
    subscribe?: (listener: (event: {type: string; wxId?: string; ids?: number[]}) => void) => () => void
    fetchRecentIncoming: (username: string, sinceMs: number) => Promise<OfficialReplyMessage[]>
}

async function resolveDefaultWxid(): Promise<string> {
    const cfg = await wxConfigService.get()
    const wxid = String(cfg?.wxid || '').trim()
    if (!wxid) {
        throw new OfficialFollowError('wechatOffline', 503, '微信尚未登录，请先登录微信')
    }
    return wxid
}

async function tryDecodeBuffer(imageBuffer: Buffer, transform?: (img: sharp.Sharp) => sharp.Sharp): Promise<string | undefined> {
    let pipeline = sharp(imageBuffer, {limitInputPixels: MAX_QR_PIXELS}).rotate()
    if (transform) pipeline = transform(pipeline)
    const {data, info} = await pipeline.ensureAlpha().raw().toBuffer({resolveWithObject: true})
    if (!info.width || !info.height) return undefined
    const decoded = jsQR(new Uint8ClampedArray(data.buffer, data.byteOffset, data.byteLength), info.width, info.height, {
        inversionAttempts: 'attemptBoth',
    })
    return decoded?.data?.trim() || undefined
}

export async function decodeQrCodeFromImage(imageBuffer: Buffer): Promise<string> {
    if (!Buffer.isBuffer(imageBuffer) || !imageBuffer.length) {
        throw new OfficialFollowError('invalidImage', 400, '请提供有效的二维码图片')
    }
    if (imageBuffer.length > MAX_QR_IMAGE_BYTES) {
        throw new OfficialFollowError('imageTooLarge', 413, '二维码图片过大（上限 10 MB）')
    }

    try {
        // Pass 1: original image
        const direct = await tryDecodeBuffer(imageBuffer)
        if (direct) return direct

        // Pass 2: normalized/resized image for high-DPI or low-contrast screenshots
        const meta = await sharp(imageBuffer, {limitInputPixels: MAX_QR_PIXELS}).rotate().metadata()
        const width = meta.width || 0
        const height = meta.height || 0
        const normalized = await tryDecodeBuffer(imageBuffer, img =>
            img.resize({width: 1200, height: 1200, fit: 'inside', withoutEnlargement: true}).normalise(),
        )
        if (normalized) return normalized

        // Pass 3: wide or tall screenshots where QR occupies one side
        if (width > 0 && height > 0) {
            const regions: Array<{left: number; top: number; width: number; height: number}> = []
            if (width > height * 1.4) {
                const half = Math.ceil(width / 2)
                regions.push(
                    {left: 0, top: 0, width: half, height},
                    {left: width - half, top: 0, width: half, height},
                )
            } else if (height > width * 1.4) {
                const half = Math.ceil(height / 2)
                regions.push(
                    {left: 0, top: 0, width, height: half},
                    {left: 0, top: height - half, width, height: half},
                )
            }
            for (const region of regions) {
                const cropped = await tryDecodeBuffer(imageBuffer, img => img.extract(region).normalise())
                if (cropped) return cropped
            }
        }
    } catch (error) {
        if (error instanceof OfficialFollowError) throw error
        throw new OfficialFollowError('invalidImage', 400, '无法解析该图片文件')
    }

    throw new OfficialFollowError('qrDecodeFailed', 400, '未能从图片中识别出二维码')
}

export function decodeBase64ImageInput(raw: string): Buffer {
    if (typeof raw !== 'string' || !raw.trim()) {
        throw new OfficialFollowError('invalidImage', 400, '请提供有效的二维码图片 Base64')
    }
    const stripped = raw.trim().replace(/^data:image\/[a-zA-Z0-9.+-]+;base64,/i, '').replace(/\s+/g, '')
    if (!stripped || stripped.length > Math.ceil(MAX_QR_IMAGE_BYTES * 4 / 3) + 128) {
        throw new OfficialFollowError('imageTooLarge', 413, '二维码图片过大（上限 10 MB）')
    }
    if (!/^[A-Za-z0-9+/]*={0,2}$/.test(stripped) || stripped.length % 4 !== 0) {
        throw new OfficialFollowError('invalidImage', 400, '二维码图片 Base64 格式无效')
    }
    const buf = Buffer.from(stripped, 'base64')
    if (!buf.length || buf.length > MAX_QR_IMAGE_BYTES) {
        throw new OfficialFollowError('invalidImage', 400, '二维码图片内容无效')
    }
    return buf
}

export function validateWechatOfficialQrUrl(rawUrl: string): string {
    const trimmed = String(rawUrl || '').trim()
    if (!trimmed || trimmed.length > 2048) {
        throw new OfficialFollowError('invalidQrUrl', 400, '请提供有效的微信二维码链接')
    }
    let parsed: URL
    try {
        parsed = new URL(trimmed)
    } catch {
        throw new OfficialFollowError('invalidQrUrl', 400, '二维码内容不是有效的微信链接')
    }
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
        throw new OfficialFollowError('invalidQrUrl', 400, '二维码链接协议不受支持')
    }
    if (parsed.username || parsed.password) {
        throw new OfficialFollowError('invalidQrUrl', 400, '二维码链接格式无效')
    }
    const host = parsed.hostname.toLowerCase()
    const path = parsed.pathname || ''
    const isWechatQrHost = host === 'weixin.qq.com' || host === 'u.wechat.com'
    const isValidPath = /^\/(?:r|q)\/[^/]+/i.test(path)
    if (!isWechatQrHost || !isValidPath) {
        throw new OfficialFollowError('unsupportedQr', 400, '仅支持微信个人/公众号二维码链接（weixin.qq.com/r/... 或 /q/...）')
    }
    return trimmed
}

export function isValidOfficialAccountUsername(username: string): boolean {
    return /^gh_[a-zA-Z0-9_-]{3,64}$/.test(String(username || '').trim())
}

function parseAppIdFromExternalInfo(raw?: string): string {
    if (!raw || typeof raw !== 'string') return ''
    try {
        const parsed = JSON.parse(raw)
        return typeof parsed?.Appid === 'string' ? parsed.Appid.trim() : ''
    } catch {
        return ''
    }
}

export async function resolveOfficialAccountFromQr(
    input: {qrUrl?: string; imageBuffer?: Buffer; wxid?: string},
    deps: OfficialFollowDeps = {},
): Promise<ResolvedOfficialAccount> {
    let rawUrl = input.qrUrl?.trim() || ''
    if (!rawUrl && input.imageBuffer) {
        rawUrl = await decodeQrCodeFromImage(input.imageBuffer)
    }
    const qrUrl = validateWechatOfficialQrUrl(rawUrl)
    const wxid = input.wxid?.trim() || await (deps.getWxid ?? resolveDefaultWxid)()

    const getA8Key = deps.getA8Key ?? (body => toolsApi.GetA8Key(body as any))
    const searchFriend = deps.searchFriend ?? (body => friendApi.Search(body as any))

    const a8Res = await getA8Key({
        Wxid: wxid,
        OpCode: 2,
        Scene: 4,
        CodeType: 19,
        CodeVersion: 1,
        ReqUrl: qrUrl.replace(/@qr$/i, ''),
        NetType: 'WIFI',
    })
    const a8Data = a8Res?.data
    let fullUrl = String(a8Data?.Data?.FullURL || '').trim()
    if (!fullUrl) {
        fullUrl = qrUrl.endsWith('@qr') ? qrUrl : `${qrUrl}@qr`
    }

    const searchRes = await searchFriend({
        Wxid: wxid,
        ToUserName: fullUrl,
        FromScene: 1,
        SearchScene: 2,
    })
    const sData = searchRes?.data
    const d = sData?.Data
    if (!sData?.Success || Number(sData?.Code) !== 0 || !d) {
        const reason = String(d?.BaseResponse?.errMsg?.string || sData?.Message || '未能查询到该二维码对应的公众号')
        throw new OfficialFollowError('qrLookupFailed', 400, reason)
    }

    const v1 = String(d.UserName?.string || d.UserName || '').trim()
    const v2 = String(d.AntispamTicket || '').trim()
    const nickName = String(d.NickName?.string || d.NickName || '').trim()
    const signature = String(d.Signature || '').trim()
    const alias = String(d.Alias || '').trim()
    const verifyFlag = Number(d.VerifyFlag || 0)
    const brandFlag = Number(d.CustomizedInfo?.BrandFlag || 0)
    const headImgUrl = String(d.BigHeadImgUrl || d.SmallHeadImgUrl || '').trim()
    const appId = parseAppIdFromExternalInfo(d.CustomizedInfo?.ExternalInfo)

    const isOfficial = isOfficialAccountVerifyFlag(verifyFlag) || brandFlag > 0 || Boolean(appId)
    if (!isOfficial) {
        throw new OfficialFollowError('notOfficialAccount', 400, '该二维码不是公众号（仅支持关注公众号）')
    }
    if (!v1) {
        throw new OfficialFollowError('qrLookupFailed', 400, '未能获取到公众号关注凭证')
    }

    return {
        qrUrl,
        fullUrl,
        v1,
        v2,
        nickName,
        signature,
        alias,
        verifyFlag,
        brandFlag,
        headImgUrl,
        appId,
    }
}

export async function followOfficialAccount(
    resolved: Pick<ResolvedOfficialAccount, 'v1' | 'v2'>,
    wxid?: string,
    deps: OfficialFollowDeps = {},
): Promise<{username: string}> {
    if (!resolved?.v1) {
        throw new OfficialFollowError('invalidTarget', 400, '缺少公众号关注凭证')
    }
    const account = wxid?.trim() || await (deps.getWxid ?? resolveDefaultWxid)()
    const sendFriendRequest = deps.sendFriendRequest ?? (body => friendApi.SendRequest(body as any))
    const res = await sendFriendRequest({
        Wxid: account,
        V1: resolved.v1,
        V2: resolved.v2 || '',
        Opcode: 1,
        Scene: 30,
        VerifyContent: '',
    })
    const payload = res?.data
    const ret = payload?.Data?.BaseResponse?.ret
    if (!payload?.Success || Number(payload?.Code) !== 0 || (ret !== undefined && Number(ret) !== 0)) {
        const msg = String(payload?.Data?.BaseResponse?.errMsg?.string || payload?.Message || '关注公众号失败')
        throw new OfficialFollowError('followFailed', 502, msg)
    }
    const username = String(payload?.Data?.Username || payload?.Data?.UserName || '').trim()
    if (!isValidOfficialAccountUsername(username)) {
        throw new OfficialFollowError('followFailed', 502, '关注结果未返回有效的公众号 ID')
    }
    return {username}
}

export async function sendTextToOfficialAccount(
    username: string,
    text: string,
    wxid?: string,
    deps: OfficialFollowDeps = {},
): Promise<{username: string; text: string; newMsgId?: string}> {
    const target = String(username || '').trim()
    if (!isValidOfficialAccountUsername(target)) {
        throw new OfficialFollowError('invalidOfficialUsername', 400, '仅允许向有效的公众号 ID（gh_...）发送消息')
    }
    const content = String(text || '').trim()
    if (!content || content.length > MAX_OFFICIAL_TEXT_LENGTH) {
        throw new OfficialFollowError('invalidMessage', 400, `消息内容须为 1–${MAX_OFFICIAL_TEXT_LENGTH} 个字符`)
    }
    const account = wxid?.trim() || await (deps.getWxid ?? resolveDefaultWxid)()
    const sendTxt = deps.sendTxt ?? (body => msgApi.SendTxt(body as any))
    const res = await sendTxt({
        Wxid: account,
        ToWxid: target,
        Content: content,
        Type: 1,
        At: '',
    })
    const payload = res?.data
    if (!payload?.Success || Number(payload?.Code) !== 0) {
        const msg = String(payload?.Message || '向公众号发送消息失败')
        throw new OfficialFollowError('sendFailed', 502, msg)
    }
    const item = payload?.Data?.List?.[0] ?? payload?.Data
    const rawNewMsgId = item?.NewMsgId ?? item?.newMsgId ?? item?.MsgId
    return {
        username: target,
        text: content,
        ...(rawNewMsgId !== undefined && rawNewMsgId !== null ? {newMsgId: String(rawNewMsgId)} : {}),
    }
}

export async function waitForOfficialAccountReplies(
    username: string,
    sinceMs: number,
    waitMs: number,
    waiter?: OfficialReplyWaiter,
): Promise<OfficialReplyMessage[]> {
    const boundedWait = Math.max(0, Math.min(MAX_WAIT_REPLY_MS, Math.floor(Number(waitMs) || 0)))
    if (boundedWait <= 0 || !waiter) return []

    const immediate = await waiter.fetchRecentIncoming(username, sinceMs).catch(() => [])
    if (immediate.length > 0) return immediate

    return await new Promise<OfficialReplyMessage[]>(resolve => {
        let done = false
        let timer: NodeJS.Timeout | undefined
        let settleTimer: NodeJS.Timeout | undefined
        let pollTimer: NodeJS.Timeout | undefined
        let unsub: (() => void) | undefined

        const finish = (replies: OfficialReplyMessage[]) => {
            if (done) return
            done = true
            if (timer) clearTimeout(timer)
            if (settleTimer) clearTimeout(settleTimer)
            if (pollTimer) clearInterval(pollTimer)
            unsub?.()
            resolve(replies)
        }

        const check = async () => {
            if (done) return
            const found = await waiter.fetchRecentIncoming(username, sinceMs).catch(() => [])
            if (found.length > 0 && !settleTimer) {
                // Allow a brief 600ms window to collect multi-bubble auto-replies.
                settleTimer = setTimeout(async () => {
                    const latest = await waiter.fetchRecentIncoming(username, sinceMs).catch(() => found)
                    finish(latest.length ? latest : found)
                }, 600)
            }
        }

        if (waiter.subscribe) {
            unsub = waiter.subscribe(event => {
                if (event.type === 'messages' && (!event.wxId || event.wxId === username)) {
                    void check()
                }
            })
        }
        pollTimer = setInterval(() => { void check() }, 1000)
        timer = setTimeout(async () => {
            const latest = await waiter.fetchRecentIncoming(username, sinceMs).catch(() => [])
            finish(latest)
        }, boundedWait)
    })
}

export async function followOfficialAndOptionallySend(
    input: {
        qrUrl?: string
        imageBuffer?: Buffer
        message?: string
        followDelayMs?: number
        waitReplyMs?: number
        wxid?: string
    },
    deps: OfficialFollowDeps = {},
    waiter?: OfficialReplyWaiter,
): Promise<{
    ok: true
    username: string
    nickName: string
    signature: string
    appId: string
    followed: true
    sent: boolean
    message?: string
    newMsgId?: string
    replies: OfficialReplyMessage[]
}> {
    const resolved = await resolveOfficialAccountFromQr(input, deps)
    const {username} = await followOfficialAccount(resolved, input.wxid, deps)

    const messageText = typeof input.message === 'string' ? input.message.trim() : ''
    let sent = false
    let newMsgId: string | undefined
    let replies: OfficialReplyMessage[] = []

    if (messageText) {
        const delayMs = input.followDelayMs === undefined
            ? DEFAULT_FOLLOW_DELAY_MS
            : Math.max(0, Math.min(MAX_FOLLOW_DELAY_MS, Math.floor(Number(input.followDelayMs) || 0)))
        if (delayMs > 0) {
            const sleep = deps.sleep ?? (ms => new Promise(r => setTimeout(r, ms)))
            await sleep(delayMs)
        }
        const sentAt = Date.now()
        const sentRes = await sendTextToOfficialAccount(username, messageText, input.wxid, deps)
        sent = true
        newMsgId = sentRes.newMsgId
        if (input.waitReplyMs && input.waitReplyMs > 0) {
            replies = await waitForOfficialAccountReplies(username, sentAt - 1000, input.waitReplyMs, waiter)
        }
    }

    return {
        ok: true,
        username,
        nickName: resolved.nickName,
        signature: resolved.signature,
        appId: resolved.appId,
        followed: true,
        sent,
        ...(sent ? {message: messageText} : {}),
        ...(newMsgId ? {newMsgId} : {}),
        replies,
    }
}
