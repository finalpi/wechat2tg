import {MessageService} from './MessageService'

interface PendingEntry {
    id: number
    chatId: number
    fromId: string
    date: number
    text: string
    createdAt: number
}

const PENDING_TTL_MS = 120_000
const MAPPING_TTL_MS = 10 * 60_000

function keyOf(entry: {chatId: number, fromId: string, date: number, text: string}) {
    return `${entry.chatId}|${entry.fromId}|${entry.date}|${entry.text.trim()}`
}

/**
 * In basic groups Telegram gives each account its own message-ID sequence, so the
 * Bot API message ID stored in `message.tgBotMsgId` does not match the ID in the
 * user session's UpdateDeleteMessages update. Correlate the two update streams
 * while the message is fresh so delete updates can resolve the stored row.
 */
export class TelegramMessageMapService {
    private static instance: TelegramMessageMapService | undefined
    private pendingBot: PendingEntry[] = []
    private pendingUser: PendingEntry[] = []
    private mappings = new Map<string, {userMsgId: number, expiresAt: number}>()

    static getInstance(): TelegramMessageMapService {
        if (!TelegramMessageMapService.instance) {
            TelegramMessageMapService.instance = new TelegramMessageMapService()
        }
        return TelegramMessageMapService.instance
    }

    private prune(now: number) {
        this.pendingBot = this.pendingBot.filter(entry => now - entry.createdAt <= PENDING_TTL_MS)
        this.pendingUser = this.pendingUser.filter(entry => now - entry.createdAt <= PENDING_TTL_MS)
        for (const [key, value] of this.mappings) {
            if (value.expiresAt <= now) this.mappings.delete(key)
        }
    }

    private botKey(chatId: number, botMsgId: number) {
        return `${chatId}:${botMsgId}`
    }

    getUserMsgId(chatId: number | string, botMsgId: number | string): number | undefined {
        const now = Date.now()
        this.prune(now)
        return this.mappings.get(this.botKey(Number(chatId), Number(botMsgId)))?.userMsgId
    }

    recordBotMessage(entry: {chatId: number, fromId: string, date: number, text: string, botMsgId: number}) {
        const now = Date.now()
        this.prune(now)
        if (!Number.isSafeInteger(entry.chatId) || !Number.isSafeInteger(entry.botMsgId) || !entry.date) return
        const pending: PendingEntry = {...entry, id: entry.botMsgId, createdAt: now}
        const index = this.pendingUser.findIndex(candidate => keyOf(candidate) === keyOf(pending))
        if (index >= 0) {
            const [matched] = this.pendingUser.splice(index, 1)
            void this.saveMapping(entry.chatId, entry.botMsgId, matched.id)
            return
        }
        this.pendingBot.push(pending)
    }

    recordUserMessage(entry: {chatId: number, fromId: string, date: number, text: string, userMsgId: number}) {
        const now = Date.now()
        this.prune(now)
        if (!Number.isSafeInteger(entry.chatId) || !Number.isSafeInteger(entry.userMsgId) || !entry.date) return
        const pending: PendingEntry = {...entry, id: entry.userMsgId, createdAt: now}
        const index = this.pendingBot.findIndex(candidate => keyOf(candidate) === keyOf(pending))
        if (index >= 0) {
            const [matched] = this.pendingBot.splice(index, 1)
            void this.saveMapping(entry.chatId, matched.id, entry.userMsgId)
            return
        }
        this.pendingUser.push(pending)
    }

    private async saveMapping(chatId: number, botMsgId: number, userMsgId: number) {
        this.mappings.set(this.botKey(chatId, botMsgId), {userMsgId, expiresAt: Date.now() + MAPPING_TTL_MS})
        try {
            await MessageService.getInstance().setTelegramUserMsgId(chatId, botMsgId, userMsgId)
        } catch {
            // The row may not exist yet; WeChatClient also reads the in-memory mapping when saving.
        }
    }
}
