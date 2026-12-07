import axios from 'axios'
import {createHash, randomBytes} from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import {Readable,Transform,Writable} from 'node:stream'
import {pipeline} from 'node:stream/promises'
import {parser} from 'stream-json'
import {XMLParser} from 'fast-xml-parser'
import type {Message} from 'wx2tg-puppet'
import {tryDownloadWechatTpMedia, type TpMediaKind} from './WechatTpMedia'

const FAST_CDN_FILE_THRESHOLD = 5 * 1024 * 1024
const LARGE_FILE = 80 * 1024 * 1024
const LEGACY_FRAME_BYTES = 256 * 1024 * 1024
const MAX_WECHAT_FILE_BYTES = 2 * 1024 * 1024 * 1024
const DEFAULT_STREAM_TO_DISK_BYTES = 20 * 1024 * 1024
const xmlParser = new XMLParser({parseTagValue:false})

interface FileMeta {size:number;md5?:string;onProgress?:(downloaded:number,total:number)=>void}

export interface WechatMediaDownloadOptions {
    streamToDir?: string
    streamThresholdBytes?: number
}

export interface WechatDownloadedFileBox {
    name: string
    filePath?: string
    size?: number
    toBuffer: () => Promise<Buffer>
    cleanup?: () => Promise<void>
}

async function runJsonFileDecoder(
    source:Readable,
    {size,md5,onProgress}:FileMeta,
    sink:(bytes:Buffer)=>Promise<void>|void
):Promise<void> {
    if(!Number.isSafeInteger(size) || size < 1 || size > MAX_WECHAT_FILE_BYTES)throw new Error('微信文件大小无效')
    let wire = 0,depth = 0,key = '',inData = false,reading = false,success = false,code = '',offset = 0,carry = '',padded = false,started = false
    const digest = md5 ? createHash('md5') : undefined
    const invalid = ()=>new Error('微信文件响应不完整或格式不正确')
    const maxWire = Math.ceil(size / 3) * 4 + 128 * 1024
    await pipeline(source,new Transform({transform(chunk,_enc,cb){
        wire += chunk.length
        if(wire > maxWire)return cb(invalid())
        cb(null,chunk)
    }}),parser({packKeys:true,streamKeys:false,packStrings:false,packNumbers:true,streamNumbers:false}),new Writable({objectMode:true,async write(token,_enc,cb){
        try {
            switch(token.name){
                case 'keyValue':key = token.value;break
                case 'startObject':case 'startArray':
                    if(depth === 1)inData = key === 'Data' && token.name === 'startObject'
                    depth++;key = '';break
                case 'endObject':case 'endArray':depth--;if(depth < 2)inData = false;break
                case 'numberValue':if(depth === 1 && key === 'Code')code = token.value;break
                case 'trueValue':case 'falseValue':if(depth === 1 && key === 'Success')success = token.name === 'trueValue';break
                case 'startString':
                    reading = inData && depth === 2 && ['Image','FileData','fileData'].includes(key)
                    if(reading){if(started)throw invalid();started = true}
                    break
                case 'stringChunk':
                    if(reading){
                        const data = carry + token.value,n = data.length - data.length % 4,part = data.slice(0,n)
                        if(padded || !/^[A-Za-z0-9+/]*={0,2}$/.test(data))throw invalid()
                        if(part){
                            padded = part.endsWith('=')
                            const bytes = Buffer.from(part,'base64')
                            if(offset + bytes.length > size)throw invalid()
                            await sink(bytes)
                            digest?.update(bytes)
                            offset += bytes.length
                            onProgress?.(offset,size)
                        }
                        carry = data.slice(n)
                    }
                    break
                case 'endString':if(reading && (carry || offset !== size))throw invalid();reading = false;break
            }
            cb()
        } catch(error){cb(error as Error)}
    }}))
    if(!success || code !== '0' || !started || offset !== size)throw new Error('微信文件下载失败：服务端未返回完整文件')
    if(digest && md5 && digest.digest('hex') !== md5.toLowerCase())throw new Error('微信文件 MD5 校验失败')
}

/** Decode only Data.Image / Data.FileData, not diagnostics, thumbnails or keys.
 * Stream the JSON string rather than materializing hundreds of MB of base64. */
export async function decodeFileResponse(source:Readable,meta:FileMeta):Promise<Buffer> {
    if(!Number.isSafeInteger(meta.size) || meta.size < 1 || meta.size > MAX_WECHAT_FILE_BYTES)throw new Error('微信文件大小无效')
    const output = Buffer.allocUnsafe(meta.size)
    let offset = 0
    await runJsonFileDecoder(source,meta,bytes=>{
        bytes.copy(output,offset)
        offset += bytes.length
    })
    return output
}

export async function decodeFileResponseToFile(source:Readable,meta:FileMeta,destPath:string):Promise<number> {
    if(!Number.isSafeInteger(meta.size) || meta.size < 1 || meta.size > MAX_WECHAT_FILE_BYTES){
        source.destroy();throw new Error('微信文件大小无效')
    }
    await fs.promises.mkdir(path.dirname(destPath),{recursive:true})
    const tempPath = `${destPath}.${process.pid}.${Date.now()}.tmp`
    const fh = await fs.promises.open(tempPath,'w')
    let closed = false
    let offset = 0
    try {
        await runJsonFileDecoder(source,meta,async bytes=>{
            let written = 0
            while(written < bytes.length){
                const res = await fh.write(bytes,written,bytes.length - written,offset + written)
                if(!res.bytesWritten)throw new Error('微信文件磁盘写入失败')
                written += res.bytesWritten
            }
            offset += bytes.length
        })
        await fh.close()
        closed = true
        await fs.promises.rename(tempPath,destPath)
        return offset
    } catch(error){
        if(!closed)await fh.close().catch(()=>undefined)
        await fs.promises.unlink(tempPath).catch(()=>undefined)
        throw error
    }
}

/** Preserve the original numeric JSON token for Go's int64 field. The bound
 * conversation is the talker (not the sender of an outgoing/group message). */
export function fileMessageRequest(account:string,talker:string,id:unknown,xml:string,localId?:string) {
    if(!account || !talker || !xml || (typeof id !== 'string' && !(typeof id === 'number' && Number.isSafeInteger(id))))throw new Error('缺少微信文件定位信息')
    const decimal = String(id)
    if(!/^[1-9]\d{0,18}$/.test(decimal) || BigInt(decimal) > 9223372036854775807n)throw new Error('微信文件消息 ID 无效')
    const local = Number(localId)
    const MsgID = Number.isInteger(local) && local > 0 && local <= 0x7fffffff ? local : undefined
    return `{"NewMsgID":${decimal},${JSON.stringify({Wxid:account,Talker:talker,MsgID,MsgType:49,Xml:xml}).slice(1)}`
}

// The SDK retains the raw sender-prefixed XML on incoming room messages.
// Only remove the specific WeChat room envelope, not arbitrary leading text.
export function wechatFileXml(msg:Message) {
    return String(msg._xml || (typeof msg.text === 'function' ? msg.text() : '') || '').replace(/^[^<>\s:]+:\r?\n(?=\s*<)/,'')
}

export function storedFileTalker(account:string,conversation:string,sender:string,to:string) {
    if(conversation && conversation !== 'app')return conversation
    if(to?.endsWith('@chatroom'))return to
    return [sender,to].find(value=>value && value !== account) || ''
}

// One pre-sized buffer for the existing upload/outbox interface. Never accept
// unknown-length, truncated, oversized or corrupt bytes as a complete file.
export async function readBinaryFile(source:Readable,size:number,md5:string,onProgress?:(downloaded:number,total:number)=>void):Promise<Buffer> {
    if(!Number.isSafeInteger(size) || size < 1 || size > MAX_WECHAT_FILE_BYTES || !/^[a-f0-9]{32}$/i.test(md5)){
        source.destroy();throw new Error('微信文件大小或 MD5 无效')
    }
    const output = Buffer.allocUnsafe(size),digest = createHash('md5')
    let offset = 0
    for await(const chunk of source){
        if(!Buffer.isBuffer(chunk) || offset + chunk.length > size)throw new Error('微信文件长度不符')
        chunk.copy(output,offset);digest.update(chunk);offset += chunk.length
        onProgress?.(offset,size)
    }
    if(offset !== size)throw new Error('微信文件长度不符')
    if(digest.digest('hex') !== md5.toLowerCase())throw new Error('微信文件 MD5 校验失败')
    return output
}

/** Stream a binary attachment straight to disk while validating exact length and MD5 at constant memory. */
export async function readBinaryFileToFile(
    source:Readable,
    size:number,
    md5:string,
    destPath:string,
    onProgress?:(downloaded:number,total:number)=>void
):Promise<number> {
    if(!Number.isSafeInteger(size) || size < 1 || size > MAX_WECHAT_FILE_BYTES || !/^[a-f0-9]{32}$/i.test(md5)){
        source.destroy();throw new Error('微信文件大小或 MD5 无效')
    }
    await fs.promises.mkdir(path.dirname(destPath),{recursive:true})
    const tempPath = `${destPath}.${process.pid}.${Date.now()}.tmp`
    const fh = await fs.promises.open(tempPath,'w')
    const digest = createHash('md5')
    let closed = false
    let offset = 0
    try {
        for await(const chunk of source){
            if(!Buffer.isBuffer(chunk) || offset + chunk.length > size)throw new Error('微信文件长度不符')
            let written = 0
            while(written < chunk.length){
                const res = await fh.write(chunk,written,chunk.length - written,offset + written)
                if(!res.bytesWritten)throw new Error('微信文件磁盘写入失败')
                written += res.bytesWritten
            }
            digest.update(chunk)
            offset += chunk.length
            onProgress?.(offset,size)
        }
        if(offset !== size)throw new Error('微信文件长度不符')
        if(digest.digest('hex') !== md5.toLowerCase())throw new Error('微信文件 MD5 校验失败')
        await fh.close()
        closed = true
        await fs.promises.rename(tempPath,destPath)
        return offset
    } catch(error){
        source.destroy()
        if(!closed)await fh.close().catch(()=>undefined)
        await fs.promises.unlink(tempPath).catch(()=>undefined)
        throw error
    }
}

export interface StreamCdnRecordItemResult {
    buffer?: Buffer
    filePath?: string
    size: number
    cleanup?: () => Promise<void>
}

export async function streamCdnRecordItem(
    baseURL: string,
    body: Record<string, unknown>,
    meta: {
        size: number
        md5?: string
        preferBinary?: boolean
        onProgress?: (downloaded: number, total: number) => void
        streamToDir?: string
        streamThresholdBytes?: number
    },
): Promise<StreamCdnRecordItemResult> {
    if (!baseURL) throw new Error('微信服务端未配置')
    const size = Number(meta.size)
    if (!Number.isSafeInteger(size) || size < 1 || size > MAX_WECHAT_FILE_BYTES) {
        throw new Error('微信文件大小无效')
    }
    const md5 = typeof meta.md5 === 'string' && /^[0-9a-f]{32}$/i.test(meta.md5.trim()) ? meta.md5.trim() : undefined
    const binary = Boolean(md5 && meta.preferBinary !== false)
    const streamThreshold = meta.streamThresholdBytes ?? DEFAULT_STREAM_TO_DISK_BYTES
    const useDiskStream = Boolean(meta.streamToDir && size > streamThreshold)
    let filePath: string | undefined
    try {
        const response = await axios.post<Readable>(baseURL.replace(/\/+$/, '') + '/Tools/CdnDownloadRecordItem', body, {
            headers: {'Content-Type': 'application/json', Accept: binary ? 'application/octet-stream' : 'application/json'},
            timeout: 180000,
            signal: AbortSignal.timeout(600000),
            maxRedirects: 0,
            responseType: 'stream',
        })
        const contentType = String(response.headers['content-type'] || '').split(';')[0].trim().toLowerCase()
        const isOctetStream = binary && contentType === 'application/octet-stream'
        if (isOctetStream && (response.status !== 200 || Number(response.headers['content-length']) !== size)) {
            response.data.destroy()
            throw new Error('微信文件长度不符')
        }
        if (useDiskStream && meta.streamToDir) {
            filePath = path.join(meta.streamToDir, `wx-rec-${process.pid}-${Date.now()}-${randomBytes(6).toString('hex')}.bin`)
            if (isOctetStream && md5) {
                await readBinaryFileToFile(response.data, size, md5, filePath, meta.onProgress)
            } else {
                await decodeFileResponseToFile(response.data, {size, md5, onProgress: meta.onProgress}, filePath)
            }
            const savedPath = filePath
            return {
                filePath: savedPath,
                size,
                cleanup: async () => { await fs.promises.unlink(savedPath).catch(() => undefined) },
            }
        }
        if (isOctetStream && md5) {
            const buffer = await readBinaryFile(response.data, size, md5, meta.onProgress)
            return {buffer, size: buffer.length}
        }
        const buffer = await decodeFileResponse(response.data, {size, md5, onProgress: meta.onProgress})
        return {buffer, size: buffer.length}
    } catch (error) {
        if (filePath) await fs.promises.unlink(filePath).catch(() => undefined)
        if (axios.isAxiosError(error)) {
            error.response?.data?.destroy?.()
            if (binary && error.response?.status === 503) {
                throw new Error('微信文件下载通道忙，请稍后重试')
            }
        }
        if (error instanceof Error && error.message.startsWith('微信文件')) {
            throw new Error(error.message)
        }
        throw new Error('微信聊天记录附件下载失败或数据不完整')
    }
}

export async function downloadWechatMedia(
    msg:Message,
    account:string,
    talker:string,
    baseURL:string,
    onProgress?:(downloaded:number,total:number)=>void,
    options?:WechatMediaDownloadOptions
):Promise<WechatDownloadedFileBox> {
    const xml = wechatFileXml(msg)
    const msgType = String(msg.type() || '').toLowerCase()
    const tpKind: TpMediaKind | undefined = msgType === 'file' ? 'file' : msgType === 'image' ? 'image' : msgType === 'video' ? 'video' : msgType === 'emoji' ? 'emoji' : undefined
    if(tpKind){
        const tpMedia = await tryDownloadWechatTpMedia(xml,tpKind,undefined,onProgress,options)
        if(tpMedia)return tpMedia
    }
    if(msg.type() !== 'file')return msg.toFileBox()
    const app = xmlParser.parse(xml)?.msg?.appmsg
    const size = Number(app?.appattach?.totallen)
    const rawHash = String(app?.md5 || app?.appattach?.filemd5 || '').trim()
    const hasValidMd5 = /^[0-9a-f]{32}$/i.test(rawHash)
    const hasDirectCdnMeta = Boolean(String(app?.appattach?.cdnattachurl || '').trim() && String(app?.appattach?.aeskey || '').trim() && hasValidMd5)
    const useDirectDownload = size > LARGE_FILE || (size > FAST_CDN_FILE_THRESHOLD && hasDirectCdnMeta)
    if(!useDirectDownload)return msg.toFileBox()
    if(!Number.isSafeInteger(size) || size > MAX_WECHAT_FILE_BYTES)throw new Error('微信文件大小无效')
    const binary = hasValidMd5 && (size > LEGACY_FRAME_BYTES - 64 * 1024 || hasDirectCdnMeta)
    const body = fileMessageRequest(account,talker,msg.newMsgId,xml,msg._msgId)
    if(!baseURL)throw new Error('微信服务端未配置')

    const streamThreshold = options?.streamThresholdBytes ?? DEFAULT_STREAM_TO_DISK_BYTES
    const useDiskStream = Boolean(options?.streamToDir && size > streamThreshold)
    let buffer:Buffer|undefined
    let filePath:string|undefined
    try {
        const response = await axios.post<Readable>(baseURL.replace(/\/+$/,'') + '/Tools/DownloadFileMessage',body,{
            headers:{'Content-Type':'application/json',Accept:binary ? 'application/octet-stream' : 'application/json'},timeout:180000,signal:AbortSignal.timeout(600000),maxRedirects:0,responseType:'stream',
        })
        if(useDiskStream && options?.streamToDir){
            filePath = path.join(options.streamToDir,`wx-${process.pid}-${Date.now()}-${randomBytes(6).toString('hex')}.bin`)
            if(binary && response.headers['content-type']?.split(';')[0] === 'application/octet-stream'){
                if(response.status !== 200 || Number(response.headers['content-length']) !== size){
                    response.data.destroy();throw new Error('微信文件长度不符')
                }
                await readBinaryFileToFile(response.data,size,rawHash,filePath,onProgress)
            }else{
                await decodeFileResponseToFile(response.data,{size,md5:hasValidMd5 ? rawHash : undefined,onProgress},filePath)
            }
        }else if(binary && response.headers['content-type']?.split(';')[0] === 'application/octet-stream'){
            if(response.status !== 200 || Number(response.headers['content-length']) !== size){
                response.data.destroy();throw new Error('微信文件长度不符')
            }
            buffer = await readBinaryFile(response.data,size,rawHash,onProgress)
        }else{
            // Some servers ignore Accept and return valid JSON/base64 even for large files.
            buffer = await decodeFileResponse(response.data,{size,md5:hasValidMd5 ? rawHash : undefined,onProgress})
        }
    } catch(error){
        if(filePath)await fs.promises.unlink(filePath).catch(()=>undefined)
        // Axios errors may contain the entire XML and CDN credentials.
        if(axios.isAxiosError(error)){
            error.response?.data?.destroy?.()
            if(binary && error.response?.status === 503)throw new Error('微信文件下载通道忙，请稍后重试')
        }
        if(error instanceof Error && error.message.startsWith('微信文件'))throw new Error(error.message)
        throw new Error('微信大文件下载失败或数据不完整，请检查文件是否已过期后重试')
    }
    const name = String(app.title || 'attachment.bin')
    if(filePath){
        const savedPath = filePath
        return {
            name,
            filePath:savedPath,
            size,
            toBuffer:async()=>fs.promises.readFile(savedPath),
            cleanup:async()=>{await fs.promises.unlink(savedPath).catch(()=>undefined)},
        }
    }
    return {name,size:buffer!.length,toBuffer:async()=>buffer!}
}
