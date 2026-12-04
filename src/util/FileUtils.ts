import axios, {AxiosRequestConfig} from 'axios'
import {config, useProxy} from '../config'
import {SocksProxyAgent} from 'socks-proxy-agent'
import {HttpsProxyAgent} from 'https-proxy-agent'
import {BotMTProtoClient} from '../client/BotMTProtoClient'
import fs from 'node:fs'
import {pipeline} from 'node:stream/promises'
import path, {join} from 'path'
import {LogUtils} from './LogUtil'
import {safeErrorDetails} from './SafeError'
import {Api} from 'telegram'
import bigInt from 'big-integer'

const LARGE_FILE_CHUNK_SIZE = 512 * 1024
const DEFAULT_LARGE_FILE_WORKERS = 6
const MAX_LARGE_FILE_WORKERS = 12
const MAX_PART_RETRIES = 4

class CdnRedirectFallbackError extends Error {
    constructor() {
        super('Telegram upload.FileCdnRedirect requires fallback downloader')
    }
}

export function resolveLargeFileDownloadWorkers(rawValue = process.env.TG_LARGE_FILE_DOWNLOAD_WORKERS): number {
    const parsed = Number.parseInt(String(rawValue || ''), 10)
    if (!Number.isFinite(parsed) || parsed < 1) return DEFAULT_LARGE_FILE_WORKERS
    return Math.min(MAX_LARGE_FILE_WORKERS, parsed)
}

export interface ParallelDocumentDownloadOptions {
    client: any
    document: {
        id: any
        accessHash: any
        fileReference: Buffer
        size: any
        dcId?: number
    }
    chunkSize?: number
    workers?: number
    signal?: {aborted: boolean; reason?: Error}
    beforePart?: () => Promise<void>
    refreshFileReference?: () => Promise<Buffer | undefined>
    onProgress?: (downloadedBytes: number, totalBytes: number) => void
    sleep?: (ms: number) => Promise<void>
}

function defaultSleep(ms: number): Promise<void> {
    return new Promise(resolve => setTimeout(resolve, ms))
}

function isFileRefError(error: any): boolean {
    const msg = String(error?.errorMessage || error?.message || '')
    return msg.includes('FILE_REFERENCE_EXPIRED') || msg.includes('FILEREF_UPGRADE_NEEDED')
}

function isRetriableMtprotoChunkError(error: any): boolean {
    const msg = String(error?.errorMessage || error?.message || '')
    return msg === 'TIMEOUT' || /TIMEOUT|CONNECTION|DISCONNECT|NOT_CONNECTED|ECONNRESET|ETIMEDOUT|EPIPE/i.test(msg)
}

async function runParallelDocumentDownload(
    options: ParallelDocumentDownloadOptions,
    writeChunk: (bytes: Buffer, offset: number, length: number) => Promise<void> | void
): Promise<number> {
    const {
        client,
        document,
        chunkSize = LARGE_FILE_CHUNK_SIZE,
        signal,
        beforePart,
        refreshFileReference,
        onProgress,
        sleep = defaultSleep,
    } = options
    const totalBytes = Number(document.size?.toJSNumber?.() ?? document.size ?? 0)
    if (!Number.isSafeInteger(totalBytes) || totalBytes <= 0) {
        throw new Error(`Invalid Telegram document size: ${totalBytes}`)
    }
    const partCount = Math.ceil(totalBytes / chunkSize)
    const workerCount = Math.max(1, Math.min(options.workers ?? resolveLargeFileDownloadWorkers(), partCount))

    let activeDcId: number | undefined = Number(document.dcId || client.session?.dcId || 0) || undefined
    let currentFileReference: Buffer = document.fileReference
    let refreshCount = 0
    let refreshInFlight: Promise<Buffer | undefined> | null = null
    let nextPart = 0
    let downloadedBytes = 0
    let failedError: Error | null = null

    // Pre-warm DC sender once before launching parallel workers.
    await client.getSender(activeDcId)

    const refreshRefOnce = async () => {
        if (!refreshFileReference || refreshCount >= 2) return undefined
        if (!refreshInFlight) {
            refreshInFlight = (async () => {
                refreshCount++
                const nextRef = await refreshFileReference()
                if (nextRef && Buffer.isBuffer(nextRef)) {
                    currentFileReference = nextRef
                }
                return nextRef
            })().finally(() => {
                refreshInFlight = null
            })
        }
        return await refreshInFlight
    }

    const fetchPart = async (partIndex: number): Promise<void> => {
        const offset = partIndex * chunkSize
        const expectedLen = Math.min(chunkSize, totalBytes - offset)
        let attempt = 0
        let migrations = 0
        while (true) {
            if (failedError) throw failedError
            if (signal?.aborted) throw signal.reason || new Error('Telegram large file download aborted')
            try {
                const sender = await client.getSender(activeDcId)
                const location = new Api.InputDocumentFileLocation({
                    id: document.id,
                    accessHash: document.accessHash,
                    fileReference: currentFileReference,
                    thumbSize: '',
                })
                const request = new Api.upload.GetFile({
                    location,
                    offset: bigInt(offset),
                    limit: chunkSize,
                })
                const result = await client.invokeWithSender(request, sender)
                if (result instanceof Api.upload.FileCdnRedirect || result?.className === 'upload.FileCdnRedirect') {
                    throw new CdnRedirectFallbackError()
                }
                const rawBytes = result?.bytes
                const bytes = Buffer.isBuffer(rawBytes) ? rawBytes : rawBytes ? Buffer.from(rawBytes) : Buffer.alloc(0)
                if (bytes.length < expectedLen) {
                    throw new Error(`TIMEOUT: incomplete chunk at offset=${offset}, got=${bytes.length}, expected=${expectedLen}`)
                }
                await writeChunk(bytes, offset, expectedLen)
                downloadedBytes += expectedLen
                onProgress?.(downloadedBytes, totalBytes)
                return
            } catch (error: any) {
                if (error instanceof CdnRedirectFallbackError) throw error
                if (signal?.aborted) throw signal.reason || error
                if (error?.newDc && migrations < 3) {
                    migrations++
                    activeDcId = Number(error.newDc)
                    continue
                }
                if (typeof error?.seconds === 'number' && error.seconds > 0 && attempt < MAX_PART_RETRIES) {
                    attempt++
                    await sleep((Math.min(error.seconds, 30) + 1) * 1000)
                    continue
                }
                if (isFileRefError(error) && refreshFileReference) {
                    const refreshed = await refreshRefOnce()
                    if (refreshed) continue
                }
                if (isRetriableMtprotoChunkError(error) && attempt < MAX_PART_RETRIES) {
                    attempt++
                    await sleep(1000 * attempt)
                    continue
                }
                throw error
            }
        }
    }

    const worker = async () => {
        while (!failedError && !signal?.aborted) {
            if (beforePart) {
                await beforePart()
                if (failedError || signal?.aborted) return
            }
            const partIndex = nextPart++
            if (partIndex >= partCount) return
            try {
                await fetchPart(partIndex)
            } catch (error: any) {
                if (!failedError) failedError = error instanceof Error ? error : new Error(String(error))
                throw error
            }
        }
    }

    await Promise.all(Array.from({length: workerCount}, () => worker()))
    if (failedError) throw failedError
    if (signal?.aborted) throw signal.reason || new Error('Telegram large file download aborted')
    return totalBytes
}

export async function downloadDocumentInParallel(options: ParallelDocumentDownloadOptions): Promise<Buffer> {
    const totalBytes = Number(options.document.size?.toJSNumber?.() ?? options.document.size ?? 0)
    if (!Number.isSafeInteger(totalBytes) || totalBytes <= 0) {
        throw new Error(`Invalid Telegram document size: ${totalBytes}`)
    }
    const output = Buffer.allocUnsafe(totalBytes)
    await runParallelDocumentDownload(options, (bytes, offset, expectedLen) => {
        bytes.copy(output, offset, 0, expectedLen)
    })
    return output
}

/** Stream chunks directly to disk at their exact offsets so 512 MiB-1 GiB transfers stay at constant low RAM. */
export async function downloadDocumentInParallelToFile(
    options: ParallelDocumentDownloadOptions & { outputPath: string }
): Promise<number> {
    const {outputPath} = options
    await fs.promises.mkdir(path.dirname(outputPath), {recursive: true})
    const tempPath = `${outputPath}.${process.pid}.${Date.now()}.tmp`
    const fh = await fs.promises.open(tempPath, 'w+')
    let closed = false
    try {
        const totalBytes = await runParallelDocumentDownload(options, async (bytes, offset, expectedLen) => {
            let written = 0
            while (written < expectedLen) {
                const res = await fh.write(bytes, written, expectedLen - written, offset + written)
                if (!res.bytesWritten) throw new Error(`Short disk write at offset=${offset + written}`)
                written += res.bytesWritten
            }
        })
        await fh.close()
        closed = true
        const stat = await fs.promises.stat(tempPath)
        if (stat.size !== totalBytes) {
            throw new Error(`Downloaded file size mismatch: expected=${totalBytes}, actual=${stat.size}`)
        }
        await fs.promises.rename(tempPath, outputPath)
        return totalBytes
    } catch (error) {
        if (!closed) await fh.close().catch(() => undefined)
        await fs.promises.unlink(tempPath).catch(() => undefined)
        throw error
    }
}

function extractDownloadableDocument(message: any) {
    let media = message?.media
    if (media?.webpage?.document) media = media.webpage.document
    const doc = media?.document ?? media
    if (!doc || !doc.id || doc.accessHash === undefined || !doc.fileReference) return undefined
    const size = Number(doc.size?.toJSNumber?.() ?? doc.size ?? 0)
    if (!Number.isSafeInteger(size) || size <= LARGE_FILE_CHUNK_SIZE) return undefined
    return doc
}

const TRANSIENT_NET_CODES = new Set([
    'ECONNRESET',
    'ETIMEDOUT',
    'ECONNABORTED',
    'EPIPE',
    'EAI_AGAIN',
    'ENOTFOUND',
    'ERR_SOCKET_CLOSED',
    'UND_ERR_SOCKET',
])
const DOWNLOAD_RETRY_DELAYS_MS = [500, 1500]

function isTransientDownloadError(error: any): boolean {
    const code = String(error?.code || error?.cause?.code || '')
    if (TRANSIENT_NET_CODES.has(code)) return true
    const status = Number(error?.response?.status)
    if (status === 429 || status === 502 || status === 503 || status === 504) return true
    const msg = String(error?.message || error?.cause?.message || '')
    return /socket hang up|TLS connection|ECONNRESET|ETIMEDOUT/i.test(msg)
}

function buildProxyDownloadConfig(fileUrl: string, responseType: 'stream' | 'arraybuffer', maxContentLength: number): AxiosRequestConfig {
    const axiosConfig: AxiosRequestConfig = {
        method: 'GET',
        url: fileUrl,
        responseType,
        timeout: 60000,
        maxContentLength,
    }
    if (useProxy) {
        if (config.PROTOCOL === 'http' || config.PROTOCOL === 'https') {
            const agent = new HttpsProxyAgent(httpProxyUrl())
            axiosConfig.httpAgent = agent
            axiosConfig.httpsAgent = agent
        } else if (config.PROTOCOL === 'socks5') {
            const info = {
                hostname: config.HOST,
                port: config.PORT,
                username: config.USERNAME,
                password: config.PASSWORD
            }
            const agent = new SocksProxyAgent(info)
            axiosConfig.httpAgent = agent
            axiosConfig.httpsAgent = agent
        } else {
            throw new Error('Unsupported proxy protocol')
        }
    }
    return axiosConfig
}

async function runWithDownloadRetry<T>(operation: () => Promise<T>): Promise<T> {
    let lastError: unknown
    for (let attempt = 0; attempt <= DOWNLOAD_RETRY_DELAYS_MS.length; attempt++) {
        try {
            return await operation()
        } catch (error) {
            lastError = error
            if (attempt < DOWNLOAD_RETRY_DELAYS_MS.length && isTransientDownloadError(error)) {
                const delayMs = DOWNLOAD_RETRY_DELAYS_MS[attempt]
                LogUtils.config().getLogger('FileUtils').warn(`下载文件遇到网络波动，${delayMs}ms 后重试 (${attempt + 1}/${DOWNLOAD_RETRY_DELAYS_MS.length}):`, safeErrorDetails(error))
                await new Promise(resolve => {
                    const t = setTimeout(resolve, delayMs)
                    t.unref?.()
                })
                continue
            }
            throw error
        }
    }
    throw lastError
}

function httpProxyUrl(): string {
    const auth = config.USERNAME ? `${encodeURIComponent(config.USERNAME)}:${encodeURIComponent(config.PASSWORD || '')}@` : ''
    return `${config.PROTOCOL}://${auth}${config.HOST}:${config.PORT}`
}

export interface LargeFileDownloadProgress {
    downloaded: number
    total: number
    percent: number
}

export class FileUtils {
    private constructor() { //
    }
    private static instance = undefined
    private readonly LARGE_FILE_PROGRESS_LOG_INTERVAL = 5000
    private readonly LARGE_FILE_NO_PROGRESS_TIMEOUT = 60000

    static getInstance(): FileUtils {
        if (!FileUtils.instance) {
            FileUtils.instance = new FileUtils()
        }
        return FileUtils.instance
    }
    async downloadUrl2Buffer(url): Promise<Buffer> {
        const response = await axios.get(url, {
            responseType: 'arraybuffer',
            timeout: 30000,
            maxContentLength: 50 * 1024 * 1024,
        })
        const buff = Buffer.from(response.data)
        return buff
    }

    static async downloadWithProxy(fileUrl: string, savePath: string): Promise<void> {
        try {
            await runWithDownloadRetry(async () => {
                const axiosConfig = buildProxyDownloadConfig(fileUrl, 'stream', 256 * 1024 * 1024)
                try {
                    const response = await axios(axiosConfig)
                    await fs.promises.mkdir(path.dirname(savePath), {recursive: true})
                    const writer = fs.createWriteStream(savePath)
                    await pipeline(response.data, writer)
                } catch (error) {
                    await fs.promises.unlink(savePath).catch(() => undefined)
                    throw error
                }
            })
        } catch (error) {
            LogUtils.config().getLogger('FileUtils').error('下载文件失败:', safeErrorDetails(error))
            throw error
        }
    }

    public async downloadLargeFile(
        messageId: number,
        chatId: string | number,
        progressCallback?: (progress: LargeFileDownloadProgress) => void | Promise<void>,
        options?: {beforePart?: () => Promise<void>}
    ) {
        const logger = LogUtils.config().getLogger('FileUtils')
        const startTime = Date.now()
        let lastProgressTime = Date.now()
        let lastLogTime = 0
        let lastLoggedPercent = -1
        let lastDownloaded = 0
        logger.info(`开始下载 Telegram 大文件: messageId=${messageId}, chatId=${chatId}`)
        const mtClient = BotMTProtoClient.getSpyClient('botMTPClient').client
        const chat = await mtClient.getInputEntity(chatId)
        const messages = await mtClient?.getMessages(chat, {ids: messageId})
        if (messages?.[0]) {
            const reportProgress = (downloadedBytes: number, totalBytes: number) => {
                lastDownloaded = downloadedBytes
                lastProgressTime = Date.now()

                const percent = totalBytes > 0 ? Math.floor(downloadedBytes / totalBytes * 100) : 0
                void Promise.resolve(progressCallback?.({
                    downloaded: downloadedBytes,
                    total: totalBytes,
                    percent
                })).catch(() => undefined)
                const shouldLog = Date.now() - lastLogTime >= this.LARGE_FILE_PROGRESS_LOG_INTERVAL ||
                    percent >= lastLoggedPercent + 5 ||
                    downloadedBytes >= totalBytes
                if (shouldLog) {
                    lastLogTime = Date.now()
                    lastLoggedPercent = percent
                    logger.info(`Telegram 大文件下载进度: messageId=${messageId}, downloaded=${this.formatBytes(downloadedBytes)}, total=${totalBytes ? this.formatBytes(totalBytes) : 'unknown'}, progress=${totalBytes ? `${percent}%` : 'unknown'}`)
                }
            }

            const abortSignal: {aborted: boolean; reason?: Error} = {aborted: false}
            const doc = extractDownloadableDocument(messages[0])
            const workers = resolveLargeFileDownloadWorkers()
            const canUseParallel = Boolean(
                doc &&
                typeof mtClient?.getSender === 'function' &&
                typeof mtClient?.invokeWithSender === 'function'
            )

            const runDownload = async () => {
                if (canUseParallel && doc) {
                    logger.info(`Telegram 大文件启用并发分片下载: messageId=${messageId}, size=${this.formatBytes(Number(doc.size?.toJSNumber?.() ?? doc.size ?? 0))}, chunkSize=512KB, workers=${workers}`)
                    try {
                        return await downloadDocumentInParallel({
                            client: mtClient,
                            document: doc,
                            chunkSize: LARGE_FILE_CHUNK_SIZE,
                            workers,
                            signal: abortSignal,
                            beforePart: options?.beforePart,
                            refreshFileReference: async () => {
                                const refreshed = await mtClient.getMessages(chat, {ids: messageId})
                                return extractDownloadableDocument(refreshed?.[0])?.fileReference
                            },
                            onProgress: reportProgress,
                        })
                    } catch (error) {
                        if (!(error instanceof CdnRedirectFallbackError)) throw error
                        logger.warn(`Telegram 大文件返回 CDN 重定向，回退默认下载器: messageId=${messageId}`)
                    }
                }
                return await messages[0].downloadMedia({
                    progressCallback: (downloaded: any, fullSize: any) => {
                        const downloadedBytes = Number(downloaded?.toJSNumber?.() ?? downloaded ?? 0)
                        const totalBytes = Number(fullSize?.toJSNumber?.() ?? fullSize ?? 0)
                        reportProgress(downloadedBytes, totalBytes)
                    }
                })
            }

            const downloadPromise = runDownload()
            const timeoutPromise = new Promise<never>((_, reject) => {
                const interval = setInterval(() => {
                    if (Date.now() - lastProgressTime > this.LARGE_FILE_NO_PROGRESS_TIMEOUT) {
                        clearInterval(interval)
                        const timeoutErr = new Error(`Telegram large file download no progress for ${this.LARGE_FILE_NO_PROGRESS_TIMEOUT}ms, downloaded=${this.formatBytes(lastDownloaded)}`)
                        abortSignal.aborted = true
                        abortSignal.reason = timeoutErr
                        reject(timeoutErr)
                    }
                }, 5000)
                interval.unref?.()
                downloadPromise.finally(() => clearInterval(interval)).catch(() => undefined)
            })
            const buffer = await Promise.race([downloadPromise, timeoutPromise])
            const size = Buffer.isBuffer(buffer) ? buffer.length : Buffer.byteLength(buffer || '')
            const costMs = Math.max(1, Date.now() - startTime)
            const speedMbps = (size / (1024 * 1024)) / (costMs / 1000)
            logger.info(`Telegram 大文件下载完成: messageId=${messageId}, size=${this.formatBytes(size)}, cost=${costMs}ms, speed=${speedMbps.toFixed(2)}MB/s`)
            return buffer
        }
        logger.warn(`Telegram 大文件下载失败: 未找到消息 messageId=${messageId}, chatId=${chatId}`)
    }

    /** Stream a Telegram large file directly to outputPath without holding the full file in RAM. */
    public async downloadLargeFileToPath(
        messageId: number,
        chatId: string | number,
        outputPath: string,
        progressCallback?: (progress: LargeFileDownloadProgress) => void | Promise<void>,
        options?: {beforePart?: () => Promise<void>}
    ): Promise<{filePath: string; size: number} | undefined> {
        const logger = LogUtils.config().getLogger('FileUtils')
        const startTime = Date.now()
        let lastProgressTime = Date.now()
        let lastLogTime = 0
        let lastLoggedPercent = -1
        let lastDownloaded = 0
        logger.info(`开始流式下载 Telegram 大文件: messageId=${messageId}, chatId=${chatId}, outputPath=${outputPath}`)
        const mtClient = BotMTProtoClient.getSpyClient('botMTPClient').client
        const chat = await mtClient.getInputEntity(chatId)
        const messages = await mtClient?.getMessages(chat, {ids: messageId})
        if (!messages?.[0]) {
            logger.warn(`Telegram 大文件下载失败: 未找到消息 messageId=${messageId}, chatId=${chatId}`)
            return undefined
        }

        const reportProgress = (downloadedBytes: number, totalBytes: number) => {
            lastDownloaded = downloadedBytes
            lastProgressTime = Date.now()

            const percent = totalBytes > 0 ? Math.floor(downloadedBytes / totalBytes * 100) : 0
            void Promise.resolve(progressCallback?.({
                downloaded: downloadedBytes,
                total: totalBytes,
                percent
            })).catch(() => undefined)
            const shouldLog = Date.now() - lastLogTime >= this.LARGE_FILE_PROGRESS_LOG_INTERVAL ||
                percent >= lastLoggedPercent + 5 ||
                downloadedBytes >= totalBytes
            if (shouldLog) {
                lastLogTime = Date.now()
                lastLoggedPercent = percent
                logger.info(`Telegram 大文件下载进度: messageId=${messageId}, downloaded=${this.formatBytes(downloadedBytes)}, total=${totalBytes ? this.formatBytes(totalBytes) : 'unknown'}, progress=${totalBytes ? `${percent}%` : 'unknown'}`)
            }
        }

        const abortSignal: {aborted: boolean; reason?: Error} = {aborted: false}
        const doc = extractDownloadableDocument(messages[0])
        const workers = resolveLargeFileDownloadWorkers()
        const canUseParallel = Boolean(
            doc &&
            typeof mtClient?.getSender === 'function' &&
            typeof mtClient?.invokeWithSender === 'function'
        )

        const runDownload = async (): Promise<number> => {
            if (canUseParallel && doc) {
                logger.info(`Telegram 大文件启用流式并发分片下载: messageId=${messageId}, size=${this.formatBytes(Number(doc.size?.toJSNumber?.() ?? doc.size ?? 0))}, chunkSize=512KB, workers=${workers}`)
                try {
                    return await downloadDocumentInParallelToFile({
                        client: mtClient,
                        document: doc,
                        outputPath,
                        chunkSize: LARGE_FILE_CHUNK_SIZE,
                        workers,
                        signal: abortSignal,
                        beforePart: options?.beforePart,
                        refreshFileReference: async () => {
                            const refreshed = await mtClient.getMessages(chat, {ids: messageId})
                            return extractDownloadableDocument(refreshed?.[0])?.fileReference
                        },
                        onProgress: reportProgress,
                    })
                } catch (error) {
                    if (!(error instanceof CdnRedirectFallbackError)) throw error
                    logger.warn(`Telegram 大文件返回 CDN 重定向，回退默认流式下载器: messageId=${messageId}`)
                }
            }
            await fs.promises.mkdir(path.dirname(outputPath), {recursive: true})
            const tempPath = `${outputPath}.${process.pid}.${Date.now()}.tmp`
            try {
                await messages[0].downloadMedia({
                    outputFile: tempPath,
                    progressCallback: (downloaded: any, fullSize: any) => {
                        const downloadedBytes = Number(downloaded?.toJSNumber?.() ?? downloaded ?? 0)
                        const totalBytes = Number(fullSize?.toJSNumber?.() ?? fullSize ?? 0)
                        reportProgress(downloadedBytes, totalBytes)
                    }
                })
                const stat = await fs.promises.stat(tempPath)
                if (stat.size <= 0) throw new Error('Telegram fallback download produced empty file')
                await fs.promises.rename(tempPath, outputPath)
                return stat.size
            } catch (error) {
                await fs.promises.unlink(tempPath).catch(() => undefined)
                throw error
            }
        }

        const downloadPromise = runDownload()
        const timeoutPromise = new Promise<never>((_, reject) => {
            const interval = setInterval(() => {
                if (Date.now() - lastProgressTime > this.LARGE_FILE_NO_PROGRESS_TIMEOUT) {
                    clearInterval(interval)
                    const timeoutErr = new Error(`Telegram large file download no progress for ${this.LARGE_FILE_NO_PROGRESS_TIMEOUT}ms, downloaded=${this.formatBytes(lastDownloaded)}`)
                    abortSignal.aborted = true
                    abortSignal.reason = timeoutErr
                    reject(timeoutErr)
                }
            }, 5000)
            interval.unref?.()
            downloadPromise.finally(() => clearInterval(interval)).catch(() => undefined)
        })
        const size = await Promise.race([downloadPromise, timeoutPromise])
        const costMs = Math.max(1, Date.now() - startTime)
        const speedMbps = (size / (1024 * 1024)) / (costMs / 1000)
        logger.info(`Telegram 大文件流式下载完成: messageId=${messageId}, size=${this.formatBytes(size)}, cost=${costMs}ms, speed=${speedMbps.toFixed(2)}MB/s`)
        return {filePath: outputPath, size}
    }

    private formatBytes(bytes: number): string {
        if (!bytes) {
            return '0B'
        }

        const units = ['B', 'KB', 'MB', 'GB']
        const index = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1)
        return `${(bytes / Math.pow(1024, index)).toFixed(2)}${units[index]}`
    }

    static async downloadBufferWithProxy(fileUrl: string): Promise<Buffer> {
        try {
            return await runWithDownloadRetry(async () => {
                const axiosConfig = buildProxyDownloadConfig(fileUrl, 'arraybuffer', 50 * 1024 * 1024)
                const response = await axios(axiosConfig)
                return Buffer.from(response.data)
            })
        } catch (error) {
            LogUtils.config().getLogger('FileUtils').error('下载文件失败:', safeErrorDetails(error))
            throw error
        }
    }

    static joinURL = (...parts) => {
        // 过滤掉空值（null、undefined 或空字符串），并且去除每个部分的开头和结尾的斜杠
        const validParts = parts.filter(part => part).map(part => part.replace(/^\/+|\/+$/g, ''))
        // 使用 '/' 拼接所有有效部分
        return validParts.join('/')
    }

    static saveFile(buff: Buffer, fileName: string) {
        const staticUrl = 'save-files'
        const tempname = '_temp'
        const proxyUrl = config.CALLBACK_API
        const tempDir = join(staticUrl, tempname)
        // 检查 temp 目录是否存在，如果不存在则递归创建
        if (!fs.existsSync(tempDir)) {
            fs.mkdirSync(tempDir, {recursive: true})
        }
        // 清洗文件名防止路径穿越
        const safeName = path.basename(String(fileName || 'file').replace(/\\/g, '/')) || 'file'
        const destPath = join(tempDir, safeName)
        // 复制文件到 temp 目录
        fs.writeFileSync(destPath, buff)
        const url = FileUtils.joinURL(proxyUrl, tempname, safeName)
        const t = setTimeout(() => {
            // 删除文件
            fs.unlink(destPath, (err) => {
                if (err && err.code !== 'ENOENT') {
                    console.error('删除文件时出错:', err)
                } else if (!err) {
                    console.log(`文件 ${destPath} 已删除`)
                }
            })
        }, 1000 * 60 * 5)
        t.unref?.()
        return url
    }
}