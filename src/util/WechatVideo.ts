import {spawn} from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import {ffmpegBinary, probeMediaDuration} from './FfmpegBinary'

/**
 * WeChat accepts video messages up to about 25 MB; larger videos trigger
 * aggressive compression or fail with ret=-104. Videos above this budget are
 * compressed before sending.
 */
export const WECHAT_VIDEO_SEND_LIMIT = 25 * 1024 * 1024

export interface FittedWechatVideo {
    buffer: Buffer
    compressed: boolean
    /** True when the result is still over the limit or could not be compressed; deliver it as a file. */
    overLimit: boolean
}

interface Attempt {
    label: string
    /** Maximum length of the long side, so portrait clips are not halved twice. */
    box: number
    fps: number
    crf: number
}

// Progressively smaller and cheaper encodes. The bitrate is derived from the
// duration so a long clip gets a lower bitrate instead of a fixed CRF guess;
// the first attempt keeps the original resolution.
const ATTEMPTS: Attempt[] = [
    {label: '1280', box: 1280, fps: 30, crf: 30},
    {label: '960', box: 960, fps: 25, crf: 32},
    {label: '720', box: 720, fps: 20, crf: 34},
]

const AUDIO_KBPS = 64

function encode(input: string, output: string, duration: number, limit: number, attempt: Attempt, onProgress?: (percent: number) => void): Promise<void> {
    const budgetKbps = Math.max(160, Math.floor((limit * 0.9 * 8) / Math.max(1, duration) / 1000))
    const videoKbps = Math.max(120, budgetKbps - AUDIO_KBPS)
    const args = [
        '-hide_banner', '-loglevel', 'error', '-nostats', '-y',
        '-i', input,
        '-map_metadata', '-1',
        '-vf', `scale=w='if(gt(iw,ih),min(${attempt.box},iw),-2)':h='if(gt(iw,ih),-2,min(${attempt.box},ih))',scale=trunc(iw/2)*2:trunc(ih/2)*2,fps=${attempt.fps},format=yuv420p`,
        '-c:v', 'libx264', '-preset', 'superfast', '-crf', String(attempt.crf),
        '-maxrate', `${videoKbps}k`, '-bufsize', `${videoKbps * 2}k`,
        '-pix_fmt', 'yuv420p',
        '-c:a', 'aac', '-b:a', `${AUDIO_KBPS}k`,
        '-movflags', '+faststart',
        '-progress', 'pipe:1',
        output,
    ]
    return new Promise((resolve, reject) => {
        const child = spawn(ffmpegBinary(), args, {stdio: ['ignore', 'pipe', 'pipe']})
        let stderr = '', buffer = '', finished = false, timedOut = false, lastPercent = -1
        const timer = setTimeout(() => {
            timedOut = true
            child.kill('SIGKILL')
        }, 120000)
        const report = (microseconds: number) => {
            if (!Number.isFinite(microseconds) || microseconds <= 0 || !duration) return
            const percent = Math.max(0, Math.min(100, Math.round((microseconds / 1e6 / duration) * 100)))
            if (percent === lastPercent) return
            lastPercent = percent
            onProgress?.(percent)
        }
        child.stdout.on('data', (chunk: Buffer) => {
            buffer += chunk.toString()
            let newline: number
            while ((newline = buffer.indexOf('\n')) >= 0) {
                const line = buffer.slice(0, newline).trim()
                buffer = buffer.slice(newline + 1)
                const match = /^out_time_(?:us|ms)=(\d+)$/.exec(line)
                if (match) report(Number(match[1]))
            }
        })
        child.stderr.on('data', (chunk: Buffer) => {
            stderr = (stderr + chunk.toString()).slice(-4096)
        })
        child.on('error', error => {
            if (finished) return
            finished = true
            clearTimeout(timer)
            reject(error)
        })
        child.on('close', (code, signal) => {
            if (finished) return
            finished = true
            clearTimeout(timer)
            if (timedOut) return reject(new Error('ffmpeg timed out'))
            if (code === 0) return resolve()
            reject(new Error(stderr.trim() || `ffmpeg exited with code ${code}${signal ? ` (${signal})` : ''}`))
        })
    })
}

/**
 * Shrink an MP4 that exceeds the WeChat video budget. Videos at or below the
 * limit pass through untouched. When compression fails or cannot get under the
 * limit, the original buffer is returned with overLimit=true so callers can
 * deliver the same bytes as a file instead.
 */
export async function fitWechatVideo(input: Buffer, limit = WECHAT_VIDEO_SEND_LIMIT, log?: (line: string) => void, onProgress?: (percent: number, attempt: number) => void): Promise<FittedWechatVideo> {
    if (input.length <= limit) return {buffer: input, compressed: false, overLimit: false}
    let directory = ''
    try {
        directory = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'wx-video-'))
        const source = path.join(directory, 'source.mp4')
        await fs.promises.writeFile(source, input)
        const duration = await probeMediaDuration(source).catch(() => undefined)
        if (!duration || !Number.isFinite(duration)) return {buffer: input, compressed: false, overLimit: true}
        let smallest: Buffer | undefined
        for (let attemptIndex = 0; attemptIndex < ATTEMPTS.length; attemptIndex++) {
            const attempt = ATTEMPTS[attemptIndex]
            const output = path.join(directory, `out-${attempt.box}.mp4`)
            onProgress?.(0, attemptIndex)
            try {
                await encode(source, output, duration, limit, attempt, percent => onProgress?.(percent, attemptIndex))
            } catch (error: any) {
                log?.(`视频压缩失败（${attempt.label}）: ${error?.message || error}`)
                break
            }
            const buffer = await fs.promises.readFile(output)
            log?.(`视频压缩尝试 ${attempt.label}: ${input.length} -> ${buffer.length} bytes`)
            if (!smallest || buffer.length < smallest.length) smallest = buffer
            if (buffer.length <= limit) return {buffer, compressed: true, overLimit: false}
        }
        return smallest
            ? {buffer: smallest, compressed: true, overLimit: smallest.length > limit}
            : {buffer: input, compressed: false, overLimit: true}
    } catch (error: any) {
        log?.(`视频压缩不可用: ${error?.message || error}`)
        return {buffer: input, compressed: false, overLimit: true}
    } finally {
        if (directory) await fs.promises.rm(directory, {recursive: true, force: true}).catch(() => undefined)
    }
}
