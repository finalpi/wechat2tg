import {AppDataSource} from '../data-sourse'
import {Repository} from 'typeorm/repository/Repository'
import {Message} from '../entity/Message'

export class MessageRepository {
    private repository: Repository<Message>
    private static instance
    static getInstance(): MessageRepository {
        if (!MessageRepository.instance) {
            MessageRepository.instance = new MessageRepository()
        }
        return MessageRepository.instance
    }
    constructor() {
        this.repository = AppDataSource.getRepository(Message)
    }

    async createOrUpdate(message: Message) {
        return await this.repository.save(message)
    }

    async getByWxMsgId(wxMsgId: string) {
        // Older retries can leave a zero-receipt row before the successful one.
        // Prefer a confirmed Telegram receipt rather than treating it as unsent.
        return await this.repository.findOne({
            where: {wxMsgId},
            order: {tgBotMsgId: 'DESC', id: 'DESC'}
        })
    }

    async getByBotMsgId(chatId: number,tgBotMsgId: number, threadId?: number) {
        return await this.repository.findOneBy({
            chatId: chatId,
            tgBotMsgId: tgBotMsgId,
            ...(threadId === undefined ? {} : {threadId})
        })
    }

    async getAllByBotMsgId(tgBotMsgId: number) {
        // Telegram's UpdateDeleteMessages omits the peer for private chats and
        // basic groups, so callers must resolve candidates by message ID alone.
        return await this.repository.find({
            where: {tgBotMsgId},
            order: {id: 'DESC'}
        })
    }

    async getAllByUserMsgId(tgUserMsgId: number) {
        return await this.repository.find({
            where: {tgUserMsgId},
            order: {id: 'DESC'}
        })
    }

    async setTelegramUserMsgId(chatId: number, tgBotMsgId: number, tgUserMsgId: number) {
        await this.repository.update({chatId, tgBotMsgId}, {tgUserMsgId})
    }

    async getByFhMsgId(getByFhMsgId: string) {
        return await this.repository.findOneBy({
            fhMsgId: getByFhMsgId
        })
    }

    async listRecentByChatId(chatId: number, limit = 20, threadId?: number) {
        return await this.repository.find({
            where: {
                chatId: chatId,
                ...(threadId === undefined ? {} : {threadId})
            },
            order: {
                id: 'DESC'
            },
            take: limit
        })
    }

    // 删除指定时间之前的旧消息
    async deleteOldMessages(beforeTimestamp: number) {
        const result = await this.repository
            .createQueryBuilder()
            .delete()
            .where('"createTime" < :timestamp', { timestamp: beforeTimestamp })
            .execute()
        return result.affected || 0
    }
}