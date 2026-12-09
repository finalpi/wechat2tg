import {execFile} from 'node:child_process'
import {randomBytes} from 'node:crypto'
import * as fs from 'node:fs'
import * as os from 'node:os'
import * as path from 'node:path'
import sharp from 'sharp'
import {XMLParser} from 'fast-xml-parser'
import {ffmpegBinary} from './FfmpegBinary'

const MAX_COVER_BYTES = 10 * 1024 * 1024
const MAX_THUMBNAIL_BYTES = 200 * 1024
const MAX_THUMBNAIL_SIDE = 320
const MAX_FRAME_EXTRACT_VIDEO_BYTES = 60 * 1024 * 1024

const xmlParser = new XMLParser({ignoreAttributes: false, attributeNamePrefix: '', parseTagValue: false})

export interface WechatVideoMeta {
    cover?: Buffer
    width?: number
    height?: number
    duration?: number
}

export interface TelegramVideoCoverAssets {
    cover?: Buffer
    thumbnail?: Buffer
}

export function isSupportedCoverImage(buffer: unknown): buffer is Buffer {
    if (!Buffer.isBuffer(buffer) || buffer.length < 12 || buffer.length > MAX_COVER_BYTES) return false
    const jpeg = buffer[0] === 0xff && buffer[1] === 0xd8 && buffer[2] === 0xff
    const png = buffer.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]))
    const webp = buffer.toString('ascii', 0, 4) === 'RIFF' && buffer.toString('ascii', 8, 12) === 'WEBP'
    return jpeg || png || webp
}

function decodeImageBuffer(raw: unknown): Buffer | undefined {
    if (!raw) return undefined
    if (Buffer.isBuffer(raw)) return isSupportedCoverImage(raw) ? raw : undefined
    if (typeof raw === 'string') {
        const cleaned = raw.trim().replace(/^data:image\/[\w.+-]+;base64,/i, '')
        if (!cleaned || cleaned.length > MAX_COVER_BYTES * 2) return undefined
        const decoded = Buffer.from(cleaned, 'base64')
        return isSupportedCoverImage(decoded) ? decoded : undefined
    }
    if (typeof raw === 'object') {
        const candidate = raw as {buffer?: unknown; Buffer?: unknown; data?: unknown}
        if (candidate.buffer !== undefined) return decodeImageBuffer(candidate.buffer)
        if (candidate.Buffer !== undefined) return decodeImageBuffer(candidate.Buffer)
        if (Array.isArray(candidate.data)) {
            const buf = Buffer.from(candidate.data)
            return isSupportedCoverImage(buf) ? buf : undefined
        }
    }
    return undefined
}

function positiveInt(value: unknown): number | undefined {
    const n = Number(String(value ?? '').trim())
    return Number.isSafeInteger(n) && n > 0 ? n : undefined
}

/**
 * Extract inline WeChat video cover (ImgBuf) and videomsg XML metadata
 * (duration, width, height) without making extra network calls.
 */
export function extractWechatVideoMeta(rawMessage: unknown, xml?: string): WechatVideoMeta {
    const record = rawMessage as {msg?: {ImgBuf?: unknown; imgBuf?: unknown}; ImgBuf?: unknown; imgBuf?: unknown} | undefined
    const cover = decodeImageBuffer(record?.msg?.ImgBuf ?? record?.msg?.imgBuf ?? record?.ImgBuf ?? record?.imgBuf)
    let width: number | undefined
    let height: number | undefined
    let duration: number | undefined
    const rawXml = String(xml || '').trim()
    if (rawXml.includes('<videomsg')) {
        try {
            const parsed = xmlParser.parse(rawXml)
            const video = parsed?.msg?.videomsg
            if (video && typeof video === 'object') {
                width = positiveInt(video.cdnthumbwidth ?? video.width)
                height = positiveInt(video.cdnthumbheight ?? video.height)
                duration = positiveInt(video.playlength ?? video.duration)
            }
        } catch {
            // Malformed XML must never break video delivery.
        }
    }
    return {
        ...(cover ? {cover} : {}),
        ...(width ? {width} : {}),
        ...(height ? {height} : {}),
        ...(duration ? {duration} : {}),
    }
}

/**
 * Prepare both Bot API 8.3 `cover` (full crisp image, up to 10 MiB) and legacy
 * `thumbnail` (JPEG, <= 320x320, <= 200 KiB) from a single image buffer.
 */
export async function prepareVideoCoverAssets(rawCover?: Buffer): Promise<TelegramVideoCoverAssets> {
    if (!isSupportedCoverImage(rawCover)) return {}
    try {
        const meta = await sharp(rawCover, {limitInputPixels: 40_000_000, failOn: 'error'}).timeout({seconds: 3}).metadata()
        const width = meta.width || 0
        const height = meta.height || 0
        if (!width || !height) return {}

        const isJpeg = meta.format === 'jpeg'
        const cover = isJpeg && rawCover.length <= MAX_COVER_BYTES
            ? rawCover
            : await sharp(rawCover, {limitInputPixels: 40_000_000})
                .timeout({seconds: 3})
                .rotate()
                .resize(1280, 1280, {fit: 'inside', withoutEnlargement: true})
                .flatten({background: '#000000'})
                .jpeg({quality: 86})
                .toBuffer()

        const alreadyValidThumb = isJpeg
            && rawCover.length <= MAX_THUMBNAIL_BYTES
            && width <= MAX_THUMBNAIL_SIDE
            && height <= MAX_THUMBNAIL_SIDE

        const thumbnail = alreadyValidThumb
            ? rawCover
            : await sharp(cover, {limitInputPixels: 40_000_000})
                .timeout({seconds: 3})
                .rotate()
                .resize(MAX_THUMBNAIL_SIDE, MAX_THUMBNAIL_SIDE, {fit: 'inside', withoutEnlargement: true})
                .flatten({background: '#000000'})
                .jpeg({quality: 80})
                .toBuffer()

        return {
            ...(cover.length > 0 && cover.length <= MAX_COVER_BYTES ? {cover} : {}),
            ...(thumbnail.length > 0 && thumbnail.length <= MAX_THUMBNAIL_BYTES ? {thumbnail} : {}),
        }
    } catch {
        return {}
    }
}

function runFfmpegFrame(inputPath: string, outputPath: string, seek: string): Promise<void> {
    return new Promise((resolve, reject) => {
        execFile(
            ffmpegBinary(),
            ['-hide_banner', '-loglevel', 'error', '-y', '-ss', seek, '-i', inputPath, '-frames:v', '1', '-q:v', '3', outputPath],
            {timeout: 8000, maxBuffer: 1024 * 1024},
            err => err ? reject(err) : resolve(),
        )
    })
}

/**
 * Best-effort local frame extraction when a WeChat video lacks an inline cover.
 * Never throws; returns undefined on timeout or missing ffmpeg.
 */
export async function extractVideoFrameCover(videoBuffer: Buffer): Promise<Buffer | undefined> {
    if (!Buffer.isBuffer(videoBuffer) || !videoBuffer.length || videoBuffer.length > MAX_FRAME_EXTRACT_VIDEO_BYTES) {
        return undefined
    }
    const token = randomBytes(8).toString('hex')
    const inputPath = path.join(os.tmpdir(), `w2t-vcover-${token}.mp4`)
    const outputPath = path.join(os.tmpdir(), `w2t-vcover-${token}.jpg`)
    try {
        await fs.promises.writeFile(inputPath, videoBuffer)
        try {
            await runFfmpegFrame(inputPath, outputPath, '00:00:00.5')
        } catch {
            // Very short videos (< 0.5s) may fail at 0.5s; retry at frame 0.
        }
        let stat = await fs.promises.stat(outputPath).catch(() => undefined)
        if (!stat?.size) {
            await runFfmpegFrame(inputPath, outputPath, '00:00:00')
            stat = await fs.promises.stat(outputPath).catch(() => undefined)
        }
        if (!stat?.size || stat.size > MAX_COVER_BYTES) return undefined
        const buf = await fs.promises.readFile(outputPath)
        return isSupportedCoverImage(buf) ? buf : undefined
    } catch {
        return undefined
    } finally {
        await Promise.all([
            fs.promises.unlink(inputPath).catch(() => undefined),
            fs.promises.unlink(outputPath).catch(() => undefined),
        ])
    }
}
