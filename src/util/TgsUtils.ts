import {spawn} from 'node:child_process'
import * as fs from 'node:fs'
import WxLimitConstants from '../constant/WxLimitConstant'

const TGS_TIMEOUT_MS = 90_000
const TGS_MAX_LOOPS = 8
const TGS_INITIAL_FPS = 25

function runLottieScript(args: string[], timeoutMs = TGS_TIMEOUT_MS): Promise<void> {
    return new Promise((resolve, reject) => {
        const useProcessGroup = process.platform !== 'win32'
        const child = spawn('bash', args, {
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
            reject(new Error(`TGS 转换超时 (${timeoutMs}ms)`))
        }, timeoutMs)
        timer.unref?.()
        child.on('error', err => {
            clearTimeout(timer)
            if (settled) return
            settled = true
            reject(new Error(`TGS 转换启动失败: ${err?.message || err}`))
        })
        child.on('close', (code, signal) => {
            clearTimeout(timer)
            if (settled) return
            settled = true
            if (code === 0) {
                resolve()
            } else {
                const detail = stderr.trim().slice(0, 300)
                reject(new Error(`TGS 转换失败 (code=${code}, signal=${signal})${detail ? `: ${detail}` : ''}`))
            }
        })
    })
}

async function safeUnlink(filePath: string): Promise<void> {
    await fs.promises.unlink(filePath).catch(() => undefined)
}

export default class TgsUtils {
    async tgsToGif(inputFile: string, outputFile: string, lottieConfig?: {
        width?: number | 128,
        height?: number | 128,
    }) {
        const tmpOutput = `${outputFile}.${process.pid}.${Date.now()}.tmp.gif`
        const commitOutput = async () => {
            await fs.promises.rename(tmpOutput, outputFile)
            return outputFile
        }
        try {
            const baseArgs = ['/usr/bin/lottie_to_gif.sh', '--output', tmpOutput, '--fps', String(TGS_INITIAL_FPS)]
            if (lottieConfig?.height) {
                baseArgs.push('--height', lottieConfig.height.toString())
            }
            if (lottieConfig?.width) {
                baseArgs.push('--width', lottieConfig.width.toString())
            }
            baseArgs.push(inputFile)

            await runLottieScript(baseArgs)
            const initialStat = await fs.promises.stat(tmpOutput)
            if (initialStat.size <= WxLimitConstants.MAX_GIF_SIZE) {
                return await commitOutput()
            }

            // 第二次压缩：按经验公式拟合到 1MB，先降 quality 和 fps，尽量保留分辨率
            const b = 0.85
            const S0 = initialStat.size
            const Q0 = 90
            const targetSize = WxLimitConstants.MAX_GIF_SIZE
            let Q1 = Math.floor(Q0 * Math.pow(targetSize / S0, 1 / b))
            if (Q1 < 10) Q1 = 10
            if (Q1 > 99) Q1 = 99

            await safeUnlink(tmpOutput)
            const secondArgs = [
                '/usr/bin/lottie_to_gif.sh',
                '--output', tmpOutput,
                '--fps', '20',
                '--quality', Q1.toString(),
                ...(lottieConfig?.height ? ['--height', lottieConfig.height.toString()] : []),
                ...(lottieConfig?.width ? ['--width', lottieConfig.width.toString()] : []),
                inputFile,
            ]
            await runLottieScript(secondArgs)

            const secondStat = await fs.promises.stat(tmpOutput)
            if (secondStat.size <= WxLimitConstants.MAX_GIF_SIZE) {
                return await commitOutput()
            }

            const minQuality = 10
            const minFps = 8
            const minWidth = 32
            const minHeight = 32
            let curQuality = Math.max(minQuality, Q1 - 15)
            let curFps = 18
            let curWidth = lottieConfig?.width || 128
            let curHeight = lottieConfig?.height || 128

            for (let attempt = 0; attempt < TGS_MAX_LOOPS; attempt++) {
                await safeUnlink(tmpOutput)
                const loopArgs = [
                    '/usr/bin/lottie_to_gif.sh',
                    '--output', tmpOutput,
                    '--quality', curQuality.toString(),
                    '--fps', curFps.toString(),
                    '--width', curWidth.toString(),
                    '--height', curHeight.toString(),
                    inputFile,
                ]
                await runLottieScript(loopArgs)
                const stat = await fs.promises.stat(tmpOutput)
                if (stat.size <= WxLimitConstants.MAX_GIF_SIZE) {
                    return await commitOutput()
                }

                if (curQuality > minQuality) {
                    curQuality = Math.max(minQuality, curQuality - 15)
                } else if (curFps > minFps) {
                    curFps = Math.max(minFps, curFps - 4)
                } else if (curWidth > minWidth && curHeight > minHeight) {
                    curWidth = Math.max(minWidth, Math.floor(curWidth * 0.75))
                    curHeight = Math.max(minHeight, Math.floor(curHeight * 0.75))
                } else {
                    break
                }
            }

            throw new Error('不能压缩gif到1MB以下')
        } finally {
            await safeUnlink(tmpOutput)
        }
    }
}
