import {spawn} from 'node:child_process'
import * as fs from 'node:fs'
import * as os from 'node:os'
import * as path from 'node:path'
import * as zlib from 'node:zlib'
import {promisify} from 'node:util'
import WxLimitConstants from '../constant/WxLimitConstant'

const gunzipAsync = promisify(zlib.gunzip)

const TGS_STEP_TIMEOUT_MS = 45_000
const TGS_MAX_ATTEMPTS = 6
export const TGS_DEFAULT_SIZE = 240
export const TGS_INITIAL_FPS = 25
export const TGS_INITIAL_QUALITY = 80
export const TGS_RENDER_THREADS = 2

export interface TgsEncodePlan {
    size: number
    fps: number
    quality: number
    fast: boolean
}

export interface TgsRunnerDeps {
    gunzip?: (input: Buffer) => Promise<Buffer>
    renderFrames?: (jsonPath: string, outDir: string, opts: {width: number; height: number; fps: number; threads: number}) => Promise<void>
    encodeGif?: (frames: string[], outputPath: string, opts: {width: number; height: number; fps: number; quality: number; fast: boolean}) => Promise<void>
    listFrames?: (outDir: string) => Promise<string[]>
    statSize?: (filePath: string) => Promise<number>
}

function clamp(value: number, min: number, max: number): number {
    return Math.min(max, Math.max(min, value))
}

function roundTo8(value: number, min: number): number {
    return Math.max(min, Math.round(value / 8) * 8)
}

/**
 * Evenly subsamples rendered PNG frames while computing the matching playback FPS
 * so animation duration remains identical to the source.
 */
export function selectSubsampledFrames(
    frames: string[],
    originalFps: number,
    targetFps: number,
): {frames: string[]; fps: number} {
    if (frames.length <= 2 || targetFps >= originalFps) {
        return {frames, fps: originalFps}
    }
    const targetCount = Math.max(2, Math.round(frames.length * (targetFps / originalFps)))
    if (targetCount >= frames.length) {
        return {frames, fps: originalFps}
    }
    const picked: string[] = []
    let lastIdx = -1
    for (let i = 0; i < targetCount; i++) {
        const idx = Math.min(frames.length - 1, Math.floor((i * frames.length) / targetCount))
        if (idx !== lastIdx) {
            picked.push(frames[idx])
            lastIdx = idx
        }
    }
    const effectiveFps = Math.max(1, Number((originalFps * (picked.length / frames.length)).toFixed(2)))
    return {frames: picked, fps: effectiveFps}
}

/**
 * Computes the next gifski encoding plan when the previous output exceeded maxBytes.
 * Never requires re-rendering Lottie frames because gifski rescales PNGs and subsamples frames directly.
 */
export function computeNextTgsEncodePlan(
    current: TgsEncodePlan,
    actualBytes: number,
    maxBytes = WxLimitConstants.MAX_GIF_SIZE,
): TgsEncodePlan | null {
    const minQuality = 20
    const minFps = 10
    const minSize = 96
    const ratio = actualBytes > 0 ? actualBytes / maxBytes : 2

    let nextQuality = current.quality
    let nextFps = current.fps
    let nextSize = current.size
    let nextFast = current.fast

    // Framerate-first strategy: reduce quality/fast and pixel dimensions first to preserve smooth FPS.
    if (nextQuality > minQuality) {
        const targetQ = Math.floor(current.quality * Math.pow(maxBytes / Math.max(actualBytes, 1), 1.15))
        nextQuality = clamp(Math.min(current.quality - 15, targetQ), minQuality, 95)
        if (ratio > 1.2 || nextQuality <= 60) {
            nextFast = false
        }
    } else if (nextFast) {
        nextFast = false
    }

    if (ratio > 1.3 || current.quality <= 50) {
        if (nextSize > minSize) {
            const scaleFactor = clamp(Math.sqrt(maxBytes / Math.max(actualBytes, 1)) * 0.94, 0.55, 0.88)
            nextSize = roundTo8(current.size * scaleFactor, minSize)
            if (nextSize >= current.size) {
                nextSize = Math.max(minSize, current.size - 24)
            }
        }
    }

    // Only reduce FPS as a last resort when quality & dimensions are already tight (or extreme oversize).
    const shouldDropFps = (nextQuality <= 35 && nextSize <= 160) || ratio > 2.6
    if (shouldDropFps && nextFps > minFps) {
        const fpsStep = ratio > 3.0 ? 6 : 5
        nextFps = Math.max(minFps, nextFps - fpsStep)
    }

    const unchanged = nextQuality === current.quality
        && nextFps === current.fps
        && nextSize === current.size
        && nextFast === current.fast
    if (unchanged) {
        if (nextFps > minFps) {
            return {...current, fps: Math.max(minFps, current.fps - 5), fast: false}
        }
        if (nextSize > 64) {
            return {...current, size: Math.max(64, current.size - 24), fast: false}
        }
        return null
    }
    return {size: nextSize, fps: nextFps, quality: nextQuality, fast: nextFast}
}

function runBinary(command: string, args: string[], timeoutMs = TGS_STEP_TIMEOUT_MS): Promise<void> {
    return new Promise((resolve, reject) => {
        const useProcessGroup = process.platform !== 'win32'
        const child = spawn(command, args, {
            detached: useProcessGroup,
            stdio: ['ignore', 'pipe', 'pipe'],
        })
        let settled = false
        let stderr = ''
        child.stderr?.on('data', chunk => {
            if (stderr.length < 4096) stderr += chunk.toString()
        })
        const killTree = () => {
            try {
                if (useProcessGroup && child.pid) {
                    process.kill(-child.pid, 'SIGKILL')
                } else {
                    child.kill('SIGKILL')
                }
            } catch { /* process already exited */ }
        }
        const timer = setTimeout(() => {
            if (settled) return
            settled = true
            killTree()
            reject(new Error(`${path.basename(command)} 转换超时 (${timeoutMs}ms)`))
        }, timeoutMs)
        timer.unref?.()
        child.on('error', err => {
            clearTimeout(timer)
            if (settled) return
            settled = true
            reject(new Error(`${path.basename(command)} 启动失败: ${err?.message || err}`))
        })
        child.on('close', (code, signal) => {
            clearTimeout(timer)
            if (settled) return
            settled = true
            if (code === 0) {
                resolve()
            } else {
                const detail = stderr.trim().slice(0, 300)
                reject(new Error(`${path.basename(command)} 失败 (code=${code}, signal=${signal})${detail ? `: ${detail}` : ''}`))
            }
        })
    })
}

async function safeUnlink(filePath: string): Promise<void> {
    await fs.promises.unlink(filePath).catch(() => undefined)
}

export default class TgsUtils {
    constructor(private readonly deps: TgsRunnerDeps = {}) {}

    async tgsToGif(inputFile: string, outputFile: string, lottieConfig?: {
        width?: number,
        height?: number,
    }): Promise<string> {
        const initialSize = clamp(
            Math.round(Math.min(lottieConfig?.width || TGS_DEFAULT_SIZE, lottieConfig?.height || TGS_DEFAULT_SIZE)),
            96,
            320,
        )
        const tmpDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'wx2tg-tgs-'))
        const tmpOutput = `${outputFile}.${process.pid}.${Date.now()}.tmp.gif`
        const commitOutput = async () => {
            await fs.promises.rename(tmpOutput, outputFile)
            return outputFile
        }

        try {
            // 1. Decompress .tgs in-process (no bash/gunzip subprocess)
            let jsonPath = inputFile
            if (inputFile.toLowerCase().endsWith('.tgs')) {
                const compressed = await fs.promises.readFile(inputFile)
                const decompressed = await (this.deps.gunzip ?? gunzipAsync)(compressed)
                jsonPath = path.join(tmpDir, 'animation.json')
                await fs.promises.writeFile(jsonPath, decompressed)
            }

            // 2. Render PNG frames ONCE at target initial dimensions & FPS
            const renderFrames = this.deps.renderFrames ?? (async (src, outDir, opts) => {
                await runBinary('/usr/bin/lottie_to_png', [
                    '--width', String(opts.width),
                    '--height', String(opts.height),
                    '--fps', String(opts.fps),
                    '--threads', String(opts.threads),
                    '--output', outDir,
                    src,
                ])
            })
            await renderFrames(jsonPath, tmpDir, {
                width: initialSize,
                height: initialSize,
                fps: TGS_INITIAL_FPS,
                threads: TGS_RENDER_THREADS,
            })

            const listFrames = this.deps.listFrames ?? (async dir => {
                const entries = await fs.promises.readdir(dir)
                return entries
                    .filter(name => name.endsWith('.png'))
                    .sort((a, b) => a.localeCompare(b))
                    .map(name => path.join(dir, name))
            })
            const allFrames = await listFrames(tmpDir)
            if (allFrames.length === 0) {
                throw new Error('TGS 未渲染出任何帧')
            }

            // 3. Encode with gifski; on oversize retries, reuse the already-rendered PNG frames!
            const encodeGif = this.deps.encodeGif ?? (async (frames, outPath, opts) => {
                const args = ['--quiet', '-o', outPath, '--fps', String(opts.fps), '--width', String(opts.width), '--height', String(opts.height), '--quality', String(opts.quality)]
                if (opts.fast) args.push('--fast')
                args.push(...frames)
                await runBinary('/usr/bin/gifski', args)
            })
            const statSize = this.deps.statSize ?? (async filePath => (await fs.promises.stat(filePath)).size)

            let plan: TgsEncodePlan | null = {
                size: initialSize,
                fps: TGS_INITIAL_FPS,
                quality: TGS_INITIAL_QUALITY,
                fast: true,
            }

            for (let attempt = 0; attempt < TGS_MAX_ATTEMPTS && plan; attempt++) {
                await safeUnlink(tmpOutput)
                const sampled = selectSubsampledFrames(allFrames, TGS_INITIAL_FPS, plan.fps)
                await encodeGif(sampled.frames, tmpOutput, {
                    width: plan.size,
                    height: plan.size,
                    fps: sampled.fps,
                    quality: plan.quality,
                    fast: plan.fast,
                })
                const size = await statSize(tmpOutput)
                if (size > 0 && size <= WxLimitConstants.MAX_GIF_SIZE) {
                    return await commitOutput()
                }
                plan = computeNextTgsEncodePlan(plan, size, WxLimitConstants.MAX_GIF_SIZE)
            }

            throw new Error('不能压缩gif到1MB以下')
        } finally {
            await safeUnlink(tmpOutput)
            await fs.promises.rm(tmpDir, {recursive: true, force: true}).catch(() => undefined)
        }
    }
}
