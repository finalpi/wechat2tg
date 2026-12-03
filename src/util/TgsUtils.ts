import {execFile} from 'node:child_process'
import * as fs from 'node:fs'
import WxLimitConstants from '../constant/WxLimitConstant'

const TGS_TIMEOUT_MS = 30_000
const TGS_MAX_BUFFER = 1024 * 1024
const TGS_MAX_LOOPS = 8

function runLottieScript(args: string[]): Promise<void> {
    return new Promise((resolve, reject) => {
        execFile('bash', args, {timeout: TGS_TIMEOUT_MS, maxBuffer: TGS_MAX_BUFFER}, (error) => {
            if (error) reject(new Error('转换失败'))
            else resolve()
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
        const baseArgs = ['/usr/bin/lottie_to_gif.sh', '--output', outputFile]
        if (lottieConfig?.height) {
            baseArgs.push('--height', lottieConfig.height.toString())
        }
        if (lottieConfig?.width) {
            baseArgs.push('--width', lottieConfig.width.toString())
        }
        baseArgs.push(inputFile)

        await runLottieScript(baseArgs)
        const initialStat = await fs.promises.stat(outputFile)
        if (initialStat.size <= WxLimitConstants.MAX_GIF_SIZE) {
            return outputFile
        }

        // 第二次压缩，quality 用经验公式拟合到 1MB，优先不降分辨率
        const b = 0.85
        const S0 = initialStat.size
        const Q0 = 90
        const targetSize = WxLimitConstants.MAX_GIF_SIZE
        let Q1 = Math.floor(Q0 * Math.pow(targetSize / S0, 1 / b))
        if (Q1 < 1) Q1 = 1
        if (Q1 > 99) Q1 = 99

        const secondArgs = [...baseArgs, '--fps', '30', '--quality', Q1.toString()]
        try {
            await runLottieScript(secondArgs)
        } catch (error) {
            await safeUnlink(outputFile)
            throw error
        }

        const secondStat = await fs.promises.stat(outputFile)
        if (secondStat.size <= WxLimitConstants.MAX_GIF_SIZE) {
            return outputFile
        }

        const minQuality = 10
        const minFps = 8
        const minWidth = 32
        const minHeight = 32
        let curQuality = Q1
        let curFps = 24
        let curWidth = lottieConfig?.width || 128
        let curHeight = lottieConfig?.height || 128

        for (let attempt = 0; attempt < TGS_MAX_LOOPS; attempt++) {
            await safeUnlink(outputFile)
            const loopArgs = [
                '/usr/bin/lottie_to_gif.sh',
                '--output', outputFile,
                '--quality', curQuality.toString(),
                '--fps', curFps.toString(),
                '--width', curWidth.toString(),
                '--height', curHeight.toString(),
                inputFile,
            ]
            try {
                await runLottieScript(loopArgs)
                const stat = await fs.promises.stat(outputFile)
                if (stat.size <= WxLimitConstants.MAX_GIF_SIZE) {
                    return outputFile
                }
            } catch (error) {
                await safeUnlink(outputFile)
                throw error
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

        await safeUnlink(outputFile)
        throw new Error('不能压缩gif到1MB以下')
    }
}