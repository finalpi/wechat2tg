import {MessageSender, Option, SendResult} from './MessageSender'
import {TelegramClient as GramClient} from 'telegram/client/TelegramClient'
import * as messageMethods from 'telegram/client/messages'
import * as uploadMethods from 'telegram/client/uploads'
import {CustomFile} from 'telegram/client/uploads'
import {Api} from 'telegram'
import {config} from '../config'
import {sendTelegramHtml} from '../util/TelegramPresentation'
import {resolveSenderLinkPreview} from '../util/MessageTemplates'
import {telegramCallbackButtons} from '../util/TelegramKeyboard'
import {prepareTelegramMedia} from '../util/TelegramMedia'

export class TelegramApiMessageSender extends MessageSender {
    private sender: GramClient

    constructor(sender: GramClient) {
        super()
        this.sender = sender
    }

    async editFile(chatId: string | number, msgId: string | number, file: {
        buff?: Buffer;
        filename?: string;
        caption?: string;
        fileType: 'animation' | 'document' | 'audio' | 'photo' | 'video' | 'voice'
    }, option?: Option): Promise<SendResult> {
        this.sendAction(Number(chatId), 'upload_document')
        const inputPeerChannelFromMessage = await this.sender.getInputEntity(chatId) || chatId
        return new Promise((resolve, reject) => {
            const sendParam: messageMethods.EditMessageParams = {
                message: parseInt(msgId + '')
            }
            if (option) {
                if (option.parse_mode) {
                    sendParam.parseMode = option.parse_mode.toLowerCase()
                }
                const buttons = telegramCallbackButtons(option.inline_keyboard).map(button=>new Api.KeyboardButtonCallback({
                    text:button.text,data:Buffer.from(button.callback_data)
                }))
                if (buttons.length) sendParam.buttons = [buttons]
            }
            if (file.buff && file.fileType === 'photo' && file.buff.length > 5 * 1024 * 1024) {
                // 大于5mb采用document方式发送
                // eslint-disable-next-line @typescript-eslint/ban-ts-comment
                // @ts-ignore
                sendParam.forceDocument = true
            }
            if (file.buff) {
                const safeName = String(file.filename || 'file').replace(/^.*[\\/]/, '') || 'file'
                sendParam.file = new CustomFile(safeName, file.buff.length, '', file.buff)
            }
            if (file.caption) {
                sendParam.text = file.caption
            }
            if (!sendParam.message || !Number.isSafeInteger(sendParam.message)) {
                reject(new Error('Invalid message id'))
                return
            }
            const pending = file.caption !== undefined && option?.parse_mode === 'HTML'
                ? sendTelegramHtml(chatId,file.caption,config.WECHAT_CUSTOM_EMOJI_ENABLED,1024,
                    text=>this.sender.editMessage(inputPeerChannelFromMessage,{...sendParam,text}),()=>true,'mtproto',
                    (_message,text)=>this.sender.editMessage(inputPeerChannelFromMessage,{...sendParam,text}))
                : this.sender.editMessage(inputPeerChannelFromMessage,sendParam)
            pending.then(res => {
                resolve({
                    message_id: res.id
                })
            }).catch(e => {
                reject(e)
            })
        })
    }

    async editAudio(chatId: string | number, msgId: string | number, caption: string, option?: Option): Promise<SendResult> {
        this.sendAction(Number(chatId), 'typing')
        const inputPeerChannelFromMessage = await this.sender.getInputEntity(chatId) || chatId
        const sendParam: messageMethods.EditMessageParams = {
            message: parseInt(msgId + ''),
            text: caption,
            parseMode: 'html'
        }
        const buttons = telegramCallbackButtons(option?.inline_keyboard).map(button=>new Api.KeyboardButtonCallback({text:button.text,data:Buffer.from(button.callback_data)}))
        if(buttons.length)sendParam.buttons = [buttons]
        return new Promise((resolve, reject) => {
            sendTelegramHtml(chatId,caption,config.WECHAT_CUSTOM_EMOJI_ENABLED,1024,
                text=>this.sender.editMessage(inputPeerChannelFromMessage,{...sendParam,text}),()=>true,'mtproto',
                        (_message,text)=>this.sender.editMessage(inputPeerChannelFromMessage,{...sendParam,text})).then(res => {
                resolve({
                    message_id: res.id
                })
            }).catch(e => {
                reject(e)
            })
        })
    }

    async deleteMessage(chatId: undefined | number, msgId: number) {
        const inputPeerChannelFromMessage = await this.sender.getInputEntity(chatId) || chatId
        await this.sender.deleteMessages(inputPeerChannelFromMessage, [msgId], {})
    }

    async sendText(chatId: string | number, text: string, option?: Option): Promise<SendResult> {
        this.sendAction(Number(chatId), 'typing', option?.message_thread_id)
        const inputPeerChannelFromMessage = await this.sender.getInputEntity(chatId) || chatId
        return new Promise((resolve, reject) => {
            const sendParam: messageMethods.SendMessageParams = {
                message: text,
            }
            if (option) {
                if (option.message_thread_id !== undefined) {
                    sendParam.topMsgId = option.message_thread_id
                    // GramJS only constructs InputReplyToMessage when replyTo is set.
                    sendParam.replyTo = option.reply_id ?? option.message_thread_id
                } else if (option.reply_id) {
                    sendParam.replyTo = option.reply_id
                }
                if (option.parse_mode) {
                    sendParam.parseMode = option.parse_mode.toLowerCase()
                }
            }
            const buttons = telegramCallbackButtons(option?.inline_keyboard).map(button=>new Api.KeyboardButtonCallback({
                text:button.text,data:Buffer.from(button.callback_data)
            }))
            if(buttons.length)sendParam.buttons = [buttons]
            const pending = option?.parse_mode === 'HTML'
                ? sendTelegramHtml(chatId,text,config.WECHAT_CUSTOM_EMOJI_ENABLED,4096,
                    html=>{
                        const preview = resolveSenderLinkPreview(html)
                        return this.sender.sendMessage(inputPeerChannelFromMessage,{...sendParam,message:html,...(preview && 'is_disabled' in preview ? {linkPreview:false} : {})})
                    },()=>true,'mtproto',
                    (message,text)=>{
                        const preview = resolveSenderLinkPreview(text)
                        return this.sender.editMessage(inputPeerChannelFromMessage,{message:message.id,text,parseMode:'html',...(preview && 'is_disabled' in preview ? {linkPreview:false} : {}),...(sendParam.buttons ? {buttons:sendParam.buttons} : {})})
                    })
                : this.sender.sendMessage(inputPeerChannelFromMessage,sendParam)
            pending.then(res => {
                resolve({
                    message_id: res.id
                })
            }).catch(e => {
                reject(e)
            })
        })
    }

    async sendFile(chatId: string | number, file: {
        buff: Buffer,
        filename: string,
        caption?: string,
        fileType: 'animation' | 'document' | 'audio' | 'photo' | 'video' | 'voice',
        width?: number,
        height?: number,
        duration?: number,
        thumbnail?: Buffer,
        supportsStreaming?: boolean,
    }, option?: Option): Promise<SendResult> {
        file = await prepareTelegramMedia(file)
        const inputPeerChannelFromMessage = await this.sender.getInputEntity(chatId) || chatId
        this.sendAction(Number(chatId), 'upload_document', option?.message_thread_id)
        return new Promise((resolve, reject) => {
            const sendParam: uploadMethods.SendFileInterface = {
                workers: 3,
                file: new CustomFile(file.filename, file.buff.length, '', file.buff),
            }
            if (file.fileType === 'photo' && file.buff.length > 5 * 1024 * 1024) {
                // 大于5mb的图片采用document方式发送
                sendParam.forceDocument = true
            }
            if (option) {
                if (option.message_thread_id !== undefined) {
                    sendParam.topMsgId = option.message_thread_id
                    // GramJS only constructs InputReplyToMessage when replyTo is set.
                    sendParam.replyTo = option.reply_id ?? option.message_thread_id
                } else if (option.reply_id) {
                    sendParam.replyTo = option.reply_id
                }
                if (option.parse_mode) {
                    sendParam.parseMode = option.parse_mode.toLowerCase()
                }
            }
            const buttons = telegramCallbackButtons(option?.inline_keyboard).map(button=>new Api.KeyboardButtonCallback({
                text:button.text,data:Buffer.from(button.callback_data)
            }))
            if(buttons.length)sendParam.buttons = [buttons]
            if (file.fileType === 'document') {
                sendParam.forceDocument = true
            }
            if (file.caption) {
                sendParam.caption = file.caption
            }
            const pending = file.caption !== undefined && option?.parse_mode === 'HTML'
                ? sendTelegramHtml(chatId,file.caption,config.WECHAT_CUSTOM_EMOJI_ENABLED,1024,
                    caption=>this.sender.sendFile(inputPeerChannelFromMessage,{...sendParam,caption}),()=>true,'mtproto',
                    (message,text)=>this.sender.editMessage(inputPeerChannelFromMessage,{message:message.id,text,parseMode:'html',...(sendParam.buttons ? {buttons:sendParam.buttons} : {})}))
                : this.sender.sendFile(inputPeerChannelFromMessage,sendParam)
            pending.then(res => {
                resolve({
                    message_id: res.id
                })
            }).catch(e => {
                reject(e)
            })
        })
    }
}