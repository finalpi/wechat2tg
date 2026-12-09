import {DomUtils,parseDocument} from 'htmlparser2'
import {XMLValidator} from 'fast-xml-parser'
import {redPacketCoverURL} from './RedPacketCover'
import {botUiPrefix} from './BotUiEmoji'

export interface WechatRedPacket {title:string;coverUrl:string;openedCoverUrl:string;bubbleCoverUrl:string;xml:string;sendId:string;claimable:boolean}
export interface PayMsgRedPacket {xml:string;fromUserName:string;toUserName:string;msgSvrId:string;packet:WechatRedPacket}

/**
 * WeChat delivers some self-sent group red packets (e.g. in groups with WeCom
 * members) only as a self-to-self `<sysmsg type="paymsg"><paymsg><PayMsgType>14</PayMsgType>`
 * wrapper whose `<appmsgcontent>` holds the URL-encoded `<msg><appmsg><type>2001</type>` XML
 * and `<tousername>` holds the actual destination chatroom/contact.
 */
export function readPayMsgRedPacket(source:unknown):PayMsgRedPacket|undefined {
    if(typeof source !== 'string' || source.length > 524288)return undefined
    try {
        let xml = source
        if(source.trimStart().startsWith('{')){
            const stored = JSON.parse(source)
            xml = stored.xml || stored.Content || ''
        }
        if(typeof xml !== 'string' || xml.length > 262144 || /<!DOCTYPE|<!ENTITY/i.test(xml))return undefined
        if(!/<sysmsg\b[^>]*\btype\s*=\s*["']paymsg["']/i.test(xml))return undefined
        const root = parseDocument(xml,{xmlMode:true,decodeEntities:true})
        const child = (node:any,name:string)=>{
            const matches = node?.children?.filter((item:any)=>item.type === 'tag' && item.name === name) || []
            return matches.length === 1 ? matches[0] : undefined
        }
        const sysmsg = child(root,'sysmsg'), paymsg = child(sysmsg,'paymsg')
        if(!sysmsg || sysmsg.attribs?.type !== 'paymsg' || !paymsg)return undefined
        const text = (name:string)=>{const value = child(paymsg,name);return value ? DomUtils.textContent(value).trim() : ''}
        if(text('PayMsgType') !== '14')return undefined
        const encoded = text('appmsgcontent')
        const toUserName = text('tousername')
        const fromUserName = text('fromusername')
        const msgSvrId = text('msgsvrid')
        if(!encoded || !toUserName)return undefined
        const decoded = decodeURIComponent(encoded.replace(/\+/g,' '))
        const packet = readWechatRedPacket(decoded,true)
        if(!packet)return undefined
        return {xml:packet.xml,fromUserName,toUserName,msgSvrId,packet}
    } catch {return undefined}
}

/** Parse only message-owned data. Public callers must not expose xml/sendId or native URLs. */
export function readWechatRedPacket(source:unknown,outgoing = false):WechatRedPacket|undefined {
    if(typeof source !== 'string' || source.length > 524288)return undefined
    try {
        let xml = source
        if(source.trimStart().startsWith('{')){
            const stored = JSON.parse(source)
            xml = stored.xml || stored.Content || ''
        }
        if(typeof xml !== 'string' || xml.length > 131072 || /<!DOCTYPE|<!ENTITY/i.test(xml))return undefined
        const root = parseDocument(xml,{xmlMode:true,decodeEntities:true,withStartIndices:true,withEndIndices:true})
        const child = (node:any,name:string)=>{
            const matches = node?.children?.filter((item:any)=>item.type === 'tag' && item.name === name) || []
            return matches.length === 1 ? matches[0] : undefined
        }
        const message = child(root,'msg'), app = child(message,'appmsg'), pay = child(app,'wcpayinfo')
        const text = (node:any,name:string)=>{const value = child(node,name);return value ? DomUtils.textContent(value).trim() : ''}
        if(!pay || text(app,'type') !== '2001')return undefined
        const title = (text(pay,'receivertitle') || text(pay,'sendertitle') || '微信红包').slice(0,200)
        // These are different surfaces, not interchangeable versions of a cover.
        // recshowsourceurl is the unopened envelope; detailshowsourceurl is the
        // opened detail artwork, and *c2cshowsourceurl are narrow chat-bubble banners.
        const coverUrl = [text(pay,'recshowsourceurl'),text(pay,'iconurl'),text(app,'thumburl')]
            .map(redPacketCoverURL).find(Boolean) || ''
        const openedCoverUrl = redPacketCoverURL(text(pay,'detailshowsourceurl'))
        const bubbleCoverUrl = redPacketCoverURL(text(pay,outgoing ? 'senderc2cshowsourceurl' : 'receiverc2cshowsourceurl'))
        const sendId = text(pay,'paymsgid')
        let claimable = false
        try {
            const native = new URL(text(pay,'nativeurl'))
            claimable = /^[a-zA-Z0-9_-]{6,128}$/.test(sendId) && native.protocol === 'wxpay:'
                && native.hostname === 'c2cbizmessagehandler' && native.pathname === '/hongbao/receivehongbao'
                && !native.username && !native.password && !native.port && native.searchParams.getAll('sendid').length === 1
                && native.searchParams.get('sendid') === sendId
        } catch { /* A displayable packet need not be safely claimable. */ }
        // Group payloads may have a sender prefix. Retain the exact msg XML,
        // without reserializing signed native URLs or forwarding that prefix.
        const messageXML = Number.isInteger(message.startIndex) && Number.isInteger(message.endIndex)
            ? xml.slice(message.startIndex,message.endIndex + 1) : xml
        if(XMLValidator.validate(messageXML) !== true)return undefined
        return {title,coverUrl,openedCoverUrl,bubbleCoverUrl,xml:messageXML,sendId,claimable}
    } catch {return undefined}
}

/** A notification only, never a payment/claim operation or an inferred amount.
 * Old protocols report this exact placeholder as unknown; ordinary user text is
 * not reclassified just because it mentions a red packet. */
export function wechatRedPacketNotice(type:string,text:string):string|undefined {
    if(type === 'red_packet' || type === 'unknown' && text.trim() === '收到红包，请在手机上查看'){
        return `${botUiPrefix('🧧 ')}收到红包，请在微信客户端查看。`
    }
    return undefined
}