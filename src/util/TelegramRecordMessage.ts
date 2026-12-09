import sharp from 'sharp'
import {axiosInstance} from 'wx2tg-puppet/dist/utils/axiosInstance'
import type {ChatHistoryAttachment,RecordLayout} from './handleMsg'
import {downloadRecordEmojiBuffer} from './RecordEmoji'
import {formatTelegramTimeHtml} from './TelegramTime'

const MiB = 1024 * 1024

// Automatic previews use one bounded request. Expensive chunked retries remain user-initiated.
export async function loadRecordPreview(a:ChatHistoryAttachment,account:string):Promise<Buffer|undefined> {
    if(a.type === 'emoji'){
        const {buffer} = await downloadRecordEmojiBuffer(a.payload,{timeoutMs:5000,maxBytes:5 * MiB})
        return sharp(buffer,{limitInputPixels:16000000}).timeout({seconds:3}).rotate().resize({width:512,height:512,fit:'inside',withoutEnlargement:true}).flatten({background:'white'}).jpeg({quality:85}).toBuffer()
    }
    if(!account)return
    const p = a.payload
    const {data} = await axiosInstance.post('/Tools/CdnDownloadRecordItem',{Wxid:account,DataType:2,IsThumb:0,
        CdnDataKey:p.rawFileAesKey || p.fileAesKey,CdnDataUrl:p.fileNo,DataId:p.dataId || a.id,DataSize:p.dataLen,FullMd5:p.fullMd5 || '',Diagnostic:false},
    {timeout:5000,maxContentLength:8 * MiB,maxRedirects:0,signal:AbortSignal.timeout(5500)})
    if(data?.Success !== true || data.Code !== 0)return
    const value = data.Data?.Image?.Image ?? data.Data?.Image ?? data.Data
    if(typeof value !== 'string')return
    const bytes = Buffer.from(value.replace(/^data:image\/[\w.+-]+;base64,/,''),'base64')
    if(!bytes.length || bytes.length > 5 * MiB)return
    return sharp(bytes,{limitInputPixels:16000000}).timeout({seconds:3}).rotate().resize({width:1280,height:1280,fit:'inside',withoutEnlargement:true}).flatten({background:'white'}).jpeg({quality:82}).toBuffer()
}

const COLLAPSE_ROW_THRESHOLD = 12
const COLLAPSE_CHAR_THRESHOLD = 1500
const MAX_HR_BLOCKS = 420

function renderLegacyRecord(layout: RecordLayout, ids: Set<string>): string {
    const para = (s: string) => `<p>${s.replace(/\n/g, '<br>')}</p>`
    return [para(layout.header), ...layout.rows.map(r => para(r.html) + (r.imageId && ids.has(r.imageId) ? `<img src="tg://photo?id=img_${r.imageId}"/>` : ''))].join('\n')
}

function renderStructuredRecord(layout: RecordLayout, ids: Set<string>): string {
    const blocks: string[] = []
    const title = layout.title || layout.header
    if (title) blocks.push(`<h4>${title.replace(/\n/g, '<br>')}</h4>`)
    const singleDayRow = !layout.multiDays ? layout.rows.find(r => r.day) : undefined
    const singleDayHtml = singleDayRow?.day
        ? (singleDayRow.unix ? formatTelegramTimeHtml(singleDayRow.unix, singleDayRow.day, 'd') : singleDayRow.day)
        : ''
    const headerMeta = [layout.meta, singleDayHtml && !(layout.meta || '').includes(singleDayRow!.day!) ? singleDayHtml : '']
        .filter(Boolean).join(' · ')
    if (headerMeta) blocks.push(`<footer>${headerMeta}</footer>`)
    blocks.push('<hr/>')

    const bodyBlocks: string[] = []
    let currentDay = ''
    let justInsertedDay = false
    let pendingLines: string[] = []
    let pendingPhotos: string[] = []

    const flushLines = () => {
        if (pendingLines.length) {
            bodyBlocks.push(`<p>${pendingLines.join('<br>')}</p>`)
            pendingLines = []
        }
    }
    const flushPhotos = () => {
        if (pendingPhotos.length === 1) {
            bodyBlocks.push(`<img src="tg://photo?id=img_${pendingPhotos[0]}"/>`)
        } else if (pendingPhotos.length > 1) {
            bodyBlocks.push(`<tg-collage>${pendingPhotos.map(id => `<img src="tg://photo?id=img_${id}"/>`).join('')}</tg-collage>`)
        }
        pendingPhotos = []
    }
    const pushDivider = () => {
        if (bodyBlocks.length > 0 && bodyBlocks.length < MAX_HR_BLOCKS && bodyBlocks[bodyBlocks.length - 1] !== '<hr/>') {
            bodyBlocks.push('<hr/>')
        }
    }

    for (const row of layout.rows) {
        const embeddedImage = Boolean(row.imageId && ids.has(row.imageId))
        const dayHtml = row.day ? (row.unix ? formatTelegramTimeHtml(row.unix, row.day, 'd') : row.day) : ''
        const timePill = row.time ? (row.unix ? formatTelegramTimeHtml(row.unix, row.time, 't') : `<code>${row.time}</code>`) : ''
        if (layout.multiDays && row.day && row.day !== currentDay) {
            flushLines()
            flushPhotos()
            pushDivider()
            currentDay = row.day
            bodyBlocks.push(`<footer>${dayHtml}</footer>`)
            justInsertedDay = true
        } else if (row.turnBreak) {
            flushLines()
            flushPhotos()
            if (!justInsertedDay) pushDivider()
        } else if (row.showTime && row.time) {
            // Same speaker, minute advanced: start a clean sub-paragraph without <hr/>.
            flushLines()
            flushPhotos()
        }

        if (row.turnBreak && row.speakerHtml) {
            pendingLines.push(timePill ? `${row.speakerHtml}  ${timePill}` : row.speakerHtml)
        } else if (!row.turnBreak && row.showTime && timePill && !row.customFormatted) {
            pendingLines.push(timePill)
        } else if (row.turnBreak && !row.speakerHtml && timePill && !row.customFormatted) {
            pendingLines.push(timePill)
        }

        justInsertedDay = false

        if (embeddedImage && row.isImageOnly && !row.customFormatted) {
            flushLines()
            pendingPhotos.push(row.imageId!)
            continue
        }

        flushPhotos()
        const rawBody = (row.bodyHtml ?? row.html).replace(/<\/?blockquote\b[^>]*>/gi, '').replace(/\n/g, '<br>')
        if (row.customFormatted) {
            pendingLines.push(timePill ? `${rawBody}  ${timePill}` : rawBody)
        } else {
            pendingLines.push(rawBody)
        }

        if (embeddedImage) {
            flushLines()
            pendingPhotos.push(row.imageId!)
        }
    }
    flushLines()
    flushPhotos()

    const totalChars = layout.rows.reduce((sum, r) => sum + (r.bodyHtml ?? r.html).length, 0)
    if (layout.rows.length > COLLAPSE_ROW_THRESHOLD || totalChars > COLLAPSE_CHAR_THRESHOLD) {
        blocks.push(`<details><summary>展开全部 ${layout.rows.length} 条消息</summary>\n${bodyBlocks.join('\n')}\n</details>`)
    } else {
        blocks.push(...bodyBlocks)
    }
    return blocks.join('\n')
}

export async function prepareRecordMessage(layout:RecordLayout,attachments:ChatHistoryAttachment[],load:(a:ChatHistoryAttachment)=>Promise<Buffer|undefined>,wrap:(html:string)=>string){
    if(!layout?.rows.length || layout.rows.length > 150)return
    const structured = layout.rows.some(r => r.bodyHtml !== undefined)
    const render = (ids:Set<string>)=>wrap(structured ? renderStructuredRecord(layout, ids) : renderLegacyRecord(layout, ids))
    const inline = new Set<string>()
    if(render(inline).length > 30000)return
    const rowImageIds = new Set(layout.rows.map(r=>r.imageId).filter(Boolean))
    const candidates = attachments.filter(a=>{
        if((a.type !== 'image' && a.type !== 'emoji') || !/^\d+$/.test(a.id) || !rowImageIds.has(a.id))return false
        const size = Number(a.payload?.dataLen)
        return !size || (Number.isSafeInteger(size) && size >= 1 && size <= 5 * MiB)
    }).slice(0,12)
    // Load previews with bounded concurrency so slow CDN replies do not stall the lane sequentially.
    const loaded = new Map<string,Buffer>()
    let cursor = 0
    const worker = async()=>{
        while(cursor < candidates.length && loaded.size < 6){
            const candidate = candidates[cursor++]
            const image = await load(candidate).catch(()=>undefined)
            if(image?.length && image.length <= 3 * MiB)loaded.set(candidate.id,image)
        }
    }
    await Promise.all(Array.from({length:Math.min(3,candidates.length)},worker))
    const files:Record<string,{source:Buffer;filename:string}> = {},media = []
    let budget = 12 * MiB
    for(const a of candidates){
        if(media.length >= 6)break
        const image = loaded.get(a.id)
        if(!image || image.length > budget)continue
        budget -= image.length
        const id = `img_${a.id}`
        files[id] = {source:image,filename:`${id}.jpg`}
        media.push({id,media:{type:'photo',media:`attach://${id}`}})
        inline.add(a.id)
    }
    const html = render(inline)
    if(html.length > 32000)return
    const payloadFor = (html:string)=>{
        const rich = {html,...(media.length ? {media} : {}),skip_entity_detection:true}
        return {...files,rich_message:media.length ? JSON.stringify(rich) : rich}
    }
    const plain = html.replace(/<tg-button type="disabled" style="primary">([^<>]*)<\/tg-button>/g,'<strong>$1</strong>')
        .replace(/<strong style="color:#[0-9a-f]{6}">/g,'<strong>') // Already queued dev.3–6 records.
        .replace(/<tg-time\b[^>]*>([^<>]*)<\/tg-time>/g,'$1')
    return {payload:payloadFor(html),unstyled:plain !== html ? payloadFor(plain) : undefined,
        remaining:attachments.filter(a=>!inline.has(a.id)),multipart:media.length > 0}
}