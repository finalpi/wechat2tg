import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import {randomBytes} from 'node:crypto'
import {Transform, type TransformCallback} from 'node:stream'
import {pipeline} from 'node:stream/promises'
import axios from 'axios'
import sharp from 'sharp'
import {decodeHTML} from 'entities'
import {config} from '../config'
import {FormatUtils} from './FormatUtils'
import {LogUtils} from './LogUtil'

const MASK64 = 0xffffffffffffffffn
const GOLDEN64 = 0x9e3779b97f4a7c13n
export const WECHAT_CHANNELS_ENC_LEN = 131072
const BOT_API_VIDEO_MAX_BYTES = 48 * 1024 * 1024
const HARD_VIDEO_MAX_BYTES = 512 * 1024 * 1024
const IMAGE_MAX_BYTES = 15 * 1024 * 1024

const logger = LogUtils.config().getLogger('WechatChannels')

export interface ParsedFinderMediaXml {
    mediaType: number
    url: string
    thumbUrl: string
    coverUrl: string
    width: number
    height: number
    videoPlayDuration: number
}

export interface ParsedFinderFeed {
    isLive: boolean
    objectId: string
    objectNonceId: string
    feedType: number
    nickname: string
    username: string
    avatar: string
    desc: string
    mediaCount: number
    mediaList: ParsedFinderMediaXml[]
}

export interface FinderMediaSpecItem {
    fileFormat: string
    firstLoadBytes?: number
    bitRate?: number
    codingFormat?: string
    width?: number
    height?: number
    durationMs?: number
    videoBitrate?: number
    levelOrder?: number
}

export interface FinderMediaItem {
    url: string
    urlToken?: string
    thumbUrl?: string
    thumbUrlToken?: string
    coverUrl?: string
    coverUrlToken?: string
    mediaType: number
    videoPlayLen?: number
    width?: number
    height?: number
    md5Sum?: string
    fileSize?: number
    bitrate?: number
    decodeKey?: string
    specs?: FinderMediaSpecItem[]
}

export interface FinderObjectDetail {
    ret?: number
    errMsg?: string
    objectId: string
    nickname?: string
    username?: string
    objectNonceId?: string
    description?: string
    mediaType?: number
    createTime?: number
    media?: FinderMediaItem[]
}

export interface ChannelsDownloadTarget {
    url: string
    width: number
    height: number
    duration: number
    fileFormat: string
    decodeKey: string
    isEncrypted: boolean
}

export type ChannelsPreviewCard =
    | {
        kind: 'photo'
        fileName: string
        file: Buffer
        caption: string
        canResolveVideo: boolean
        nickname: string
        desc: string
        durationSec: number
    }
    | {
        kind: 'text'
        body: string
        caption: string
        canResolveVideo: boolean
        nickname: string
        desc: string
        durationSec: number
    }

export type ResolvedChannelsMessage =
    | {
        kind: 'video'
        fileName: string
        file: Buffer
        filePath?: string
        fileSize: number
        width?: number
        height?: number
        duration?: number
        thumbnail?: Buffer
        caption: string
    }
    | {
        kind: 'photo'
        fileName: string
        file: Buffer
        caption: string
    }
    | {
        kind: 'text'
        body: string
    }

function extractXmlBlock(xml: string, tag: string): string {
    const match = new RegExp(`<${tag}(?:\\s[^>]*)?>([\\s\\S]*?)<\\/${tag}>`, 'i').exec(xml)
    return match ? match[1] : ''
}

function extractXmlTagText(xml: string, tag: string): string {
    const raw = extractXmlBlock(xml, tag).trim()
    if (!raw) return ''
    const cdata = /^<!\[CDATA\[([\s\S]*?)\]\]>$/.exec(raw)
    return decodeHTML((cdata ? cdata[1] : raw).trim())
}

function extractAllXmlBlocks(xml: string, tag: string): string[] {
    const regex = new RegExp(`<${tag}(?:\\s[^>]*)?>([\\s\\S]*?)<\\/${tag}>`, 'gi')
    const blocks: string[] = []
    let match: RegExpExecArray | null
    while ((match = regex.exec(xml)) !== null) {
        blocks.push(match[1])
    }
    return blocks
}

function toNumber(value: string): number {
    const n = Number(value)
    return Number.isFinite(n) && n > 0 ? n : 0
}

/**
 * Parse WeChat Channels (<finderFeed> / <finderLive>) XML while keeping 64-bit
 * objectId intact as a decimal string (avoiding JS Number precision loss).
 */
export function parseFinderFeedXml(xml: string): ParsedFinderFeed | undefined {
    if (!xml || typeof xml !== 'string') return undefined
    const liveBlock = extractXmlBlock(xml, 'finderLive')
    const feedBlock = extractXmlBlock(xml, 'finderFeed')
    const block = feedBlock || liveBlock
    if (!block) return undefined
    const isLive = !feedBlock && Boolean(liveBlock)

    const objectId = extractXmlTagText(block, 'objectId')
    const objectNonceId = extractXmlTagText(block, 'objectNonceId')
    const nickname = extractXmlTagText(block, 'nickname')
    const username = extractXmlTagText(block, 'username')
    const avatar = extractXmlTagText(block, 'avatar') || extractXmlTagText(block, 'headUrl')
    const desc = extractXmlTagText(block, 'desc')
    const feedType = Math.trunc(toNumber(extractXmlTagText(block, 'feedType')))
    const mediaCount = Math.trunc(toNumber(extractXmlTagText(block, 'mediaCount')))

    const mediaList: ParsedFinderMediaXml[] = []
    const mediaListBlock = extractXmlBlock(block, 'mediaList')
    for (const mediaBlock of extractAllXmlBlocks(mediaListBlock || block, 'media')) {
        mediaList.push({
            mediaType: Math.trunc(toNumber(extractXmlTagText(mediaBlock, 'mediaType'))),
            url: extractXmlTagText(mediaBlock, 'url'),
            thumbUrl: extractXmlTagText(mediaBlock, 'thumbUrl'),
            coverUrl: extractXmlTagText(mediaBlock, 'coverUrl'),
            width: toNumber(extractXmlTagText(mediaBlock, 'width')),
            height: toNumber(extractXmlTagText(mediaBlock, 'height')),
            videoPlayDuration: Math.round(toNumber(extractXmlTagText(mediaBlock, 'videoPlayDuration'))),
        })
    }
    if (isLive && mediaList.length === 0) {
        const coverUrl = extractXmlTagText(block, 'coverUrl') || extractXmlTagText(block, 'mediaCoverUrl')
        if (coverUrl) {
            mediaList.push({
                mediaType: 9,
                url: '',
                thumbUrl: coverUrl,
                coverUrl,
                width: toNumber(extractXmlTagText(block, 'width')),
                height: toNumber(extractXmlTagText(block, 'height')),
                videoPlayDuration: 0,
            })
        }
    }

    if (!objectId && !nickname && !desc && mediaList.length === 0) return undefined
    return {
        isLive,
        objectId,
        objectNonceId,
        feedType,
        nickname,
        username,
        avatar,
        desc,
        mediaCount: mediaCount || mediaList.length,
        mediaList,
    }
}

function isAllowedChannelsMediaUrl(rawUrl: string): boolean {
    try {
        const parsed = new URL(rawUrl)
        if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return false
        const host = parsed.hostname.toLowerCase()
        return host === 'qq.com' || host.endsWith('.qq.com')
            || host === 'qlogo.cn' || host.endsWith('.qlogo.cn')
            || host === 'qpic.cn' || host.endsWith('.qpic.cn')
            || host === 'wechat.com' || host.endsWith('.wechat.com')
    } catch {
        return false
    }
}

class Isaac64 {
    private randCnt = 255
    private readonly seed = new BigUint64Array(256)
    private readonly mm = new BigUint64Array(256)
    private aa = 0n
    private bb = 0n
    private cc = 0n

    constructor(seedValue: bigint) {
        this.init(seedValue & MASK64)
    }

    private init(encKey: bigint): void {
        let a = GOLDEN64, b = GOLDEN64, c = GOLDEN64, d = GOLDEN64
        let e = GOLDEN64, f = GOLDEN64, g = GOLDEN64, h = GOLDEN64

        this.seed[0] = encKey

        const mix = () => {
            a = (a - e) & MASK64; f = (f ^ (h >> 9n)) & MASK64; h = (h + a) & MASK64
            b = (b - f) & MASK64; g = (g ^ ((a << 9n) & MASK64)) & MASK64; a = (a + b) & MASK64
            c = (c - g) & MASK64; h = (h ^ (b >> 23n)) & MASK64; b = (b + c) & MASK64
            d = (d - h) & MASK64; a = (a ^ ((c << 15n) & MASK64)) & MASK64; c = (c + d) & MASK64
            e = (e - a) & MASK64; b = (b ^ (d >> 14n)) & MASK64; d = (d + e) & MASK64
            f = (f - b) & MASK64; c = (c ^ ((e << 20n) & MASK64)) & MASK64; e = (e + f) & MASK64
            g = (g - c) & MASK64; d = (d ^ (f >> 17n)) & MASK64; f = (f + g) & MASK64
            h = (h - d) & MASK64; e = (e ^ ((g << 14n) & MASK64)) & MASK64; g = (g + h) & MASK64
        }

        for (let i = 0; i < 4; i++) mix()

        for (let i = 0; i < 256; i += 8) {
            a = (a + this.seed[i]) & MASK64
            b = (b + this.seed[i + 1]) & MASK64
            c = (c + this.seed[i + 2]) & MASK64
            d = (d + this.seed[i + 3]) & MASK64
            e = (e + this.seed[i + 4]) & MASK64
            f = (f + this.seed[i + 5]) & MASK64
            g = (g + this.seed[i + 6]) & MASK64
            h = (h + this.seed[i + 7]) & MASK64
            mix()
            this.mm[i] = a; this.mm[i + 1] = b; this.mm[i + 2] = c; this.mm[i + 3] = d
            this.mm[i + 4] = e; this.mm[i + 5] = f; this.mm[i + 6] = g; this.mm[i + 7] = h
        }

        for (let i = 0; i < 256; i += 8) {
            a = (a + this.mm[i]) & MASK64
            b = (b + this.mm[i + 1]) & MASK64
            c = (c + this.mm[i + 2]) & MASK64
            d = (d + this.mm[i + 3]) & MASK64
            e = (e + this.mm[i + 4]) & MASK64
            f = (f + this.mm[i + 5]) & MASK64
            g = (g + this.mm[i + 6]) & MASK64
            h = (h + this.mm[i + 7]) & MASK64
            mix()
            this.mm[i] = a; this.mm[i + 1] = b; this.mm[i + 2] = c; this.mm[i + 3] = d
            this.mm[i + 4] = e; this.mm[i + 5] = f; this.mm[i + 6] = g; this.mm[i + 7] = h
        }

        this.refill()
    }

    private refill(): void {
        this.cc = (this.cc + 1n) & MASK64
        this.bb = (this.bb + this.cc) & MASK64

        for (let i = 0; i < 256; i++) {
            const mod = i & 3
            if (mod === 0) {
                this.aa = (~(this.aa ^ ((this.aa << 21n) & MASK64))) & MASK64
            } else if (mod === 1) {
                this.aa = (this.aa ^ (this.aa >> 5n)) & MASK64
            } else if (mod === 2) {
                this.aa = (this.aa ^ ((this.aa << 12n) & MASK64)) & MASK64
            } else {
                this.aa = (this.aa ^ (this.aa >> 33n)) & MASK64
            }

            this.aa = (this.aa + this.mm[(i + 128) & 255]) & MASK64
            const x = this.mm[i]
            const y = (this.mm[Number((x >> 3n) & 255n)] + this.aa + this.bb) & MASK64
            this.mm[i] = y
            this.bb = (this.mm[Number((y >> 11n) & 255n)] + x) & MASK64
            this.seed[i] = this.bb
        }
    }

    nextUint64(): bigint {
        const result = this.seed[this.randCnt]
        if (this.randCnt === 0) {
            this.refill()
            this.randCnt = 255
        } else {
            this.randCnt--
        }
        return result
    }
}

export function createIsaac64Keystream(decodeKey: string | bigint, length = WECHAT_CHANNELS_ENC_LEN): Buffer {
    const seed = typeof decodeKey === 'bigint' ? decodeKey : BigInt(String(decodeKey).trim())
    const rng = new Isaac64(seed)
    const out = Buffer.allocUnsafe(length)
    const word = Buffer.allocUnsafe(8)
    for (let offset = 0; offset < length; offset += 8) {
        word.writeBigUInt64BE(rng.nextUint64(), 0)
        const copyLen = Math.min(8, length - offset)
        word.copy(out, offset, 0, copyLen)
    }
    return out
}

export function decryptWechatChannelsBuffer(data: Buffer, decodeKey: string | bigint, encLen = WECHAT_CHANNELS_ENC_LEN): Buffer {
    const keyStr = typeof decodeKey === 'bigint' ? decodeKey.toString() : String(decodeKey || '').trim()
    if (!keyStr || keyStr === '0' || data.length === 0) return data
    const limit = Math.min(encLen, data.length)
    const keystream = createIsaac64Keystream(keyStr, limit)
    const out = Buffer.from(data)
    for (let i = 0; i < limit; i++) {
        out[i] ^= keystream[i]
    }
    return out
}

export function createChannelsDecryptTransform(decodeKey: string, encLen = WECHAT_CHANNELS_ENC_LEN): Transform {
    const trimmed = String(decodeKey || '').trim()
    const keystream = trimmed && trimmed !== '0' ? createIsaac64Keystream(trimmed, encLen) : undefined
    let offset = 0
    return new Transform({
        transform(chunk: Buffer, _encoding: BufferEncoding, callback: TransformCallback) {
            if (!keystream || offset >= keystream.length) {
                offset += chunk.length
                callback(null, chunk)
                return
            }
            const out = Buffer.from(chunk)
            const xorLen = Math.min(out.length, keystream.length - offset)
            for (let i = 0; i < xorLen; i++) {
                out[i] ^= keystream[offset + i]
            }
            offset += out.length
            callback(null, out)
        },
    })
}

export function hasMp4FtypMagic(header: Buffer): boolean {
    if (header.length < 12) return false
    const limit = Math.min(header.length, 32)
    return header.subarray(0, limit).includes(Buffer.from('ftyp', 'ascii'))
}

function appendUrlToken(baseUrl: string, token?: string): string {
    const base = String(baseUrl || '').trim()
    const tok = String(token || '').trim()
    if (!base) return ''
    if (!tok) return base
    if (base.includes(tok)) return base
    if (tok.startsWith('&') || tok.startsWith('?')) {
        if (base.includes('?')) return base + (tok.startsWith('?') ? '&' + tok.slice(1) : tok)
        return base + (tok.startsWith('&') ? '?' + tok.slice(1) : tok)
    }
    return base + (base.includes('?') ? '&' : '?') + tok
}

function estimateSpecBytes(spec: FinderMediaSpecItem, durationSec: number): number {
    const dur = spec.durationMs ? spec.durationMs / 1000 : durationSec
    const kbps = spec.videoBitrate || (spec.bitRate ? spec.bitRate * 8 : 0)
    if (!dur || !kbps) return 0
    return Math.ceil((kbps * 1000 / 8) * dur * 1.15)
}

/**
 * Pick the cleanest Telegram-playable video spec (preferring H.264 for instant
 * native playback across all Telegram clients without transcoding).
 */
export function selectChannelsDownloadTarget(media: FinderMediaItem, maxBytes = BOT_API_VIDEO_MAX_BYTES): ChannelsDownloadTarget | undefined {
    const baseSigned = appendUrlToken(media.url, media.urlToken)
    if (!baseSigned) return undefined
    const duration = Math.round(media.videoPlayLen || 0)
    const decodeKey = String(media.decodeKey || '').trim()
    const isEncrypted = Boolean(decodeKey && decodeKey !== '0')

    const specs = Array.isArray(media.specs) ? media.specs.filter(s => s?.fileFormat) : []
    const scoreSpec = (spec: FinderMediaSpecItem) => {
        const pixels = (spec.width || 0) * (spec.height || 0)
        const rate = spec.videoBitrate || spec.bitRate || 0
        const orderBonus = spec.levelOrder ? -spec.levelOrder : 0
        return pixels * 1000 + rate * 10 + orderBonus
    }

    const h264 = specs
        .filter(s => String(s.codingFormat || '').toLowerCase() === 'h264')
        .sort((a, b) => scoreSpec(b) - scoreSpec(a))
    const h265 = specs
        .filter(s => String(s.codingFormat || '').toLowerCase() !== 'h264')
        .sort((a, b) => scoreSpec(b) - scoreSpec(a))

    const pickFrom = (list: FinderMediaSpecItem[]) => {
        if (list.length === 0) return undefined
        const fitting = list.find(spec => {
            const est = estimateSpecBytes(spec, duration)
            return est === 0 || est <= maxBytes
        })
        return fitting || list[list.length - 1]
    }

    const chosen = pickFrom(h264) || pickFrom(h265)
    if (chosen) {
        const sep = baseSigned.includes('?') ? '&' : '?'
        return {
            url: `${baseSigned}${sep}X-snsvideoflag=${encodeURIComponent(chosen.fileFormat)}`,
            width: Math.round(chosen.width || media.width || 0),
            height: Math.round(chosen.height || media.height || 0),
            duration: chosen.durationMs ? Math.round(chosen.durationMs / 1000) : duration,
            fileFormat: chosen.fileFormat,
            decodeKey,
            isEncrypted,
        }
    }

    return {
        url: baseSigned,
        width: Math.round(media.width || 0),
        height: Math.round(media.height || 0),
        duration,
        fileFormat: '',
        decodeKey,
        isEncrypted,
    }
}

export function formatDurationBadge(seconds?: number): string {
    const total = Math.round(seconds || 0)
    if (total <= 0) return ''
    const h = Math.floor(total / 3600)
    const m = Math.floor((total % 3600) / 60)
    const s = total % 60
    const pad = (n: number) => String(n).padStart(2, '0')
    return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${m}:${pad(s)}`
}

function normalizeDescription(desc: string): string {
    return String(desc || '')
        .replace(/\r\n?/g, '\n')
        .split('\n')
        .map(line => line.trimEnd())
        .join('\n')
        .replace(/\n{3,}/g, '\n\n')
        .trim()
}

function truncateText(text: string, maxChars: number): string {
    const chars = Array.from(text)
    if (chars.length <= maxChars) return text
    return chars.slice(0, Math.max(1, maxChars - 1)).join('').trimEnd() + '…'
}

/**
 * Clean, minimal Telegram HTML caption for WeChat Channels messages.
 * Matches the link-header aesthetic without noisy emoji clutter.
 */
export function formatChannelsCaption(identity: string, meta: {
    nickname?: string
    desc?: string
    durationSec?: number
    isLive?: boolean
    isVideo?: boolean
    isFallback?: boolean
}): string {
    const lines: string[] = []
    if (identity?.trim()) lines.push(identity.trim())

    const author = String(meta.nickname || '').trim()
    const dur = meta.isFallback ? formatDurationBadge(meta.durationSec) : ''
    const tag = meta.isLive
        ? '视频号直播'
        : !meta.isVideo && !meta.isFallback
            ? '视频号图文'
            : dur
                ? `视频号 · ${dur}`
                : '视频号'

    if (author) {
        lines.push(`<b>${FormatUtils.escapeHtml(author)}</b> · <code>${tag}</code>`)
    } else {
        lines.push(`<code>${tag}</code>`)
    }

    const cleanDesc = normalizeDescription(meta.desc || '')
    if (cleanDesc) {
        const headerChars = lines.join('\n').length
        const budget = Math.max(80, 920 - headerChars)
        const bounded = truncateText(cleanDesc, budget)
        const escaped = FormatUtils.escapeHtml(bounded)
        const lineCount = bounded.split('\n').length
        if (bounded.length > 140 || lineCount > 3) {
            lines.push(`<blockquote expandable>${escaped}</blockquote>`)
        } else {
            lines.push(escaped)
        }
    }

    return lines.join('\n')
}

async function fetchFinderCommentDetail(wxid: string, objectId: string, objectNonceId: string): Promise<FinderObjectDetail | undefined> {
    const baseApi = String(config.BASE_API || '').trim().replace(/\/+$/, '')
    if (!baseApi || !wxid || !objectId) return undefined
    const response = await axios.post(`${baseApi}/Finder/GetCommentDetail`, {
        Wxid: wxid,
        ObjectId: objectId,
        ObjectNonceId: objectNonceId,
    }, {
        timeout: 15000,
    })
    const payload = response?.data
    if (!payload || payload.Code !== 0 || !payload.Data) {
        throw new Error(payload?.Message || `Finder detail failed (code=${payload?.Code})`)
    }
    return payload.Data as FinderObjectDetail
}

async function downloadImageBuffer(url: string): Promise<Buffer | undefined> {
    if (!url || !isAllowedChannelsMediaUrl(url)) return undefined
    const res = await axios.get<ArrayBuffer>(url, {
        responseType: 'arraybuffer',
        timeout: 12000,
        maxContentLength: IMAGE_MAX_BYTES,
        maxBodyLength: IMAGE_MAX_BYTES,
    })
    const buf = Buffer.from(res.data)
    return buf.length > 0 ? buf : undefined
}

async function prepareVideoThumbnail(coverUrl: string): Promise<Buffer | undefined> {
    try {
        const raw = await downloadImageBuffer(coverUrl)
        if (!raw) return undefined
        const thumb = await sharp(raw)
            .resize(320, 320, {fit: 'inside', withoutEnlargement: true})
            .jpeg({quality: 82})
            .toBuffer()
        return thumb.length > 0 && thumb.length <= 200 * 1024 ? thumb : undefined
    } catch {
        return undefined
    }
}

async function downloadChannelsVideoToTempFile(
    url: string,
    decodeKey: string,
    maxBytes: number,
    onProgress?: (downloaded: number, total: number) => void,
    estimatedTotalBytes = 0,
): Promise<{filePath: string; fileSize: number; header: Buffer}> {
    if (!isAllowedChannelsMediaUrl(url)) {
        throw new Error('Disallowed channels media URL')
    }
    const dir = path.join(os.tmpdir(), 'wechat2tg-channels')
    await fs.promises.mkdir(dir, {recursive: true})
    const filePath = path.join(dir, `channels-${Date.now()}-${randomBytes(6).toString('hex')}.mp4`)

    const response = await axios.get(url, {
        responseType: 'stream',
        timeout: 90000,
        maxRedirects: 5,
    })

    const contentLength = Number(response.headers['content-length'] || 0)
    const effectiveTotal = contentLength > 0 ? contentLength : estimatedTotalBytes
    if (contentLength > maxBytes) {
        response.data?.destroy?.()
        throw new Error(`Channels video exceeds limit (${contentLength} > ${maxBytes})`)
    }

    let written = 0
    const headerChunks: Buffer[] = []
    let headerLen = 0
    const limiter = new Transform({
        transform(chunk: Buffer, _enc: BufferEncoding, cb: TransformCallback) {
            written += chunk.length
            if (written > maxBytes) {
                cb(new Error(`Channels video exceeds limit (${written} > ${maxBytes})`))
                return
            }
            if (headerLen < 32) {
                const need = Math.min(chunk.length, 32 - headerLen)
                headerChunks.push(Buffer.from(chunk.subarray(0, need)))
                headerLen += need
            }
            onProgress?.(written, effectiveTotal)
            cb(null, chunk)
        },
    })

    try {
        const decryptor = createChannelsDecryptTransform(decodeKey, WECHAT_CHANNELS_ENC_LEN)
        await pipeline(response.data, decryptor, limiter, fs.createWriteStream(filePath))
        onProgress?.(written, effectiveTotal || written)
        return {filePath, fileSize: written, header: Buffer.concat(headerChunks)}
    } catch (error) {
        await fs.promises.unlink(filePath).catch(() => undefined)
        throw error
    }
}

export async function buildWechatChannelsPreview(
    xml: string,
    identity: string,
    options?: { downloadCover?: (url: string) => Promise<Buffer | undefined> },
): Promise<ChannelsPreviewCard | undefined> {
    const parsed = parseFinderFeedXml(xml)
    if (!parsed) return undefined

    const firstMedia = parsed.mediaList[0]
    const coverUrl = firstMedia?.coverUrl || firstMedia?.thumbUrl || ''
    const durationSec = firstMedia?.videoPlayDuration || 0
    const isVideoFeed = !parsed.isLive && (parsed.feedType === 4 || firstMedia?.mediaType === 4 || (parsed.feedType === 0 && Boolean(parsed.objectId)))
    const canResolveVideo = isVideoFeed && Boolean(parsed.objectId)

    const caption = formatChannelsCaption(identity, {
        nickname: parsed.nickname,
        desc: parsed.desc,
        durationSec,
        isLive: parsed.isLive,
        isVideo: isVideoFeed,
        isFallback: isVideoFeed,
    })
    const body = formatChannelsCaption('', {
        nickname: parsed.nickname,
        desc: parsed.desc,
        durationSec,
        isLive: parsed.isLive,
        isVideo: isVideoFeed,
        isFallback: isVideoFeed,
    })

    if (coverUrl) {
        try {
            const coverBuf = await (options?.downloadCover ?? downloadImageBuffer)(coverUrl)
            if (coverBuf && coverBuf.length > 0) {
                return {
                    kind: 'photo',
                    fileName: `channels-preview-${parsed.objectId || 'cover'}.jpg`,
                    file: coverBuf,
                    caption,
                    canResolveVideo,
                    nickname: parsed.nickname,
                    desc: parsed.desc,
                    durationSec,
                }
            }
        } catch {
            // Fall back to text preview card if cover download fails.
        }
    }

    return {
        kind: 'text',
        body,
        caption,
        canResolveVideo,
        nickname: parsed.nickname,
        desc: parsed.desc,
        durationSec,
    }
}

export function formatChannelsProgressCaption(baseCaption: string, params: {
    stageLabel: string
    percent: number
    transferredBytes?: number
    totalBytes?: number
}): string {
    const pct = Math.max(0, Math.min(100, Math.round(params.percent || 0)))
    const filled = Math.round(pct / 10)
    const bar = '█'.repeat(filled) + '░'.repeat(10 - filled)
    const fmt = (bytes: number) => {
        if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
        const units = ['B', 'KB', 'MB', 'GB']
        let val = bytes
        let idx = 0
        while (val >= 1024 && idx < units.length - 1) {
            val /= 1024
            idx++
        }
        return `${val >= 10 || idx === 0 ? val.toFixed(0) : val.toFixed(1)} ${units[idx]}`
    }
    const sizeText = params.totalBytes && params.totalBytes > 0
        ? ` (${fmt(params.transferredBytes || 0)} / ${fmt(params.totalBytes)})`
        : params.transferredBytes && params.transferredBytes > 0
            ? ` (${fmt(params.transferredBytes)})`
            : ''
    const progressBlock = `⏳ ${FormatUtils.escapeHtml(params.stageLabel)}\n<code>[${bar}] ${pct}%${sizeText}</code>`
    const trimmedBase = String(baseCaption || '').trim()
    if (!trimmedBase) return progressBlock
    if (trimmedBase.length + progressBlock.length + 2 <= 1000) {
        return `${trimmedBase}\n\n${progressBlock}`
    }
    const firstTwoLines = trimmedBase.split('\n').slice(0, 2).join('\n')
    return `${firstTwoLines}\n\n${progressBlock}`
}

export interface ResolveChannelsOptions {
    maxVideoBytes?: number
    botApiMaxBytes?: number
    strictVideo?: boolean
    onProgress?: (downloaded: number, total: number) => void
    fetchDetail?: (wxid: string, objectId: string, objectNonceId: string) => Promise<FinderObjectDetail | undefined>
}

export async function resolveWechatChannelsMessage(
    xml: string,
    wxid: string,
    identity: string,
    options: ResolveChannelsOptions = {},
): Promise<ResolvedChannelsMessage | undefined> {
    const parsed = parseFinderFeedXml(xml)
    if (!parsed) return undefined

    const xmlFirstMedia = parsed.mediaList[0]
    const xmlCoverUrl = xmlFirstMedia?.coverUrl || xmlFirstMedia?.thumbUrl || ''
    const maxVideoBytes = options.maxVideoBytes ?? HARD_VIDEO_MAX_BYTES
    const botApiMaxBytes = options.botApiMaxBytes ?? BOT_API_VIDEO_MAX_BYTES

    let nickname = parsed.nickname
    let desc = parsed.desc
    let durationSec = xmlFirstMedia?.videoPlayDuration || 0
    let coverUrl = xmlCoverUrl

    if (!parsed.isLive && parsed.objectId && wxid) {
        try {
            const detail = await (options.fetchDetail ?? fetchFinderCommentDetail)(wxid, parsed.objectId, parsed.objectNonceId)
            if (detail) {
                if (detail.nickname) nickname = detail.nickname
                if (detail.description) desc = detail.description
                const firstMedia = detail.media?.[0]
                if (firstMedia) {
                    const freshCover = appendUrlToken(firstMedia.coverUrl || firstMedia.thumbUrl || '', firstMedia.coverUrl ? firstMedia.coverUrlToken : firstMedia.thumbUrlToken)
                    if (freshCover) coverUrl = freshCover
                    if (firstMedia.videoPlayLen) durationSec = Math.round(firstMedia.videoPlayLen)

                    if (firstMedia.mediaType === 4 && firstMedia.url) {
                        const target = selectChannelsDownloadTarget(firstMedia, botApiMaxBytes)
                        if (target) {
                            const [downloaded, thumbnail] = await Promise.all([
                                downloadChannelsVideoToTempFile(
                                    target.url,
                                    target.decodeKey,
                                    maxVideoBytes,
                                    options.onProgress,
                                    firstMedia.fileSize || 0,
                                ),
                                coverUrl ? prepareVideoThumbnail(coverUrl) : Promise.resolve(undefined),
                            ])
                            if (target.isEncrypted && !hasMp4FtypMagic(downloaded.header)) {
                                // Some streams arrive unencrypted despite carrying a decodeKey; re-check before failing.
                                const unencryptedCheck = decryptWechatChannelsBuffer(downloaded.header, target.decodeKey, downloaded.header.length)
                                if (hasMp4FtypMagic(unencryptedCheck)) {
                                    // Un-XOR the first 128 KiB back to raw plaintext
                                    const fullRaw = await fs.promises.readFile(downloaded.filePath)
                                    const restored = decryptWechatChannelsBuffer(fullRaw, target.decodeKey, WECHAT_CHANNELS_ENC_LEN)
                                    await fs.promises.writeFile(downloaded.filePath, restored)
                                } else {
                                    await fs.promises.unlink(downloaded.filePath).catch(() => undefined)
                                    throw new Error('Decrypted channels video missing MP4 ftyp header')
                                }
                            }
                            const caption = formatChannelsCaption(identity, {
                                nickname,
                                desc,
                                durationSec: target.duration || durationSec,
                                isVideo: true,
                                isFallback: false,
                            })
                            if (downloaded.fileSize <= botApiMaxBytes) {
                                const file = await fs.promises.readFile(downloaded.filePath)
                                await fs.promises.unlink(downloaded.filePath).catch(() => undefined)
                                return {
                                    kind: 'video',
                                    fileName: `channels-${parsed.objectId}.mp4`,
                                    file,
                                    fileSize: downloaded.fileSize,
                                    width: target.width || Math.round(xmlFirstMedia?.width || 0) || undefined,
                                    height: target.height || Math.round(xmlFirstMedia?.height || 0) || undefined,
                                    duration: target.duration || durationSec || undefined,
                                    thumbnail,
                                    caption,
                                }
                            }
                            return {
                                kind: 'video',
                                fileName: `channels-${parsed.objectId}.mp4`,
                                file: Buffer.alloc(0),
                                filePath: downloaded.filePath,
                                fileSize: downloaded.fileSize,
                                width: target.width || Math.round(xmlFirstMedia?.width || 0) || undefined,
                                height: target.height || Math.round(xmlFirstMedia?.height || 0) || undefined,
                                duration: target.duration || durationSec || undefined,
                                thumbnail,
                                caption,
                            }
                        }
                    } else if (firstMedia.mediaType === 2) {
                        const photoUrl = appendUrlToken(firstMedia.url, firstMedia.urlToken) || coverUrl
                        const photoBuf = await downloadImageBuffer(photoUrl)
                        if (photoBuf) {
                            return {
                                kind: 'photo',
                                fileName: `channels-${parsed.objectId}.jpg`,
                                file: photoBuf,
                                caption: formatChannelsCaption(identity, {
                                    nickname,
                                    desc,
                                    isVideo: false,
                                    isFallback: false,
                                }),
                            }
                        }
                    }
                }
            }
        } catch (error) {
            if (options.strictVideo) throw error
            logger.warn(`视频号媒体解析降级为封面卡片: objectId=${parsed.objectId}, error=${(error as Error)?.message || error}`)
        }
    }
    if (options.strictVideo) {
        throw new Error('该视频号暂不支持解析视频或已失效')
    }

    const fallbackCaption = formatChannelsCaption(identity, {
        nickname,
        desc,
        durationSec,
        isLive: parsed.isLive,
        isVideo: !parsed.isLive && parsed.feedType === 4,
        isFallback: !parsed.isLive,
    })

    if (coverUrl) {
        try {
            const coverBuf = await downloadImageBuffer(coverUrl)
            if (coverBuf) {
                return {
                    kind: 'photo',
                    fileName: `channels-${parsed.objectId || 'cover'}.jpg`,
                    file: coverBuf,
                    caption: fallbackCaption,
                }
            }
        } catch {
            // Fall back to clean text card if cover download also fails.
        }
    }

    return {
        kind: 'text',
        body: formatChannelsCaption('', {
            nickname,
            desc,
            durationSec,
            isLive: parsed.isLive,
            isVideo: !parsed.isLive && parsed.feedType === 4,
            isFallback: !parsed.isLive,
        }),
    }
}
