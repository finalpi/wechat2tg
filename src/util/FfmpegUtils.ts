import * as fs from 'node:fs'
import {execFile} from 'node:child_process'
import TgsUtils from './TgsUtils'
import WxLimitConstants from '../constant/WxLimitConstant'
import sharp from 'sharp'
import {FileBox} from 'file-box'
import {ffmpegBinary, probeMediaDuration} from './FfmpegBinary'
// eslint-disable-next-line @typescript-eslint/no-var-requires
const ffmpeg = require('fluent-ffmpeg')

const WEBM_INITIAL_MAX_SIDE = 240
const WEBM_INITIAL_FPS = 20
const WEBM_INITIAL_COLORS = 128
const WEBM_MAX_ATTEMPTS = 4
const WEBM_TIMEOUT_MS = 45_000
const WEBM_THREADS = 2

const WEBP_INITIAL_MAX_SIDE = 240
const WEBP_INITIAL_COLORS = 128
const WEBP_MAX_ATTEMPTS = 4

export interface WebmGifPlan {
    maxSide: number
    fps: number
    colors: number
}

function clamp(value: number, min: number, max: number): number {
    return Math.min(max, Math.max(min, value))
}

function roundTo8(value: number, min: number): number {
    return Math.max(min, Math.round(value / 8) * 8)
}

export function buildWebmGifFilter(maxSide: number, fps: number, colors: number): string {
    return [
        `fps=${fps},scale='min(${maxSide},iw)':-1:flags=lanczos,split[s0][s1]`,
        `[s0]palettegen=max_colors=${colors}:stats_mode=diff:reserve_transparent=1[p]`,
        `[s1][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle:alpha_threshold=128`,
    ].join(';')
}

export function computeNextWebmPlan(
    current: WebmGifPlan,
    actualBytes: number,
    maxBytes = WxLimitConstants.MAX_GIF_SIZE,
): WebmGifPlan | null {
    const minSide = 88
    const minFps = 10
    const minColors = 48
    const ratio = actualBytes > 0 ? actualBytes / maxBytes : 2

    // Framerate-first strategy: shrink dimensions and palette colors before touching FPS.
    const scaleFactor = clamp(Math.sqrt(maxBytes / Math.max(actualBytes, 1)) * 0.92, 0.55, 0.88)
    let nextSide = roundTo8(current.maxSide * scaleFactor, minSide)
    if (nextSide >= current.maxSide && current.maxSide > minSide) {
        nextSide = Math.max(minSide, current.maxSide - 24)
    }
    const nextColors = Math.max(minColors, Math.round(current.colors * 0.72))

    let nextFps = current.fps
    const shouldDropFps = (nextSide <= 160 && nextColors <= 64) || ratio > 2.4
    if (shouldDropFps && nextFps > minFps) {
        const fpsDrop = ratio > 2.8 ? 5 : 4
        nextFps = Math.max(minFps, current.fps - fpsDrop)
    }

    if (nextSide === current.maxSide && nextFps === current.fps && nextColors === current.colors) {
        if (nextFps > minFps) {
            return {...current, fps: Math.max(minFps, current.fps - 4)}
        }
        return null
    }
    return {maxSide: nextSide, fps: nextFps, colors: nextColors}
}

export class ConverterHelper {
    constructor() {
        ffmpeg.setFfmpegPath(ffmpegBinary())
    }

    private async safeUnlink(filePath: string | Buffer): Promise<void> {
        if (typeof filePath === 'string') {
            await fs.promises.unlink(filePath).catch(() => undefined)
        }
    }

    async webpToGif(inputFile: string | Buffer, outputFile: string): Promise<void> {
        const tmpOutput = `${outputFile}.${process.pid}.${Date.now()}.tmp.gif`
        let maxSide = WEBP_INITIAL_MAX_SIDE
        let colours = WEBP_INITIAL_COLORS
        try {
            const inputBuffer = typeof inputFile === 'string'
                ? await fs.promises.readFile(inputFile)
                : inputFile
            for (let attempt = 0; attempt < WEBP_MAX_ATTEMPTS; attempt++) {
                await this.safeUnlink(tmpOutput)
                await sharp(inputBuffer, {animated: true})
                    .resize(maxSide, maxSide, {fit: 'inside', withoutEnlargement: true})
                    .gif({colours, effort: 4})
                    .toFile(tmpOutput)
                const stats = await fs.promises.stat(tmpOutput)
                if (stats.size > 0 && stats.size <= WxLimitConstants.MAX_GIF_SIZE) {
                    await fs.promises.rename(tmpOutput, outputFile)
                    return
                }
                const scaleFactor = clamp(Math.sqrt(WxLimitConstants.MAX_GIF_SIZE / Math.max(stats.size, 1)) * 0.9, 0.55, 0.85)
                const nextSide = roundTo8(maxSide * scaleFactor, 96)
                const nextColours = Math.max(32, Math.round(colours * 0.65))
                if (nextSide === maxSide && nextColours === colours) {
                    break
                }
                maxSide = nextSide
                colours = nextColours
            }
            throw new Error('无法将 WebP 贴纸压缩到 1MB 以下')
        } catch (err) {
            console.error('Error during conversion:', err)
            await this.safeUnlink(tmpOutput)
            throw err
        } finally {
            await this.safeUnlink(tmpOutput)
            await this.safeUnlink(inputFile)
        }
    }

    async oggToMp3(inputFile: string | Buffer, outputFile: string): Promise<Buffer> {
        return new Promise((resolve, reject) => {
            let settled = false
            const command = ffmpeg(inputFile)
                .inputFormat('ogg')  // 指定输入格式为 OGG
                .outputFormat('mp3') // 指定输出格式为 MP3
            const timer = setTimeout(() => {
                if (settled) return
                settled = true
                try { command.kill('SIGKILL') } catch { /* ignore */ }
                void Promise.all([this.safeUnlink(inputFile), this.safeUnlink(outputFile)]).finally(() => reject(new Error('OGG to MP3 conversion timeout')))
            }, 60000)
            timer.unref?.()
            command
                .on('error', (err) => {
                    clearTimeout(timer)
                    if (settled) return
                    settled = true
                    void Promise.all([this.safeUnlink(inputFile), this.safeUnlink(outputFile)]).finally(() => reject(`Error during conversion: ${err.message}`))
                })
                .on('end', () => {
                    clearTimeout(timer)
                    if (settled) return
                    console.log('Conversion finished!')
                    const fb = FileBox.fromFile(outputFile)
                    fb.toBuffer().then(async buffer => {
                        settled = true
                        await Promise.all([this.safeUnlink(inputFile), this.safeUnlink(outputFile)])
                        resolve(buffer) // 转换完成后 resolve
                    }).catch(async err => {
                        settled = true
                        await Promise.all([this.safeUnlink(inputFile), this.safeUnlink(outputFile)])
                        reject(err)
                    })
                })
                .save(outputFile) // 将转换后的 MP3 保存为指定文件
        })
    }

    async webmToGif(inputFile: string | Buffer, outputFile: string): Promise<void> {
        if (typeof inputFile !== 'string') {
            throw new Error('WEBM input file must be a path')
        }
        const tmpOutput = `${outputFile}.${process.pid}.${Date.now()}.tmp.gif`
        const convertOnce = (plan: WebmGifPlan) => new Promise<void>((resolve, reject) => {
            const filter = buildWebmGifFilter(plan.maxSide, plan.fps, plan.colors)
            execFile(
                ffmpegBinary(),
                [
                    '-hide_banner', '-loglevel', 'error', '-y',
                    '-threads', String(WEBM_THREADS),
                    '-i', inputFile,
                    '-filter_complex', filter,
                    '-loop', '0',
                    '-f', 'gif',
                    tmpOutput,
                ],
                {timeout: WEBM_TIMEOUT_MS, maxBuffer: 2 * 1024 * 1024},
                err => err ? reject(err) : resolve(),
            )
        })

        let plan: WebmGifPlan | null = {
            maxSide: WEBM_INITIAL_MAX_SIDE,
            fps: WEBM_INITIAL_FPS,
            colors: WEBM_INITIAL_COLORS,
        }
        try {
            for (let attempt = 0; attempt < WEBM_MAX_ATTEMPTS && plan; attempt++) {
                await this.safeUnlink(tmpOutput)
                await convertOnce(plan)
                const stats = await fs.promises.stat(tmpOutput)
                if (stats.size > 0 && stats.size <= WxLimitConstants.MAX_GIF_SIZE) {
                    await fs.promises.rename(tmpOutput, outputFile)
                    return
                }
                plan = computeNextWebmPlan(plan, stats.size, WxLimitConstants.MAX_GIF_SIZE)
            }
            throw new Error('无法将文件压缩到 1MB 以下')
        } catch (error) {
            console.error('an error happened: ' + (error?.message || error))
            await this.safeUnlink(tmpOutput)
            throw error
        } finally {
            await this.safeUnlink(tmpOutput)
            await this.safeUnlink(inputFile)
        }
    }

    async tgsToGif(inputFile: string | Buffer, outputFile: string, lottie_config?: {
        width?: number,
        height?: number
    }): Promise<void> {
        if (typeof inputFile !== 'string') {
            throw new Error('Input file must be a string')
        }
        try {
            await new TgsUtils().tgsToGif(inputFile, outputFile, lottie_config)
        } finally {
            await this.safeUnlink(inputFile)
        }
    }

    extractThumbnail(videoPath: string, outputImage: string, time = '00:00:01'): Promise<string> {
        return new Promise((resolve, reject) => {
            execFile(
                ffmpegBinary(),
                ['-hide_banner', '-loglevel', 'error', '-y', '-ss', time, '-i', videoPath, '-frames:v', '1', '-vf', 'scale=320:-2', outputImage],
                {timeout: 30000, maxBuffer: 1024 * 1024},
                err => err ? reject(err) : resolve(outputImage)
            )
        })
    }

    async getVideoDuration(videoPath: string): Promise<number> {
        const duration = await probeMediaDuration(videoPath)
        return Math.floor(duration || 0)
    }
}
