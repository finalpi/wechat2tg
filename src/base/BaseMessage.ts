import type {PublicArticle} from '../webui/articles'
import type {WechatLocation} from '../util/WechatLocation'

export default interface BaseMessage {
    id: string,
    chatId: number,
    threadId?: number,
    conversationWxId?: string,
    content: any,
    // 发送者身份id
    senderId: string,
    wxId: string,
    // 发送者描述
    sender: string,
    // Keep sender header visible on consecutive sends (e.g. 1-on-1 fallback self tag when peer has no prefix, Issue #95).
    preserveSenderHeader?: boolean,
    // Plain group display name, independent of the owner's contact remark.
    memberName?: string,
    articles?: PublicArticle[],
    redPacket?: {coverUrl:string},
    // 消息类型 0:文本消息，1:文件消息，4: 名片消息,5: 位置消息,6:撤回消息
    type: 0 | 1 | 2 | 3 | 4 | 5 | 6,
    // 文件传输助手的 msgId
    fhMsgId?: string,
    file?: {
        fileName: string,
        file: Buffer,
        filePath?: string,
        fileSize?: number,
        // 发送的类型
        sendType?: 'animation' | 'document' | 'audio' | 'photo' | 'video' | 'voice',
        caption?: string,
        width?: number,
        height?: number,
        duration?: number,
        thumbnail?: Buffer,
        cover?: Buffer,
        supportsStreaming?: boolean,
        cleanupAfterSend?: boolean,
        onUploadProgress?: (uploaded: number, total: number) => void,
        onTransferProgress?: (progress: {phase?: string, stageLabel: string, percent?: number, transferredBytes?: number, totalBytes?: number}) => void,
    },
    // 名片微信id
    businessCardId?: string,
    location?: WechatLocation,
    param?: any,
    source_text?: string,
    source_type?: string,
    toWxid?: string,
    createTime?: number,
    msgId?: string,
    revokeMsgId?: string
}