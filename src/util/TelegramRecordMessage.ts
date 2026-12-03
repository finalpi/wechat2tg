import sharp from 'sharp'
import {axiosInstance} from 'wx2tg-puppet/dist/utils/axiosInstance'
import type {ChatHistoryAttachment,RecordLayout} from './handleMsg'

const MiB = 1024 * 1024

// Automatic previews use one bounded request. Expensive chunked retries remain user-initiated.
export async function loadRecordPreview(a:ChatHistoryAttachment,account:string):Promise<Buffer|undefined> {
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

export async function prepareRecordMessage(layout:RecordLayout,attachments:ChatHistoryAttachment[],load:(a:ChatHistoryAttachment)=>Promise<Buffer|undefined>,wrap:(html:string)=>string){
    if(!layout?.rows.length || layout.rows.length > 150)return
    const para = (s:string)=>`<p>${s.replace(/\n/g,'<br>')}</p>`
    const render = (ids:Set<string>)=>wrap([para(layout.header),...layout.rows.map(r=>para(r.html) + (ids.has(r.imageId) ? `<img src="tg://photo?id=img_${r.imageId}"/>` : ''))].join('\n'))
    const inline = new Set<string>()
    if(render(inline).length > 30000)return
    const rowImageIds = new Set(layout.rows.map(r=>r.imageId).filter(Boolean))
    const candidates = attachments.filter(a=>{
        if(a.type !== 'image' || !/^\d+$/.test(a.id) || !rowImageIds.has(a.id))return false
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
    return {payload:payloadFor(html),unstyled:plain !== html ? payloadFor(plain) : undefined,
        remaining:attachments.filter(a=>!inline.has(a.id)),multipart:media.length > 0}
}