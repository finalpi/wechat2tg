import fs from 'node:fs'
import path from 'node:path'
import {randomUUID, createHash} from 'node:crypto'
import {execFile} from 'node:child_process'
import sharp from 'sharp'
import {FileBox} from 'file-box'
import {Emoji, Voice, WeVideo} from 'wx2tg-puppet'
import {WebMessageStore} from './message-store'
import {mp4Duration} from '../util/Mp4Duration'
import {fitWechatVideo, WECHAT_VIDEO_SEND_LIMIT} from '../util/WechatVideo'

export const MAX_MEDIA_BYTES = 50 * 1024 * 1024
export const MAX_DOWNLOAD_BYTES = 256 * 1024 * 1024
export type MediaKind = 'image' | 'emoji' | 'video' | 'audio' | 'voice' | 'file'
export interface MediaFile {id: string; name: string; kind: MediaKind; mime: string; size: number; digest: string; path?: string}
const error = (code: string, status = 400) => Object.assign(new Error(code), {code, status})
// eslint-disable-next-line no-control-regex -- Strip control bytes from untrusted attachment names.
export const safeFileName = (name: string) => path.basename(name.replace(/\\/g, '/')).replace(/[<>:&'"\x00-\x1f]/g, '_').slice(0, 180) || 'attachment.bin'
const classify = (name: string, head: Buffer): {kind: MediaKind; mime: string} => {
    if (head.subarray(0, 8).equals(Buffer.from([137,80,78,71,13,10,26,10]))) return {kind:'image',mime:'image/png'}
    if (head[0] === 255 && head[1] === 216 && head[2] === 255) return {kind:'image',mime:'image/jpeg'}
    if (head.subarray(0, 4).toString() === 'GIF8') return {kind:'emoji',mime:'image/gif'}
    if (head.subarray(0, 4).toString() === 'RIFF' && head.subarray(8, 12).toString() === 'WEBP') return {kind:'image',mime:'image/webp'}
    if (head.subarray(4, 8).toString() === 'ftyp') return /\.m4a$/i.test(name) ? {kind:'audio',mime:'audio/mp4'} : {kind:'video',mime:'video/mp4'}
    if (/\.(mp3|wav|ogg|m4a|aac|flac)$/i.test(name)) return {kind:'audio',mime:/\.ogg$/i.test(name) ? 'audio/ogg' : /\.wav$/i.test(name) ? 'audio/wav' : 'audio/mpeg'}
    return {kind:'file',mime:'application/octet-stream'}
}
const ffmpeg = (args: string[]) => new Promise<void>((resolve,reject)=>execFile((typeof process !== 'undefined' && process.env?.FFMPEG_PATH) || 'ffmpeg', ['-hide_banner','-loglevel','error','-y',...args], {timeout:90000,maxBuffer:1024 * 1024}, error=>error ? reject(Object.assign(new Error('mediaConversionFailed'),{code:'mediaConversionFailed',status:400})) : resolve()))

export class WebMediaStore {
    private thumbnails = new Map<string,Promise<string>>()
    constructor(private store: WebMessageStore, private directory = 'storage/webui-media') {fs.mkdirSync(directory,{recursive:true})}
    async save(name: string, preference: string, stream: AsyncIterable<Uint8Array>, source: 'upload' | 'download' | 'wechat-file' = 'upload'): Promise<MediaFile> {
        if (!['auto','voice'].includes(preference)) throw error('invalidMediaType')
        name = safeFileName(name)
        const id = randomUUID(), file = path.resolve(this.directory,id), hash = createHash('sha256')
        const handle = await fs.promises.open(file,'wx',0o600)
        const limit = source === 'wechat-file' ? Infinity : source === 'download' ? MAX_DOWNLOAD_BYTES : MAX_MEDIA_BYTES
        let size = 0,head = Buffer.alloc(0)
        try {
            for await(const value of stream) {
                const chunk = Buffer.isBuffer(value) ? value : Buffer.from(value.buffer,value.byteOffset,value.byteLength);size += chunk.length
                if(size > limit) throw error(source === 'upload' ? 'mediaTooLarge' : 'downloadTooLarge',413)
                if(head.length < 32)head = Buffer.concat([head,chunk.subarray(0,32 - head.length)])
                hash.update(chunk)
                let written = 0
                while(written < chunk.length)written += (await handle.write(chunk,written,chunk.length - written)).bytesWritten
            }
            if(!size)throw error('emptyMedia')
            const detected = classify(name,head)
            if(preference === 'voice' && !/\.(mp3|wav|ogg|webm|m4a|aac|flac)$/i.test(name))throw error('invalidVoiceFormat')
            const media: MediaFile = {id,name,kind:preference === 'voice' ? 'voice' : detected.kind,mime:detected.mime,size,digest:hash.digest('hex')}
            await this.store.run('INSERT INTO media(id,name,kind,mime,size,digest) VALUES(?,?,?,?,?,?)',[id,name,media.kind,media.mime,size,media.digest])
            return media
        } catch(e) {await handle.close();await fs.promises.unlink(file).catch(()=>undefined);throw e}
        finally {await handle.close().catch(()=>undefined)}
    }
    async get(id: string): Promise<MediaFile> {
        if(!/^[a-f0-9-]{36}$/.test(id))throw error('mediaMissing',404)
        const media = (await this.store.all('SELECT * FROM media WHERE id=?',[id]))[0]
        const file = path.resolve(this.directory,id)
        if(!media || !fs.existsSync(file))throw error('mediaMissing',404)
        return {...media,path:file}
    }
    async thumbnail(id: string): Promise<string> {
        const media = await this.get(id)
        if(media.kind !== 'video')throw error('thumbnailUnavailable',404)
        const file = path.resolve(this.directory,`${id}.thumb.jpg`)
        if(fs.existsSync(file))return file
        const pending = this.thumbnails.get(id)
        if(pending)return pending
        const operation = (async()=>{
            const temporary = path.resolve(this.directory,`${id}.${randomUUID()}.thumb.jpg`)
            try {
                await ffmpeg(['-i',media.path,'-frames:v','1','-vf','scale=640:640:force_original_aspect_ratio=decrease','-q:v','4',temporary])
                await fs.promises.rename(temporary,file)
                return file
            } finally {await fs.promises.unlink(temporary).catch(()=>undefined)}
        })()
        this.thumbnails.set(id,operation)
        try {return await operation} finally {this.thumbnails.delete(id)}
    }
    async prepare(media: MediaFile) {
        const stored = await this.get(media.id)
        const file = stored.path
        const maxSourceBytes = ['voice', 'audio'].includes(media.kind) ? MAX_DOWNLOAD_BYTES : MAX_MEDIA_BYTES
        if (stored.size > maxSourceBytes) throw error('mediaTooLarge', 413)
        let buffer:Buffer = await fs.promises.readFile(file),name = media.name,duration = 0,payload: any,videoFallbackFile = false
        const temporary = path.resolve(this.directory,`${randomUUID()}.mp3`),thumbnail = path.resolve(this.directory,`${randomUUID()}.jpg`)
        const ffmpegBin = (typeof process !== 'undefined' && process.env?.FFMPEG_PATH) || 'ffmpeg'
        const probeDuration = (target:string) => new Promise<number>((resolve,reject)=>execFile(ffmpegBin,['-hide_banner','-i',target],{timeout:15000,maxBuffer:1024 * 1024},(e,_out,errOut)=>{
            const match = /Duration:\s*(\d+):(\d+):(\d+(?:\.\d+)?)/.exec(String(errOut || ''))
            if(!match)return reject(error('mediaConversionFailed',400))
            const seconds = Number(match[1]) * 3600 + Number(match[2]) * 60 + Number(match[3])
            resolve(Number.isFinite(seconds) && seconds > 0 ? seconds : 1)
        }))
        try {
            if(media.kind === 'image') {
                // Preserve original PNG/JPEG bytes so screenshots are neither down-sampled nor
                // re-encoded; only convert WebP into PNG for WeChat uploadmsgimg compatibility.
                if (stored.mime === 'image/jpeg') {
                    name = path.parse(name).name + '.jpg'
                } else if (stored.mime === 'image/png') {
                    name = path.parse(name).name + '.png'
                } else {
                    buffer = await sharp(buffer, {limitInputPixels: 40000000}).png().toBuffer()
                    name = path.parse(name).name + '.png'
                }
                payload = FileBox.fromBuffer(buffer, name)
            } else if(media.kind === 'emoji')payload = new Emoji({emojiBase64:buffer.toString('base64')})
            else if(media.kind === 'video') {
                await ffmpeg(['-i',file,'-frames:v','1','-vf','scale=320:-2',thumbnail])
                duration = mp4Duration(buffer) ?? await probeDuration(file)
                const fitted = await fitWechatVideo(buffer).catch(() => undefined)
                if(fitted?.compressed) buffer = fitted.buffer
                videoFallbackFile = fitted ? fitted.overLimit : buffer.length > WECHAT_VIDEO_SEND_LIMIT
                // WeChat rejects oversized video messages (ret=-104); fall back to a file bubble.
                payload = videoFallbackFile
                    ? FileBox.fromBuffer(buffer, name)
                    : new WeVideo({videoBase64:buffer.toString('base64'),thumbBase64:(await fs.promises.readFile(thumbnail)).toString('base64'),videoDuration:Math.ceil(duration)})
            } else if(media.kind === 'voice' || media.kind === 'audio') {
                await ffmpeg(['-i',file,'-vn','-ac','1','-ar','24000','-f','mp3',temporary])
                buffer = await fs.promises.readFile(temporary);name = path.parse(name).name + '.mp3'
                duration = await probeDuration(temporary)
                payload = media.kind === 'voice' ? new Voice({voiceBase64:buffer.toString('base64'),voiceDuration:Math.ceil(duration * 1000),type:2}) : FileBox.fromBuffer(buffer,name)
            } else payload = FileBox.fromBuffer(buffer,name)
            if(buffer.length > MAX_MEDIA_BYTES)throw error('mediaTooLarge',413)
            return {payload,buffer,name,duration,sendType:({image:'photo',emoji:'animation',video:videoFallbackFile ? 'document' : 'video',voice:'voice',audio:'audio',file:'document'} as const)[media.kind]}
        } finally {await Promise.all([temporary,thumbnail].map(f=>fs.promises.unlink(f).catch(()=>undefined)))}
    }
}