import type BaseMessage from '../base/BaseMessage'
import {FormatUtils} from './FormatUtils'
import {botUiPrefix} from './BotUiEmoji'
import {readWechatRedPacket} from './WechatRedPacket'
import {redPacketService,redPacketButtonText} from '../service/RedPacketService'

/** Shared by live forwarding and manual WebUI sync. Registration never opens a packet. */
export async function decorateRedPacketMessage(message:BaseMessage,source:string,accountId:string,outgoing = false) {
    const packet = readWechatRedPacket(source,outgoing)
    const note = packet?.wecomGroup ? '\n<i>企微群红包暂不支持代领，请在微信领取</i>' : ''
    message.content = `${botUiPrefix('🧧 ')}<b>${FormatUtils.escapeHtml(packet?.title || '微信红包')}</b>${note}`
    message.source_type = 'red_packet'
    if(packet)message.source_text = packet.xml
    if(packet?.coverUrl)message.redPacket = {coverUrl:packet.coverUrl}
    if(packet?.claimable && accountId && message.chatId){
        try {
            const entry = await redPacketService().register({accountId,conversation:message.conversationWxId || message.wxId,
                remoteId:message.id,source:packet.xml,chatId:message.chatId,threadId:message.threadId})
            message.param = {...message.param,inline_keyboard:[...(message.param?.inline_keyboard || []),{
                text:redPacketButtonText(entry),
                callback_data:`${entry.canOpen ? 'rpo' : 'rps'}:${entry.token}`,
                ...(entry.canOpen ? {style:'success' as const} : {}),
            }]}
        } catch { /* A missing authorization/journal only removes the action, never the notification. */ }
    }
}