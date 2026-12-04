import {createDecipheriv, createHash, randomBytes} from 'node:crypto'
import fs from 'node:fs'
import https from 'node:https'
import path from 'node:path'
import {XMLParser} from 'fast-xml-parser'

const APPROVED_TP_MEDIA_HOSTS = new Set(['wwfile.work.weixin.qq.com'])
const TP_CHUNK_BYTES = 512 * 1024
const TP_MIN_CHUNK_BYTES = 64 * 1024
const TP_MAX_CHUNKS = 16_384
const TP_CHUNK_TIMEOUT_MS = 60_000
const TP_CHUNK_MAX_RETRIES = 3
const TP_PARALLEL_WORKERS = (() => {
    const parsed = Number.parseInt(String(process.env.WECHAT_TP_DOWNLOAD_WORKERS || ''), 10)
    if (!Number.isFinite(parsed) || parsed < 1) return 16
    return Math.min(24, parsed)
})()
const TP_USER_AGENT = 'MicroMessenger Client'
const tpHttpsAgent = new https.Agent({
    keepAlive: true,
    maxSockets: 28,
    maxFreeSockets: 16,
    keepAliveMsecs: 30_000,
})

const MAX_TP_IMAGE_BYTES = 50 * 1024 * 1024
const MAX_TP_VIDEO_BYTES = 200 * 1024 * 1024
const MAX_TP_FILE_BYTES = 1024 * 1024 * 1024
const DEFAULT_TP_STREAM_THRESHOLD_BYTES = 20 * 1024 * 1024

const xmlParser = new XMLParser({ignoreAttributes: false, parseTagValue: false})

export type TpMediaKind = 'image' | 'file' | 'video' | 'emoji'

export interface TpMediaCandidate {
    kind: TpMediaKind
    url: string
    authKey: string
    aesKeyHex: string
    fileName?: string
    expectedBytes?: number
    expectedMd5?: string
    strictSize?: boolean
}

export interface TpHttpResponse {
    status: number
    headers: Record<string, string | string[] | undefined>
    body: Buffer
}

export type TpHttpFetch = (url: string, headers: Record<string, string>, timeoutMs: number, maxBytes: number) => Promise<TpHttpResponse>

export interface TpDownloadedMedia {
    name: string
    buffer: Buffer
    filePath?: string
    size?: number
    md5: string
    cleanup?: () => Promise<void>
}

export interface TpDownloadOptions {
    streamToDir?: string
    streamThresholdBytes?: number
}

function cleanText(value: unknown): string {
    if (typeof value === 'string') return value.trim()
    if (typeof value === 'number' && Number.isFinite(value)) return String(value)
    return ''
}

function positiveInt(value: unknown): number | undefined {
    const n = Number(cleanText(value))
    return Number.isSafeInteger(n) && n > 0 ? n : undefined
}

function validHex32(value: string): string | undefined {
    const s = value.trim().toLowerCase()
    return /^[0-9a-f]{32}$/.test(s) ? s : undefined
}

export function validateTpMediaUrl(rawUrl: string): URL {
    if (!rawUrl || rawUrl.length > 8192 || /[\u0000-\u001f\u007f]/.test(rawUrl)) {
        throw new Error('企业微信媒体链接无效')
    }
    let parsed: URL
    try {
        parsed = new URL(rawUrl)
    } catch {
        throw new Error('企业微信媒体链接格式错误')
    }
    const host = parsed.hostname.toLowerCase()
    if (
        parsed.protocol !== 'https:' ||
        !APPROVED_TP_MEDIA_HOSTS.has(host) ||
        parsed.username ||
        parsed.password ||
        parsed.hash ||
        (parsed.port && parsed.port !== '443')
    ) {
        throw new Error('企业微信媒体链接主机不在允许列表中')
    }
    return parsed
}

export function validateTpAuthKey(authKey: string): string {
    if (!authKey || authKey.length > 2048 || !/^[\x21-\x7e]+$/.test(authKey)) {
        throw new Error('企业微信媒体鉴权参数无效')
    }
    return authKey
}

function maxPlainBytesForKind(kind: TpMediaKind): number {
    if (kind === 'file') return MAX_TP_FILE_BYTES
    if (kind === 'video') return MAX_TP_VIDEO_BYTES
    return MAX_TP_IMAGE_BYTES
}

function sniffExtension(buffer: Buffer, kind: TpMediaKind, fallbackExt = ''): string {
    if (buffer.length >= 8 && buffer[0] === 0x89 && buffer[1] === 0x50 && buffer[2] === 0x4e && buffer[3] === 0x47) return 'png'
    if (buffer.length >= 3 && buffer[0] === 0xff && buffer[1] === 0xd8 && buffer[2] === 0xff) return 'jpg'
    if (buffer.length >= 6 && buffer.subarray(0, 4).toString('ascii') === 'GIF8') return 'gif'
    if (buffer.length >= 12 && buffer.subarray(0, 4).toString('ascii') === 'RIFF' && buffer.subarray(8, 12).toString('ascii') === 'WEBP') return 'webp'
    if (buffer.length >= 12 && buffer.subarray(4, 8).toString('ascii') === 'ftyp') return 'mp4'
    if (fallbackExt) return fallbackExt.replace(/^\.+/, '')
    if (kind === 'video') return 'mp4'
    if (kind === 'emoji') return 'gif'
    if (kind === 'image') return 'jpg'
    return 'bin'
}

export function parseWechatTpMediaCandidates(sourceXml: string, preferredKind?: TpMediaKind): TpMediaCandidate[] {
    const xml = String(sourceXml || '').replace(/^[^<>\s:]+:\r?\n(?=\s*<)/, '').trim()
    if (!xml || !xml.includes('tp') || /<!\s*(?:DOCTYPE|ENTITY)\b/i.test(xml)) return []

    let parsed: any
    try {
        parsed = xmlParser.parse(xml)
    } catch {
        return []
    }
    const msg = parsed?.msg
    if (!msg || typeof msg !== 'object') return []

    const candidates: TpMediaCandidate[] = []

    // 1. OpenIM File (<msg><appmsg><type>6</type><appattach><tpurl>...</tpurl><tpauthkey>...</tpauthkey><aeskey>...</aeskey>)
    const appmsg = msg.appmsg
    const appattach = appmsg?.appattach
    if ((!preferredKind || preferredKind === 'file') && appattach && typeof appattach === 'object') {
        const tpUrl = cleanText(appattach.tpurl)
        const tpAuthKey = cleanText(appattach.tpauthkey)
        const aesKeyHex = validHex32(cleanText(appattach.aeskey))
        if (tpUrl && tpAuthKey && aesKeyHex) {
            const title = cleanText(appmsg.title)
            const ext = cleanText(appattach.fileext)
            const fileName = title || (ext ? `wecom-file.${ext.replace(/^\.+/, '')}` : 'wecom-file.bin')
            const expectedBytes = positiveInt(appattach.totallen)
            const expectedMd5 = validHex32(cleanText(appmsg.md5 || appattach.filemd5))
            candidates.push({
                kind: 'file',
                url: tpUrl,
                authKey: tpAuthKey,
                aesKeyHex,
                fileName,
                expectedBytes,
                expectedMd5,
                strictSize: Boolean(expectedBytes),
            })
        }
    }

    // 2. OpenIM Image (<msg><img tphdurl=... tpurl=... tpthumburl=... tpauthkey=... aeskey=... tpthumbaeskey=... />)
    const img = msg.img
    if ((!preferredKind || preferredKind === 'image') && img && typeof img === 'object') {
        const tpAuthKey = cleanText(img['@_tpauthkey'])
        const mainAes = validHex32(cleanText(img['@_aeskey']))
        const thumbAes = validHex32(cleanText(img['@_tpthumbaeskey'])) || mainAes
        const imgMd5 = validHex32(cleanText(img['@_md5']))
        if (tpAuthKey) {
            const variants: Array<{url: string; aesKey?: string; len?: number; md5?: string}> = [
                {url: cleanText(img['@_tphdurl']), aesKey: mainAes, len: positiveInt(img['@_tphdlength']), md5: imgMd5},
                {url: cleanText(img['@_tpurl']), aesKey: mainAes, len: positiveInt(img['@_tplength'])},
                {url: cleanText(img['@_tpthumburl']), aesKey: thumbAes, len: positiveInt(img['@_tpthumblength'])},
            ]
            for (const v of variants) {
                if (v.url && v.aesKey) {
                    candidates.push({
                        kind: 'image',
                        url: v.url,
                        authKey: tpAuthKey,
                        aesKeyHex: v.aesKey,
                        expectedBytes: v.len,
                        expectedMd5: v.md5,
                        strictSize: false,
                    })
                }
            }
        }
    }

    // 3. OpenIM Video (<msg><videomsg tpvideourl=... tpauthkey=... aeskey=... />)
    const video = msg.videomsg
    if ((!preferredKind || preferredKind === 'video') && video && typeof video === 'object') {
        const tpUrl = cleanText(video['@_tpvideourl'] || video['@_tpurl'])
        const tpAuthKey = cleanText(video['@_tpauthkey'])
        const aesKeyHex = validHex32(cleanText(video['@_aeskey']))
        if (tpUrl && tpAuthKey && aesKeyHex) {
            candidates.push({
                kind: 'video',
                url: tpUrl,
                authKey: tpAuthKey,
                aesKeyHex,
                expectedBytes: positiveInt(video['@_length']),
                expectedMd5: validHex32(cleanText(video['@_md5'])),
                strictSize: false,
            })
        }
    }

    // 4. OpenIM Emoji (<msg><emoji tpurl=... tpauthkey=... aeskey=... />)
    const emoji = msg.emoji
    if ((!preferredKind || preferredKind === 'emoji') && emoji && typeof emoji === 'object') {
        const tpUrl = cleanText(emoji['@_tpurl'])
        const tpAuthKey = cleanText(emoji['@_tpauthkey'])
        const aesKeyHex = validHex32(cleanText(emoji['@_aeskey']))
        if (tpUrl && tpAuthKey && aesKeyHex) {
            candidates.push({
                kind: 'emoji',
                url: tpUrl,
                authKey: tpAuthKey,
                aesKeyHex,
                expectedBytes: positiveInt(emoji['@_len']),
                expectedMd5: validHex32(cleanText(emoji['@_md5'])),
                strictSize: false,
            })
        }
    }

    return candidates
}

function headerValue(headers: Record<string, string | string[] | undefined>, name: string): string | undefined {
    for (const [k, v] of Object.entries(headers || {})) {
        if (k.toLowerCase() === name.toLowerCase()) {
            return Array.isArray(v) ? v[0] : v
        }
    }
    return undefined
}

function parseContentRange(raw: string): {start: number; end: number; size: number} {
    const m = String(raw || '').trim().match(/^bytes\s+(\d+)-(\d+)\/(\d+)$/i)
    if (!m) throw new Error('企业微信媒体分片范围头无效')
    const start = Number(m[1])
    const end = Number(m[2])
    const size = Number(m[3])
    if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || !Number.isSafeInteger(size) || start > end || end >= size || size <= 0) {
        throw new Error('企业微信媒体分片范围异常')
    }
    return {start, end, size}
}

export const defaultTpHttpFetch: TpHttpFetch = (url, headers, timeoutMs, maxBytes) => {
    return new Promise((resolve, reject) => {
        const req = https.get(url, {agent: tpHttpsAgent, headers, timeout: timeoutMs}, res => {
            const status = res.statusCode || 0
            // Never follow redirects automatically (https.get does not follow redirects).
            if (status >= 300 && status < 400) {
                res.destroy()
                return reject(new Error(`企业微信媒体下载被重定向 (HTTP ${status})`))
            }
            const chunks: Buffer[] = []
            let received = 0
            res.on('data', (chunk: Buffer) => {
                received += chunk.length
                if (received > maxBytes) {
                    res.destroy()
                    reject(new Error('企业微信媒体响应超出大小限制'))
                    return
                }
                chunks.push(chunk)
            })
            res.on('end', () => {
                resolve({
                    status,
                    headers: res.headers as Record<string, string | string[] | undefined>,
                    body: Buffer.concat(chunks, received),
                })
            })
            res.on('error', () => reject(new Error('企业微信媒体连接读取失败')))
        })
        req.on('timeout', () => {
            req.destroy()
            reject(new Error('企业微信媒体下载超时'))
        })
        req.on('error', () => reject(new Error('企业微信媒体网络请求失败')))
    })
}

function decryptAes128EcbChunk(cipherBytes: Buffer, aesKey: Buffer, isFinal: boolean): Buffer {
    if (cipherBytes.length === 0 || cipherBytes.length % 16 !== 0) {
        throw new Error('企业微信媒体密文分片长度无效')
    }
    const decipher = createDecipheriv('aes-128-ecb', aesKey, null)
    decipher.setAutoPadding(isFinal)
    try {
        return Buffer.concat([decipher.update(cipherBytes), decipher.final()])
    } catch {
        throw new Error('企业微信媒体 AES 解密校验失败')
    }
}

export async function fetchWechatTpMedia(
    candidate: TpMediaCandidate,
    httpFetch: TpHttpFetch = defaultTpHttpFetch,
    onProgress?: (downloaded: number, total: number) => void,
    options?: TpDownloadOptions
): Promise<TpDownloadedMedia> {
    const url = validateTpMediaUrl(candidate.url).toString()
    const authKey = validateTpAuthKey(candidate.authKey)
    const aesKeyHex = validHex32(candidate.aesKeyHex)
    if (!aesKeyHex) throw new Error('企业微信媒体密钥无效')
    const aesKey = Buffer.from(aesKeyHex, 'hex')

    const maxPlainBytes = maxPlainBytesForKind(candidate.kind)
    const maxCipherBytes = (Math.floor(maxPlainBytes / 16) + 1) * 16
    if (candidate.expectedBytes !== undefined && candidate.expectedBytes > maxPlainBytes) {
        throw new Error('企业微信媒体大小超出允许上限')
    }
    const expectedCipherBytes = candidate.strictSize && candidate.expectedBytes
        ? (Math.floor(candidate.expectedBytes / 16) + 1) * 16
        : undefined
    const cipherLimit = expectedCipherBytes ?? maxCipherBytes
    const maxChunks = Math.min(TP_MAX_CHUNKS, Math.max(16, Math.ceil(cipherLimit / TP_MIN_CHUNK_BYTES)))

    const fetchRange = async (start: number, requestedEnd: number, maxResponseBytes: number) => {
        let lastErr: unknown
        for (let attempt = 0; attempt < TP_CHUNK_MAX_RETRIES; attempt++) {
            try {
                const res = await httpFetch(
                    url,
                    {
                        'Accept-Encoding': 'identity',
                        'User-Agent': TP_USER_AGENT,
                        'authkey': authKey,
                        'Range': `bytes=${start}-${requestedEnd}`,
                    },
                    TP_CHUNK_TIMEOUT_MS,
                    maxResponseBytes
                )
                if (res.status !== 200 && res.status !== 206) {
                    const err = new Error(`企业微信媒体下载失败 (HTTP ${res.status})`)
                    if ((res.status === 408 || res.status === 429 || res.status >= 500) && attempt + 1 < TP_CHUNK_MAX_RETRIES) {
                        lastErr = err
                        await new Promise(r => setTimeout(r, 300 * (attempt + 1)))
                        continue
                    }
                    throw err
                }
                const xErrno = headerValue(res.headers, 'x-errno')
                if (xErrno !== undefined && xErrno.trim() !== '0') {
                    throw new Error(`企业微信媒体服务端返回错误 (x-errno=${xErrno.trim()})`)
                }
                const enc = headerValue(res.headers, 'content-encoding')
                if (enc && enc.trim().toLowerCase() !== 'identity') {
                    throw new Error('企业微信媒体响应编码不受支持')
                }
                return res
            } catch (err) {
                lastErr = err
                const msg = String((err as any)?.message || err || '')
                const retryable = msg.includes('网络请求失败') || msg.includes('连接读取失败') || msg.includes('下载超时')
                if (retryable && attempt + 1 < TP_CHUNK_MAX_RETRIES) {
                    await new Promise(r => setTimeout(r, 300 * (attempt + 1)))
                    continue
                }
                throw err
            }
        }
        throw lastErr instanceof Error ? lastErr : new Error('企业微信媒体下载失败')
    }

    // Fetch chunk 0 first to discover exact ciphertext total length and verify Range support.
    const firstEnd = expectedCipherBytes !== undefined
        ? Math.min(expectedCipherBytes - 1, TP_CHUNK_BYTES - 1)
        : TP_CHUNK_BYTES - 1
    const firstRes = await fetchRange(0, firstEnd, Math.max(cipherLimit, TP_CHUNK_BYTES))

    let total = 0
    let wholeBody = false
    if (firstRes.status === 206) {
        const rawRange = headerValue(firstRes.headers, 'content-range')
        if (!rawRange) throw new Error('企业微信媒体 206 响应缺少 Content-Range')
        const range = parseContentRange(rawRange)
        if (range.size % 16 !== 0 || range.size > maxCipherBytes) {
            throw new Error('企业微信媒体密文总长度无效')
        }
        if (expectedCipherBytes !== undefined && range.size !== expectedCipherBytes) {
            throw new Error('企业微信媒体大小与声明不符')
        }
        if (range.start !== 0 || range.end > firstEnd) {
            throw new Error('企业微信媒体分片偏移不一致')
        }
        if (firstRes.body.length !== range.end - range.start + 1) {
            throw new Error('企业微信媒体分片字节数不完整')
        }
        total = range.size
    } else {
        if (firstRes.body.length === 0 || firstRes.body.length % 16 !== 0 || firstRes.body.length > maxCipherBytes) {
            throw new Error('企业微信媒体完整密文长度无效')
        }
        if (expectedCipherBytes !== undefined && firstRes.body.length !== expectedCipherBytes) {
            throw new Error('企业微信媒体大小与声明不符')
        }
        total = firstRes.body.length
        wholeBody = true
    }
    if (firstRes.body.length === 0) throw new Error('企业微信媒体返回空分片')

    let buffer: Buffer = Buffer.alloc(0)
    let filePath: string | undefined
    let plainSize = 0
    let headSample: Buffer = Buffer.alloc(0)
    let actualMd5: string

    // Fast path: chunk 0 returned a full 512 KiB aligned slice and more chunks remain -> parallel range fetch.
    if (!wholeBody && firstRes.body.length === TP_CHUNK_BYTES && firstRes.body.length < total) {
        const numChunks = Math.ceil(total / TP_CHUNK_BYTES)
        if (numChunks > maxChunks) {
            throw new Error('企业微信媒体分片数量超出限制')
        }
        const streamThreshold = options?.streamThresholdBytes ?? DEFAULT_TP_STREAM_THRESHOLD_BYTES
        const useDiskStream = Boolean(options?.streamToDir && total > streamThreshold)
        const plain0 = decryptAes128EcbChunk(firstRes.body, aesKey, false)
        headSample = Buffer.from(plain0.subarray(0, 32))

        let plainBuf: Buffer | undefined
        let fh: fs.promises.FileHandle | undefined
        let tempPath: string | undefined
        let finalPath: string | undefined

        if (useDiskStream && options?.streamToDir) {
            await fs.promises.mkdir(options.streamToDir, {recursive: true})
            const tag = `tp-${process.pid}-${Date.now()}-${randomBytes(6).toString('hex')}`
            tempPath = path.join(options.streamToDir, `${tag}.tmp`)
            finalPath = path.join(options.streamToDir, `${tag}.bin`)
            fh = await fs.promises.open(tempPath, 'w+')
        } else {
            plainBuf = Buffer.allocUnsafe(total)
        }

        const writeAt = async (data: Buffer, offset: number) => {
            if (fh) {
                let written = 0
                while (written < data.length) {
                    const res = await fh.write(data, written, data.length - written, offset + written)
                    if (!res.bytesWritten) throw new Error('企业微信媒体磁盘写入中断')
                    written += res.bytesWritten
                }
                return
            }
            data.copy(plainBuf!, offset)
        }

        try {
            await writeAt(plain0, 0)
            let downloadedCipher = firstRes.body.length
            let finalPlainLen = 0
            onProgress?.(downloadedCipher, total)

            let nextChunkIdx = 1
            let fatalError: unknown
            const workerCount = Math.min(TP_PARALLEL_WORKERS, numChunks - 1)

            const worker = async () => {
                // eslint-disable-next-line no-constant-condition
                while (true) {
                    if (fatalError) return
                    const idx = nextChunkIdx++
                    if (idx >= numChunks) return
                    const start = idx * TP_CHUNK_BYTES
                    const end = Math.min(total - 1, start + TP_CHUNK_BYTES - 1)
                    const expectedLen = end - start + 1
                    try {
                        const res = await fetchRange(start, end, TP_CHUNK_BYTES)
                        if (res.status !== 206) {
                            throw new Error('企业微信媒体续传返回非 206 响应')
                        }
                        const rawRange = headerValue(res.headers, 'content-range')
                        if (!rawRange) throw new Error('企业微信媒体 206 响应缺少 Content-Range')
                        const range = parseContentRange(rawRange)
                        if (range.start !== start || range.end !== end || range.size !== total) {
                            throw new Error('企业微信媒体分片偏移不一致')
                        }
                        if (res.body.length !== expectedLen) {
                            throw new Error('企业微信媒体分片字节数不完整')
                        }
                        const isFinal = end === total - 1
                        const plainChunk = decryptAes128EcbChunk(res.body, aesKey, isFinal)
                        await writeAt(plainChunk, start)
                        if (isFinal) {
                            finalPlainLen = start + plainChunk.length
                        }
                        downloadedCipher += res.body.length
                        onProgress?.(downloadedCipher, total)
                    } catch (err) {
                        if (!fatalError) fatalError = err
                        return
                    }
                }
            }

            await Promise.all(Array.from({length: workerCount}, () => worker()))
            if (fatalError) throw fatalError
            if (finalPlainLen <= 0 || finalPlainLen > maxPlainBytes) {
                throw new Error('企业微信媒体解密后超出大小上限')
            }
            plainSize = finalPlainLen
            if (fh && tempPath && finalPath) {
                await fh.truncate(finalPlainLen)
                await fh.close()
                fh = undefined
                const digest = createHash('md5')
                for await (const chunk of fs.createReadStream(tempPath, {highWaterMark: 256 * 1024})) {
                    digest.update(chunk)
                }
                actualMd5 = digest.digest('hex')
                if (candidate.strictSize && candidate.expectedBytes && plainSize !== candidate.expectedBytes) {
                    throw new Error('企业微信媒体长度校验不符')
                }
                if (candidate.expectedMd5 && actualMd5 !== candidate.expectedMd5.toLowerCase()) {
                    throw new Error('企业微信媒体 MD5 校验失败')
                }
                await fs.promises.rename(tempPath, finalPath)
                tempPath = undefined
                filePath = finalPath
            } else {
                buffer = plainBuf!.subarray(0, finalPlainLen)
                actualMd5 = createHash('md5').update(buffer).digest('hex')
            }
        } catch (err) {
            if (fh) await fh.close().catch(() => undefined)
            if (tempPath) await fs.promises.unlink(tempPath).catch(() => undefined)
            if (finalPath) await fs.promises.unlink(finalPath).catch(() => undefined)
            throw err
        }
    } else {
        // Single-chunk or server-capped range size -> sequential streaming decipher.
        const decipher = createDecipheriv('aes-128-ecb', aesKey, null)
        const md5Hash = createHash('md5')
        const plainChunks: Buffer[] = []
        let plainBytes = 0

        const appendCipher = (cipherChunk: Buffer) => {
            const decChunk = decipher.update(cipherChunk)
            if (decChunk.length > 0) {
                plainBytes += decChunk.length
                if (plainBytes > maxPlainBytes) throw new Error('企业微信媒体解密后超出大小上限')
                md5Hash.update(decChunk)
                plainChunks.push(decChunk)
            }
        }

        appendCipher(firstRes.body)
        let position = firstRes.body.length
        onProgress?.(position, total)

        for (let i = 1; !wholeBody && position < total && i < maxChunks; i++) {
            const requestedEnd = Math.min(total - 1, position + TP_CHUNK_BYTES - 1)
            const res = await fetchRange(position, requestedEnd, TP_CHUNK_BYTES)
            if (res.status !== 206) {
                throw new Error('企业微信媒体续传返回非 206 响应')
            }
            const rawRange = headerValue(res.headers, 'content-range')
            if (!rawRange) throw new Error('企业微信媒体 206 响应缺少 Content-Range')
            const range = parseContentRange(rawRange)
            if (range.start !== position || range.end > requestedEnd || range.size !== total) {
                throw new Error('企业微信媒体分片偏移不一致')
            }
            if (res.body.length !== range.end - range.start + 1 || res.body.length === 0) {
                throw new Error('企业微信媒体分片字节数不完整')
            }
            appendCipher(res.body)
            position += res.body.length
            onProgress?.(position, total)
        }

        if (total <= 0 || position !== total || total % 16 !== 0) {
            throw new Error('企业微信媒体下载未完整结束')
        }
        let finalChunk: Buffer
        try {
            finalChunk = decipher.final()
        } catch {
            throw new Error('企业微信媒体 AES 解密校验失败')
        }
        if (finalChunk.length > 0) {
            plainBytes += finalChunk.length
            if (plainBytes > maxPlainBytes) throw new Error('企业微信媒体解密后超出大小上限')
            md5Hash.update(finalChunk)
            plainChunks.push(finalChunk)
        }
        buffer = Buffer.concat(plainChunks, plainBytes)
        plainSize = buffer.length
        headSample = buffer.subarray(0, 32)
        actualMd5 = md5Hash.digest('hex')
    }

    if (plainSize === 0) throw new Error('企业微信媒体解密结果为空')
    if (candidate.strictSize && candidate.expectedBytes && plainSize !== candidate.expectedBytes) {
        if (filePath) await fs.promises.unlink(filePath).catch(() => undefined)
        throw new Error('企业微信媒体长度校验不符')
    }
    if (candidate.expectedMd5 && actualMd5 !== candidate.expectedMd5.toLowerCase()) {
        if (filePath) await fs.promises.unlink(filePath).catch(() => undefined)
        throw new Error('企业微信媒体 MD5 校验失败')
    }

    const name = candidate.fileName || `wecom-${candidate.kind}.${sniffExtension(headSample, candidate.kind)}`
    return {
        name,
        buffer,
        filePath,
        size: plainSize,
        md5: actualMd5,
        ...(filePath ? {cleanup: async () => { await fs.promises.unlink(filePath!).catch(() => undefined) }} : {}),
    }
}

export async function tryDownloadWechatTpMedia(
    sourceXml: string,
    preferredKind?: TpMediaKind,
    httpFetch: TpHttpFetch = defaultTpHttpFetch,
    onProgress?: (downloaded: number, total: number) => void,
    options?: TpDownloadOptions
): Promise<{name: string; filePath?: string; size?: number; toBuffer: () => Promise<Buffer>; cleanup?: () => Promise<void>} | undefined> {
    const candidates = parseWechatTpMediaCandidates(sourceXml, preferredKind)
    if (candidates.length === 0) return undefined

    let lastError: unknown
    for (const candidate of candidates) {
        try {
            const downloaded = await fetchWechatTpMedia(candidate, httpFetch, onProgress, options)
            return {
                name: downloaded.name,
                filePath: downloaded.filePath,
                size: downloaded.size ?? downloaded.buffer.length,
                toBuffer: async () => downloaded.filePath ? fs.promises.readFile(downloaded.filePath) : downloaded.buffer,
                cleanup: downloaded.cleanup,
            }
        } catch (error) {
            lastError = error
        }
    }
    throw lastError instanceof Error ? lastError : new Error(String(lastError || '企业微信媒体下载失败'))
}
