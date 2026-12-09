import {DomUtils,parseDocument} from 'htmlparser2'
import {XMLValidator} from 'fast-xml-parser'
import {redPacketCoverURL} from './RedPacketCover'
import {botUiPrefix} from './BotUiEmoji'

export interface WechatRedPacket {title:string;coverUrl:string;openedCoverUrl:string;bubbleCoverUrl:string;xml:string;sendId:string;claimable:boolean;wecomGroup?:boolean}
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
        // Skip WeChat's tiny 117x117 default icon (wx.gtimg.com/hongbao/*/hb.png)
        // so ordinary red packets render as a clean card instead of a stretched square.
        const isGenericDefaultIcon = (url:string) => {
            try {
                const parsed = new URL(url)
                return parsed.hostname === 'wx.gtimg.com' && /^\/hongbao\/\d+\/hb\.png$/i.test(parsed.pathname)
            } catch { return false }
        }
        const coverUrl = [text(pay,'recshowsourceurl'),text(pay,'iconurl'),text(app,'thumburl')]
            .map(redPacketCoverURL).find(url => Boolean(url) && !isGenericDefaultIcon(url)) || ''
        const openedCoverUrl = redPacketCoverURL(text(pay,'detailshowsourceurl'))
        const bubbleCoverUrl = redPacketCoverURL(text(pay,outgoing ? 'senderc2cshowsourceurl' : 'receiverc2cshowsourceurl'))
        const sendId = text(pay,'paymsgid')
        const sceneId = text(pay,'sceneid')
        let claimable = false
        let wecomGroup = false
        try {
            const native = new URL(text(pay,'nativeurl'))
            const validNative = /^[a-zA-Z0-9_-]{6,128}$/.test(sendId) && native.protocol === 'wxpay:'
                && native.hostname === 'c2cbizmessagehandler' && native.pathname === '/hongbao/receivehongbao'
                && !native.username && !native.password && !native.port && native.searchParams.getAll('sendid').length === 1
                && native.searchParams.get('sendid') === sendId
            // WeCom-bridged group red packets (sceneid=1005 / ver=2 without sendusername)
            // use a separate TenPay CGI that wx2tg-server's receivewxhb does not support.
            wecomGroup = sceneId === '1005' || (native.searchParams.get('ver') === '2' && !native.searchParams.get('sendusername'))
            claimable = validNative && !wecomGroup
        } catch { /* A displayable packet need not be safely claimable. */ }
        // Group payloads may have a sender prefix. Retain the exact msg XML,
        // without reserializing signed native URLs or forwarding that prefix.
        const messageXML = Number.isInteger(message.startIndex) && Number.isInteger(message.endIndex)
            ? xml.slice(message.startIndex,message.endIndex + 1) : xml
        if(XMLValidator.validate(messageXML) !== true)return undefined
        return {title,coverUrl,openedCoverUrl,bubbleCoverUrl,xml:messageXML,sendId,claimable,...(wecomGroup ? {wecomGroup:true} : {})}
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