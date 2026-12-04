import {randomBytes} from 'node:crypto'
import fs from 'node:fs'
import {Readable} from 'node:stream'
import {axiosInstance} from 'wx2tg-puppet/dist/utils/axiosInstance'

// WeChat native uploadappattach / single-shot CDN max plaintext is 25 MiB - 17;
// files >= 25 MiB - 16 (ciphertext >= 25 MiB) use the 4-phase safe CDN upload endpoint.
export const WECHAT_LARGE_FILE_THRESHOLD = 25 * 1024 * 1024 - 16
export const WECHAT_LARGE_FILE_MAX_BYTES = 1024 * 1024 * 1024

const MIN_LARGE_UPLOAD_TIMEOUT_MS = 180_000
const MAX_LARGE_UPLOAD_TIMEOUT_MS = 3_600_000

export type WechatLargeFileSource = Buffer | {filePath: string; size: number}

export interface WechatLargeFileReceipt {
    newMsgId: string
    msgId: string
    createTime?: number
    toWxid: string
}

export function shouldUseWechatLargeFileUpload(wireType: number, byteLength: number): boolean {
    return wireType === 49 && Number.isFinite(byteLength) && byteLength >= WECHAT_LARGE_FILE_THRESHOLD
}

export function resolveWechatLargeFileTimeoutMs(byteLength: number, baseTimeoutMs?: number): number {
    const sizeMiB = Math.max(1, Math.ceil(byteLength / (1024 * 1024)))
    // Reserve ~2.5s per MiB plus 60s headroom so 200 MiB - 1 GiB uploads do not time out prematurely.
    const estimated = sizeMiB * 2500 + 60_000
    const floor = Math.max(MIN_LARGE_UPLOAD_TIMEOUT_MS, Number(baseTimeoutMs) || 0)
    return Math.min(MAX_LARGE_UPLOAD_TIMEOUT_MS, Math.max(floor, estimated))
}

function validUint64Id(value: unknown): string {
    if (typeof value === 'number' && !Number.isSafeInteger(value)) return ''
    const text = String(value ?? '').trim()
    return /^[1-9]\d{0,19}$/.test(text) && BigInt(text) <= 18446744073709551615n ? text : ''
}

function validClientMsgId(value: unknown): string {
    const positive = validUint64Id(value)
    if (positive) return positive
    if (typeof value === 'number' && !Number.isSafeInteger(value)) return ''
    const raw = String(value ?? '').trim()
    if (!/^-\d+$/.test(raw)) return ''
    const signed = BigInt(raw)
    return signed >= -2147483648n && signed < 0n ? String(Number(signed) >>> 0) : ''
}

export function parseWechatLargeFileResponse(data: any, toWxid: string): WechatLargeFileReceipt {
    const item = data?.Data
    const baseRet = item?.BaseResponse?.Ret ?? item?.baseResponse?.ret
    const rejected = /^-?[1-9]\d*$/.test(String(baseRet ?? '')) || (typeof data?.Code === 'number' && data.Code !== 0) || data?.Success === false
    if (rejected) {
        const reason = String(data?.Message || item?.BaseResponse?.ErrMsg?.string || 'wechatLargeFileRejected')
        throw Object.assign(new Error(reason), {
            code: 'wechatSendRejected',
            deliveryRejected: true,
        })
    }
    const newMsgId = validUint64Id(item?.NewMsgId ?? item?.newMsgId ?? item?.Newmsgid)
    const msgId = validClientMsgId(item?.MsgId ?? item?.msgId ?? item?.Msgid)
    const peer = item?.ToUserName?.string ?? item?.toUserName?.string ?? (typeof item?.ToUserName === 'string' ? item.ToUserName : item?.toUserName)
    if (!newMsgId || (peer && peer !== toWxid)) {
        throw new Error('wechatLargeFileUnconfirmed')
    }
    const rawTime = Number(item?.CreateTime ?? item?.createTime ?? item?.Createtime)
    return {
        newMsgId,
        msgId,
        ...(Number.isFinite(rawTime) && rawTime > 0 ? {createTime: Math.floor(rawTime)} : {}),
        toWxid,
    }
}

function escapeMultipartFilename(name: string): string {
    return name.replace(/[\r\n]/g, '_').replace(/\\/g, '\\\\').replace(/"/g, '\\"')
}

/**
 * Build a constant-memory multipart/form-data Readable stream backed by fs.createReadStream
 * with an exact precomputed Content-Length and real byte-level upload progress reporting.
 */
export function buildStreamingLargeFileMultipart(params: {
    wxid: string
    toWxid: string
    fileName: string
    filePath: string
    fileSize: number
    onUploadProgress?: (uploaded: number, total: number) => void
}): {stream: Readable; contentType: string; contentLength: number} {
    const boundary = `----wx2tgLargeFile${randomBytes(12).toString('hex')}`
    const safeName = params.fileName || 'large-file.bin'
    const textField = (name: string, value: string) =>
        `--${boundary}\r\nContent-Disposition: form-data; name="${name}"\r\n\r\n${value}\r\n`

    const prefix = Buffer.from(
        textField('wxid', params.wxid) +
        textField('toWxid', params.toWxid) +
        textField('fileName', safeName) +
        `--${boundary}\r\nContent-Disposition: form-data; name="file"; filename="${escapeMultipartFilename(safeName)}"\r\nContent-Type: application/octet-stream\r\n\r\n`,
        'utf8'
    )
    const suffix = Buffer.from(`\r\n--${boundary}--\r\n`, 'utf8')
    const contentLength = prefix.length + params.fileSize + suffix.length

    async function* generate(): AsyncGenerator<Buffer> {
        yield prefix
        let sent = 0
        const fileStream = fs.createReadStream(params.filePath, {highWaterMark: 256 * 1024})
        for await (const chunk of fileStream) {
            const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
            sent += buf.length
            params.onUploadProgress?.(Math.min(params.fileSize, sent), params.fileSize)
            yield buf
        }
        if (sent !== params.fileSize) {
            throw new Error(`large file stream size mismatch: expected=${params.fileSize}, actual=${sent}`)
        }
        yield suffix
    }

    return {
        stream: Readable.from(generate()),
        contentType: `multipart/form-data; boundary=${boundary}`,
        contentLength,
    }
}

export async function sendWechatLargeFile(
    toWxid: string,
    selfId: string,
    fileName: string,
    source: WechatLargeFileSource,
    baseTimeoutMs?: number,
    postImpl: typeof axiosInstance.post = axiosInstance.post.bind(axiosInstance),
    onUploadProgress?: (uploaded: number, total: number) => void
): Promise<WechatLargeFileReceipt> {
    if (!selfId || !toWxid) {
        throw Object.assign(new Error('missing wxid or recipient'), {code: 'wechatSendRejected', deliveryRejected: true})
    }

    const isBuffer = Buffer.isBuffer(source)
    const byteLength = isBuffer ? source.length : Number(source?.size || 0)
    if (!isBuffer && (!source?.filePath || !Number.isSafeInteger(byteLength))) {
        throw Object.assign(new Error('invalid large file source'), {code: 'wechatSendRejected', deliveryRejected: true})
    }
    if (byteLength < WECHAT_LARGE_FILE_THRESHOLD) {
        throw Object.assign(new Error('invalid large file buffer'), {code: 'wechatSendRejected', deliveryRejected: true})
    }
    if (byteLength > WECHAT_LARGE_FILE_MAX_BYTES) {
        throw Object.assign(
            new Error(`文件超过微信大文件发送上限 (1GB)`),
            {code: 'wechatSendRejected', deliveryRejected: true}
        )
    }

    const safeName = fileName || 'large-file.bin'
    const timeout = resolveWechatLargeFileTimeoutMs(byteLength, baseTimeoutMs)

    if (!isBuffer) {
        const {stream, contentType, contentLength} = buildStreamingLargeFileMultipart({
            wxid: selfId,
            toWxid,
            fileName: safeName,
            filePath: source.filePath,
            fileSize: byteLength,
            onUploadProgress,
        })
        const response = await postImpl('/Msg/SendLargeFileBinary', stream, {
            headers: {
                'Content-Type': contentType,
                'Content-Length': String(contentLength),
            },
            timeout,
            maxBodyLength: Infinity,
            maxContentLength: Infinity,
        })
        return parseWechatLargeFileResponse(response?.data, toWxid)
    }

    const view = new Uint8Array(source.buffer as ArrayBuffer, source.byteOffset, source.byteLength)
    const fileBlob = new Blob([view], {type: 'application/octet-stream'})
    const formData = new FormData()
    formData.append('wxid', selfId)
    formData.append('toWxid', toWxid)
    formData.append('fileName', safeName)
    formData.append('file', fileBlob, safeName)

    const response = await postImpl('/Msg/SendLargeFileBinary', formData, {
        headers: {'Content-Type': 'multipart/form-data'},
        timeout,
        maxBodyLength: Infinity,
        maxContentLength: Infinity,
        ...(onUploadProgress ? {
            onUploadProgress: (evt: any) => {
                const total = Number(evt?.total) || source.length
                const loaded = Math.min(total, Number(evt?.loaded) || 0)
                onUploadProgress(loaded, total)
            }
        } : {}),
    })
    return parseWechatLargeFileResponse(response?.data, toWxid)
}
