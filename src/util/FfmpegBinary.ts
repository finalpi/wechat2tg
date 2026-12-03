export function ffmpegBinary(): string {
    return (typeof process !== 'undefined' && process.env?.FFMPEG_PATH) || 'ffmpeg'
}

export function ffprobeBinary(): string {
    return (typeof process !== 'undefined' && process.env?.FFPROBE_PATH) || 'ffprobe'
}
