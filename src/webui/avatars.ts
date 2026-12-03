import axios from 'axios'
import sharp from 'sharp'
import fs from 'node:fs/promises'
import path from 'node:path'
import {createHash, randomUUID} from 'node:crypto'

import {allowedAvatarURL} from '../util/AvatarURL'
export {allowedAvatarURL} from '../util/AvatarURL'

const MAX_AVATAR_BYTES = 2 * 1024 * 1024
const MAX_CACHED_AVATARS = 512
const CACHE_TTL_MS = 24 * 60 * 60 * 1000
const NEGATIVE_TTL_MS = 60 * 1000
const missing = () => Object.assign(new Error('avatarUnavailable'), {code: 'avatarUnavailable', status: 404})

const pending = new Map<string, Promise<Buffer>>()
const failed = new Map<string, number>()
const waiting: Array<() => void> = []
let active = 0

async function fetchAvatar(initialUrl: string): Promise<Buffer> {
    const controller = new AbortController()
    const timer = setTimeout(() => controller.abort(), 8000)
    timer.unref?.()
    let url = initialUrl
    try {
        for (let i = 0; i < 4; i++) {
            if (!allowedAvatarURL(url)) break
            const response = await axios.get(url, {
                responseType: 'arraybuffer',
                timeout: 8000,
                signal: controller.signal,
                maxContentLength: MAX_AVATAR_BYTES,
                maxBodyLength: MAX_AVATAR_BYTES,
                maxRedirects: 0,
                validateStatus: () => true,
            })
            if (response.status >= 300 && response.status < 400 && response.headers.location) {
                try { url = new URL(response.headers.location, url).href } catch { break }
                continue
            }
            if (response.status !== 200) break
            const buffer = Buffer.from(response.data), head = buffer.subarray(0, 16)
            if (buffer.length > MAX_AVATAR_BYTES) break
            const image = head[0] === 255 && head[1] === 216
                || head.subarray(0, 4).equals(Buffer.from([137, 80, 78, 71]))
                || head.subarray(0, 4).toString() === 'GIF8'
                || head.subarray(0, 4).toString() === 'RIFF' && head.subarray(8, 12).toString() === 'WEBP'
            if (!image) break
            return await sharp(buffer, {limitInputPixels: 4000000}).resize(96, 96, {fit: 'cover'}).png().toBuffer()
        }
        throw missing()
    } catch {
        throw missing()
    } finally {
        clearTimeout(timer)
    }
}

export async function loadAvatar(value: string, directory = 'storage/webui-avatars'): Promise<Buffer> {
    if (!allowedAvatarURL(value)) throw missing()
    const cacheKey = `${directory}\0${value}`
    if ((failed.get(cacheKey) || 0) > Date.now()) throw missing()
    const inflight = pending.get(cacheKey)
    if (inflight) return inflight
    if (pending.size >= 64) throw missing()

    const operation = (async () => {
        await fs.mkdir(directory, {recursive: true})
        const hash = createHash('sha256').update(value).digest('hex')
        const file = path.join(directory, hash + '.png')
        try {
            const stat = await fs.stat(file)
            if (stat.size <= MAX_AVATAR_BYTES && Date.now() - stat.mtimeMs < CACHE_TTL_MS) {
                return await fs.readFile(file)
            }
        } catch { /* No usable local cache. */ }

        if (active >= 4) await new Promise<void>(resolve => waiting.push(resolve))
        else active++
        try {
            const png = await fetchAvatar(value)
            const temporary = `${file}.${randomUUID()}.tmp`
            try {
                await fs.writeFile(temporary, png, {mode: 0o600})
                await fs.rename(temporary, file)
            } finally {
                await fs.unlink(temporary).catch(() => undefined)
            }
            const names = (await fs.readdir(directory).catch(() => [])).filter(name => /^[a-f0-9]{64}\.png$/.test(name))
            if (names.length > MAX_CACHED_AVATARS) {
                const stats = await Promise.all(names.map(async name => ({
                    name,
                    time: (await fs.stat(path.join(directory, name)).catch(() => null))?.mtimeMs || 0,
                })))
                await Promise.all(stats.sort((a, b) => a.time - b.time)
                    .slice(0, names.length - MAX_CACHED_AVATARS)
                    .filter(item => item.name !== hash + '.png')
                    .map(item => fs.unlink(path.join(directory, item.name)).catch(() => undefined)))
            }
            return png
        } finally {
            const next = waiting.shift()
            if (next) next()
            else active--
        }
    })().catch(() => {
        if (failed.size >= 256) failed.delete(failed.keys().next().value)
        failed.set(cacheKey, Date.now() + NEGATIVE_TTL_MS)
        throw missing()
    }).finally(() => {
        pending.delete(cacheKey)
    })

    pending.set(cacheKey, operation)
    return operation
}