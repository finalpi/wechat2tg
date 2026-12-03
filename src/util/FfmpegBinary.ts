import {execFile} from 'node:child_process'

export function ffmpegBinary(): string {
    return (typeof process !== 'undefined' && process.env?.FFMPEG_PATH) || 'ffmpeg'
}

export function parseFfmpegDuration(stderr: string): number | undefined {
    const match = /Duration:\s*(\d+):(\d+):(\d+(?:\.\d+)?)/.exec(stderr)
    if (!match) return undefined
    const seconds = Number(match[1]) * 3600 + Number(match[2]) * 60 + Number(match[3])
    return Number.isFinite(seconds) ? seconds : undefined
}

export function probeMediaDuration(filePath: string, timeoutMs = 15000): Promise<number> {
    return new Promise((resolve, reject) => {
        execFile(ffmpegBinary(), ['-hide_banner', '-i', filePath], {timeout: timeoutMs, maxBuffer: 1024 * 1024}, (err, _stdout, stderr) => {
            const duration = parseFfmpegDuration(String(stderr || ''))
            if (duration !== undefined) {
                resolve(duration)
                return
            }
            reject(err || new Error('Unable to parse media duration from ffmpeg output'))
        })
    })
}
