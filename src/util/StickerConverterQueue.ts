import * as fs from 'node:fs'
import * as path from 'node:path'
import WxLimitConstants from '../constant/WxLimitConstant'

export interface StickerResolveTask {
    uniqueId: string
    cacheDir?: string
    downloadAndConvert: (targetGifPath: string) => Promise<void>
}

export function sanitizeStickerUniqueId(uniqueId: string): string {
    const clean = String(uniqueId || '').replace(/[^a-zA-Z0-9_-]/g, '')
    return clean || `sticker_${Date.now()}`
}

export function stickerCacheGifPath(uniqueId: string, cacheDir = 'save-files'): string {
    return path.join(cacheDir, `${sanitizeStickerUniqueId(uniqueId)}.gif`)
}

export async function readValidCachedGif(gifPath: string, maxBytes = WxLimitConstants.MAX_GIF_SIZE): Promise<Buffer | null> {
    try {
        const stat = await fs.promises.stat(gifPath)
        if (stat.size > 0 && stat.size <= maxBytes) {
            return await fs.promises.readFile(gifPath)
        }
        await fs.promises.unlink(gifPath).catch(() => undefined)
        return null
    } catch {
        return null
    }
}

/**
 * Coordinates Telegram sticker-to-GIF caching with:
 * 1. Stable cache key (`uniqueId.gif`) checked BEFORE any Telegram network call.
 * 2. Per-uniqueId in-flight Promise deduplication (concurrent sends of the same sticker convert once).
 * 3. Bounded conversion concurrency so sticker bursts never saturate container CPU/RAM.
 */
export class StickerConverterQueue {
    private readonly inFlight = new Map<string, Promise<Buffer>>()
    private activeConversions = 0
    private readonly waiters: Array<() => void> = []

    constructor(private readonly maxConcurrency = 2) {}

    private async acquire(): Promise<void> {
        if (this.activeConversions < this.maxConcurrency) {
            this.activeConversions++
            return
        }
        await new Promise<void>(resolve => {
            this.waiters.push(() => {
                this.activeConversions++
                resolve()
            })
        })
    }

    private release(): void {
        this.activeConversions = Math.max(0, this.activeConversions - 1)
        const next = this.waiters.shift()
        if (next) next()
    }

    async resolveGifBuffer(task: StickerResolveTask): Promise<{gifPath: string; buffer: Buffer; cached: boolean}> {
        const cacheDir = task.cacheDir || 'save-files'
        const gifPath = stickerCacheGifPath(task.uniqueId, cacheDir)

        // Fast path: stable local cache hit without any network call or queue wait.
        const cachedBuf = await readValidCachedGif(gifPath)
        if (cachedBuf) {
            return {gifPath, buffer: cachedBuf, cached: true}
        }

        const key = path.resolve(gifPath)
        const existing = this.inFlight.get(key)
        if (existing) {
            const buffer = await existing
            return {gifPath, buffer, cached: true}
        }

        const promise = (async () => {
            await this.acquire()
            try {
                // Re-check cache after acquiring permit in case another worker finished just before us.
                const rechecked = await readValidCachedGif(gifPath)
                if (rechecked) return rechecked

                await fs.promises.mkdir(cacheDir, {recursive: true})
                await task.downloadAndConvert(gifPath)

                const produced = await readValidCachedGif(gifPath)
                if (!produced) {
                    throw new Error('贴纸转换结果无效或超过 1MB')
                }
                return produced
            } finally {
                this.release()
            }
        })()

        this.inFlight.set(key, promise)
        try {
            const buffer = await promise
            return {gifPath, buffer, cached: false}
        } finally {
            if (this.inFlight.get(key) === promise) {
                this.inFlight.delete(key)
            }
        }
    }
}
