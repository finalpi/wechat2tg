import {TelegramBotClient} from '../client/TelegramBotClient'
import {ChatAction} from 'telegraf/types'
import type {TelegramButtonStyle} from '../util/TelegramKeyboard'

export abstract class MessageSender {
    abstract sendText(chatId: string | number, text: string, option?: Option): Promise<SendResult>

    abstract sendFile(chatId: string | number, file: {
        buff: Buffer,
        filename: string,
        caption?: string,
        fileType: 'animation' | 'document' | 'audio' | 'photo' | 'video' | 'voice',
        width?: number,
        height?: number,
        duration?: number,
        thumbnail?: Buffer,
        cover?: Buffer,
        supportsStreaming?: boolean,
    }, option?: Option): Promise<SendResult>

    abstract editFile(chatId: string | number, msgId: string | number, file: {
        buff?: Buffer,
        filename?: string,
        caption?: string,
        fileType: 'animation' | 'document' | 'audio' | 'photo' | 'video' | 'voice'
    }, option?: Option): Promise<SendResult>

    abstract editAudio(chatId: string | number, msgId: string | number, caption: string, option?: Option): Promise<SendResult>

    abstract deleteMessage(chatId: undefined | number, msgId: number)

    sendAction(chatId: number, action: ChatAction, threadId?: number) {
        const telegram = TelegramBotClient.getSpyClient('botClient').client.telegram
        const request = threadId === undefined
            ? telegram.sendChatAction(chatId, action)
            : telegram.sendChatAction(chatId, action, {message_thread_id: threadId})
        request.catch(() => { /* sendChatAction 仅用于状态提示，失败不影响业务 */ })
    }
}

export interface Option {
    reply_id?: number,
    message_thread_id?: number,
    inline_keyboard?: InlineKeyboard[],
    parse_mode?: 'Markdown' | 'MarkdownV2' | 'HTML'
}

interface InlineKeyboard {
    text: string,
    query?: string,
    callback_data?: string,
    style?: TelegramButtonStyle,
}

export interface SendResult {
    message_id: string | number
}