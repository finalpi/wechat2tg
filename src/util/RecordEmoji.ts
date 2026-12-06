import axios from 'axios'
import {createDecipheriv, createHash} from 'node:crypto'
import {decodeHTML} from 'entities'

const DEFAULT_MAX_EMOJI_BYTES = 10 * 1024 * 1024
const DEFAULT_EMOJI_TIMEOUT_MS = 10_000
const WECHAT_CLIENT_UA = 'MicroMessenger Client'

export interface RecordEmojiPayload {
    md5?: string
    cdnUrl?: string
    encryptUrl?: string
    tpUrl?: string
    authKey?: string
    aesKey?: string
    width?: number
    height?: number
    emoticonType?: number
}

export interface RecordEmojiDownloadOptions {
    timeoutMs?: number
    maxBytes?: number
    onProgress?: (downloaded: number, total: number) => void
    fetchBuffer?: (url: string, headers: Record<string, string>) => Promise<Buffer>
}

export interface RecordEmojiDownloadResult {
    buffer: Buffer
    ext: 'gif' | 'png' | 'jpg' | 'webp'
    isAnimated: boolean
}

export function isAllowedRecordEmojiUrl(rawUrl: string): boolean {
    try {
        const parsed = new URL(rawUrl)
        if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') return false
        if (parsed.username || parsed.password) return false
        const host = parsed.hostname.toLowerCase()
        if (host === 'wwfile.work.weixin.qq.com') return true
        return /(?:^|\.)(?:qq\.com|qpic\.cn|qlogo\.cn|wechat\.com|gtimg\.cn)$/.test(host)
    } catch {
        return false
    }
}

export function sniffRecordEmojiImage(buffer: Buffer): {ext: 'gif' | 'png' | 'jpg' | 'webp'; isAnimated: boolean} | undefined {
    if (!Buffer.isBuffer(buffer) || buffer.length < 12) return undefined
    const head6 = buffer.subarray(0, 6).toString('ascii')
    if (head6 === 'GIF89a' || head6 === 'GIF87a') {
        return {ext: 'gif', isAnimated: true}
    }
    if (buffer[0] === 0x89 && buffer[1] === 0x50 && buffer[2] === 0x4e && buffer[3] === 0x47) {
        return {ext: 'png', isAnimated: false}
    }
    if (buffer[0] === 0xff && buffer[1] === 0xd8 && buffer[2] === 0xff) {
        return {ext: 'jpg', isAnimated: false}
    }
    if (buffer.subarray(0, 4).toString('ascii') === 'RIFF' && buffer.subarray(8, 12).toString('ascii') === 'WEBP') {
        return {ext: 'webp', isAnimated: buffer.includes(Buffer.from('ANIM'))}
    }
    return undefined
}

function normalizeEmojiUrl(raw?: string): string {
    if (!raw || typeof raw !== 'string') return ''
    return decodeHTML(raw).trim()
}

function normalizeMd5(raw?: string): string | undefined {
    if (!raw || typeof raw !== 'string') return undefined
    const trimmed = raw.trim().toLowerCase()
    return /^[0-9a-f]{32}$/.test(trimmed) ? trimmed : undefined
}

function matchesExpectedMd5(buffer: Buffer, expectedMd5?: string): boolean {
    if (!expectedMd5) return true
    return createHash('md5').update(buffer).digest('hex') === expectedMd5
}

export function decryptRecordEmojiBuffer(
    encrypted: Buffer,
    aesKeyHex: string,
    expectedMd5?: string,
): {buffer: Buffer; ext: 'gif' | 'png' | 'jpg' | 'webp'; isAnimated: boolean} | undefined {
    const trimmedKey = String(aesKeyHex || '').trim()
    if (!/^[0-9a-f]{32}$/i.test(trimmedKey) || !encrypted.length || encrypted.length % 16 !== 0) {
        return undefined
    }
    const key = Buffer.from(trimmedKey, 'hex')
    const normalizedMd5 = normalizeMd5(expectedMd5)

    // WeCom and WeChat record <emojiitem> payloads use AES-128-CBC (IV = key, PKCS7).
    // Keep AES-128-ECB as a verified fallback in case a variant uses ECB.
    const modes: Array<{algorithm: 'aes-128-cbc' | 'aes-128-ecb'; iv: Buffer | null}> = [
        {algorithm: 'aes-128-cbc', iv: key},
        {algorithm: 'aes-128-ecb', iv: null},
    ]
    for (const {algorithm, iv} of modes) {
        try {
            const decipher = createDecipheriv(algorithm, key, iv)
            decipher.setAutoPadding(true)
            const plain = Buffer.concat([decipher.update(encrypted), decipher.final()])
            const sniffed = sniffRecordEmojiImage(plain)
            if (sniffed && matchesExpectedMd5(plain, normalizedMd5)) {
                return {buffer: plain, ...sniffed}
            }
        } catch {
            // Try next mode.
        }
    }
    return undefined
}

async function defaultFetchEmojiBuffer(
    url: string,
    headers: Record<string, string>,
    timeoutMs: number,
    maxBytes: number,
    onProgress?: (downloaded: number, total: number) => void,
): Promise<Buffer> {
    if (!isAllowedRecordEmojiUrl(url)) {
        throw new Error('不支持的表情来源域名')
    }
    const response = await axios.get<ArrayBuffer>(url, {
        headers,
        responseType: 'arraybuffer',
        timeout: timeoutMs,
        maxContentLength: maxBytes,
        maxBodyLength: maxBytes,
        maxRedirects: 0,
        signal: AbortSignal.timeout(timeoutMs + 1000),
        onDownloadProgress: evt => {
            if (onProgress && evt.loaded > 0) {
                onProgress(evt.loaded, evt.total || evt.loaded)
            }
        },
    })
    const buf = Buffer.from(response.data)
    if (!buf.length || buf.length > maxBytes) {
        throw new Error('表情文件大小异常')
    }
    return buf
}

export async function downloadRecordEmojiBuffer(
    payload: RecordEmojiPayload | undefined,
    options?: RecordEmojiDownloadOptions,
): Promise<RecordEmojiDownloadResult> {
    if (!payload || typeof payload !== 'object') {
        throw new Error('缺少聊天记录表情参数')
    }
    const timeoutMs = options?.timeoutMs ?? DEFAULT_EMOJI_TIMEOUT_MS
    const maxBytes = options?.maxBytes ?? DEFAULT_MAX_EMOJI_BYTES
    const expectedMd5 = normalizeMd5(payload.md5)
    const aesKey = String(payload.aesKey || '').trim()
    const fetchBuf = options?.fetchBuffer
        ? (url: string, headers: Record<string, string>) => options.fetchBuffer!(url, headers)
        : (url: string, headers: Record<string, string>) =>
            defaultFetchEmojiBuffer(url, headers, timeoutMs, maxBytes, options?.onProgress)

    // 1. WeCom sticker: tpurlstring + authkey + AES-128-CBC
    const tpUrl = normalizeEmojiUrl(payload.tpUrl)
    if (tpUrl && aesKey) {
        try {
            const headers: Record<string, string> = {
                'User-Agent': WECHAT_CLIENT_UA,
                'Accept-Encoding': 'identity',
            }
            if (payload.authKey) headers.authkey = String(payload.authKey).trim()
            const raw = await fetchBuf(tpUrl, headers)
            const decrypted = decryptRecordEmojiBuffer(raw, aesKey, expectedMd5)
            if (decrypted) {
                options?.onProgress?.(decrypted.buffer.length, decrypted.buffer.length)
                return decrypted
            }
        } catch {
            // Fall through to remaining candidates.
        }
    }

    // 2. Personal WeChat sticker plaintext CDN URL
    const cdnUrl = normalizeEmojiUrl(payload.cdnUrl)
    if (cdnUrl) {
        try {
            const raw = await fetchBuf(cdnUrl, {'User-Agent': WECHAT_CLIENT_UA})
            const sniffed = sniffRecordEmojiImage(raw)
            if (sniffed && matchesExpectedMd5(raw, expectedMd5)) {
                options?.onProgress?.(raw.length, raw.length)
                return {buffer: raw, ...sniffed}
            }
        } catch {
            // Fall through to encrypted CDN URL.
        }
    }

    // 3. Personal WeChat sticker encrypted CDN URL + AES-128-CBC
    const encryptUrl = normalizeEmojiUrl(payload.encryptUrl)
    if (encryptUrl && aesKey) {
        try {
            const raw = await fetchBuf(encryptUrl, {'User-Agent': WECHAT_CLIENT_UA})
            const decrypted = decryptRecordEmojiBuffer(raw, aesKey, expectedMd5)
            if (decrypted) {
                options?.onProgress?.(decrypted.buffer.length, decrypted.buffer.length)
                return decrypted
            }
        } catch {
            // Exhausted all sources.
        }
    }

    throw new Error('聊天记录表情下载失败或已过期')
}
