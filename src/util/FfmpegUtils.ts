import * as fs from 'node:fs'
import TgsUtils from './TgsUtils'
import WxLimitConstants from '../constant/WxLimitConstant'
import sharp from 'sharp'
import {FileBox} from 'file-box'
import {ffmpegBinary, ffprobeBinary} from './FfmpegBinary'
// eslint-disable-next-line @typescript-eslint/no-var-requires
const ffmpeg = require('fluent-ffmpeg')

export class ConverterHelper {
    constructor() {
        ffmpeg.setFfmpegPath(ffmpegBinary())
        ffmpeg.setFfprobePath(ffprobeBinary())
    }

    private async safeUnlink(filePath: string | Buffer): Promise<void> {
        if (typeof filePath === 'string') {
            await fs.promises.unlink(filePath).catch(() => undefined)
        }
    }

    async webpToGif(inputFile: string | Buffer, outputFile: string): Promise<void> {
        try {
            const info = await sharp(inputFile)
                .toFormat('gif')
                .toFile(outputFile)
            console.log('Conversion finished!', info)
        } catch (err) {
            console.error('Error during conversion:', err)
            await this.safeUnlink(outputFile)
            throw err
        } finally {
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
        const convertOnce = (resolution: number, fps: number) => new Promise<void>((resolve, reject) => {
            let settled = false
            let scale = 'scale=iw:-1:flags=lanczos'
            if (resolution < 410) {
                scale = `scale=${resolution}:-1:flags=lanczos`
            }
            const command = ffmpeg()
                .input(inputFile)
                .outputOptions('-vf', `fps=${fps},${scale}`)
                .format('gif')
            const timer = setTimeout(() => {
                if (settled) return
                settled = true
                try { command.kill('SIGKILL') } catch { /* ignore */ }
                reject(new Error('WEBM to GIF conversion timeout'))
            }, 60000)
            timer.unref?.()
            command
                .on('end', () => {
                    clearTimeout(timer)
                    if (settled) return
                    settled = true
                    resolve()
                })
                .on('error', (error: Error) => {
                    clearTimeout(timer)
                    if (settled) return
                    settled = true
                    reject(error)
                })
                .save(outputFile)
        })

        let resolution = 360 + 50
        let fps = 16 + 1
        try {
            while (true) {
                await convertOnce(resolution, fps)
                console.log('file has been converted successfully')
                const stats = await fs.promises.stat(outputFile)
                const fileSizeInBytes = stats.size
                if (fileSizeInBytes <= WxLimitConstants.MAX_GIF_SIZE) {
                    console.log(`文件大小 ${fileSizeInBytes} 满足要求`)
                    return
                }
                console.log(`文件大小 ${fileSizeInBytes} 超过 1MB，重新调整参数`)
                if (resolution > 100 && fps > 1) {
                    resolution -= 50
                    fps -= 1
                } else {
                    await this.safeUnlink(outputFile)
                    throw new Error('无法将文件压缩到 1MB 以下')
                }
            }
        } catch (error) {
            console.error('an error happened: ' + (error?.message || error))
            await this.safeUnlink(outputFile)
            throw error
        } finally {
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

    extractThumbnail(videoPath, outputImage, time = '00:00:01') {
        return new Promise((resolve, reject) => {
            let settled = false
            const command = ffmpeg(videoPath)
            const timer = setTimeout(() => {
                if (settled) return
                settled = true
                try { command.kill('SIGKILL') } catch { /* ignore */ }
                reject(new Error('Thumbnail extraction timeout'))
            }, 30000)
            timer.unref?.()
            command
                .screenshots({
                    timestamps: [time], // 指定时间点（默认1秒处）
                    filename: outputImage,
                    folder: './',
                    size: '320x?' // 限制宽度，高度自适应
                })
                .on('end', () => { clearTimeout(timer); if (!settled) { settled = true; resolve(outputImage) } })
                .on('error', (err) => { clearTimeout(timer); if (!settled) { settled = true; reject(err) } })
        })
    }

    getVideoDuration(videoPath): Promise<number> {
        return new Promise((resolve, reject) => {
            ffmpeg.ffprobe(videoPath, (err, metadata) => {
                if (err) {
                    reject(err)
                } else {
                    resolve(Math.floor(metadata?.format?.duration || 0)) // 获取时长（单位：秒）
                }
            })
        })
    }
}