import {config} from '../config'

export class SimpleMessageSendQueueHelper {
    private sendFunction: (...args) => Promise<any>
    private interval: number
    private messageQueue: SendMessageWarps[] = []
    private loopTime = 503
    private processFlag = false
    private lastSentAt = 0
    // 消息最大重试次数，从配置读取，0 表示无限重试
    private messageMaxRetries = config.SEND_TO_WX_MAX_RETRIES
    // 添加定时器引用管理
    private processInterval: NodeJS.Timeout | null = null
    private pacingTimer: NodeJS.Timeout | null = null
    private retryTimers = new Set<NodeJS.Timeout>()
    private destroyed = false

    constructor(sendFunction: (...args) => Promise<any>, interval: number) {
        this.sendFunction = sendFunction
        this.interval = interval
        this.startSend()
    }

    private insertOrdered(sendMessage: SendMessageWarps): void {
        const msgId = sendMessage.msg_id ?? 0
        let left = 0
        let right = this.messageQueue.length - 1
        while (left <= right) {
            const mid = left + Math.floor((right - left) / 2)
            if ((this.messageQueue[mid].msg_id ?? 0) < msgId) {
                left = mid + 1
            } else {
                right = mid - 1
            }
        }
        this.messageQueue.splice(left, 0, sendMessage)
    }

    public addMessageWithMsgId(msgId: number, ...message: any): void {
        if (this.destroyed) return
        const sendMessage = {
            success: false,
            time: new Date(),
            message: message,
            sending: false,
            msg_id: msgId,
            retries_number: 0
        }
        this.insertOrdered(sendMessage)
        void this.processQueue()
    }

    private startSend(): void {
        // Keep a lightweight watchdog interval; normal dispatches run immediately via event-driven drain.
        this.processInterval = setInterval(() => {
            void this.processQueue()
        }, this.loopTime)
        this.processInterval.unref?.()
    }

    private async processQueue(): Promise<void> {
        if (this.destroyed || this.messageQueue.length === 0 || this.processFlag) return
        this.processFlag = true
        try {
            while (!this.destroyed && this.messageQueue.length > 0) {
                const waitMs = this.lastSentAt > 0 && this.interval > 0
                    ? this.lastSentAt + this.interval - Date.now()
                    : 0
                if (waitMs > 0) {
                    await new Promise<void>(resolve => {
                        this.pacingTimer = setTimeout(() => {
                            this.pacingTimer = null
                            resolve()
                        }, waitMs)
                        this.pacingTimer.unref?.()
                    })
                    if (this.destroyed || this.messageQueue.length === 0) break
                }

                const sendMessage = this.messageQueue.shift()
                if (!sendMessage || sendMessage.success === true || sendMessage.sending === true) continue

                sendMessage.sending = true
                try {
                    // 使用 await 确保发送完成后再处理下一条消息
                    await this.sendFunction(...sendMessage.message)
                    this.lastSentAt = Date.now()
                    sendMessage.success = true
                    sendMessage.sending = false
                    sendMessage.message = []
                } catch (e) {
                    this.lastSentAt = Date.now()
                    console.error('消息发送失败:', e)
                    sendMessage.success = false
                    sendMessage.sending = false

                    // 检查是否是网络超时错误（这种情况消息可能已经发送成功）
                    const err = e && typeof e === 'object' ? e as {code?: unknown; message?: unknown} : {}
                    const isTimeoutError = err.code === 'ETIMEDOUT' ||
                                          err.code === 'ECONNRESET' ||
                                          err.code === 'ESOCKETTIMEDOUT' ||
                                          (typeof err.message === 'string' && err.message.includes('timeout'))

                    // 只有非超时错误才重试，超时错误可能消息已发送成功
                    // messageMaxRetries === 0 表示无限重试
                    const shouldRetry = this.messageMaxRetries === 0 || sendMessage.retries_number < this.messageMaxRetries
                    if (!isTimeoutError && shouldRetry && !this.destroyed) {
                        sendMessage.retries_number++
                        // 延迟重试，避免立即重试，最大延迟 30 秒
                        const delay = Math.min(2000 * sendMessage.retries_number, 30000)
                        console.log(`[SimpleMessageSendQueueHelper] 消息发送失败，${delay}ms 后重试 (${sendMessage.retries_number}/${this.messageMaxRetries === 0 ? '∞' : this.messageMaxRetries}): msg_id=${sendMessage.msg_id}`)
                        const timer = setTimeout(() => {
                            this.retryTimers.delete(timer)
                            if (!this.destroyed) {
                                this.insertOrdered(sendMessage)
                                void this.processQueue()
                            }
                        }, delay)
                        timer.unref?.()
                        this.retryTimers.add(timer)
                    } else if (isTimeoutError) {
                        console.warn(`[SimpleMessageSendQueueHelper] 消息可能已发送（超时），跳过重试: msg_id=${sendMessage.msg_id}`)
                    } else {
                        console.error(`[SimpleMessageSendQueueHelper] 消息重试次数已达上限，放弃发送: msg_id=${sendMessage.msg_id}`)
                    }
                }
            }
        } finally {
            // 在异步操作完成后始终重置标志，避免异常锁死队列
            this.processFlag = false
        }
    }

    /**
     * 获取队列统计信息
     */
    getQueueStats(): {
        queueLength: number
        isProcessing: boolean
        hasInterval: boolean
    } {
        return {
            queueLength: this.messageQueue.length,
            isProcessing: this.processFlag,
            hasInterval: this.processInterval !== null
        }
    }

    /**
     * 清空队列
     */
    clearQueue(): void {
        const count = this.messageQueue.length
        this.messageQueue = []
        for (const timer of this.retryTimers) clearTimeout(timer)
        this.retryTimers.clear()
        console.log(`已清空发送队列，删除了 ${count} 条消息`)
    }

    /**
     * 停止定时器并清理资源
     */
    destroy(): void {
        console.log('正在销毁SimpleMessageSendQueueHelper...')
        this.destroyed = true

        // 清理定时器
        if (this.processInterval) {
            clearInterval(this.processInterval)
            this.processInterval = null
        }
        if (this.pacingTimer) {
            clearTimeout(this.pacingTimer)
            this.pacingTimer = null
        }

        // 清空队列与重试定时器
        this.clearQueue()

        // 重置处理标志
        this.processFlag = false

        console.log('SimpleMessageSendQueueHelper已销毁')
    }
}

export interface SendMessageWarps {
    success: boolean,
    sending: boolean,
    time: Date,
    message: any[],
    msg_id?: number,
    // 重试次数
    retries_number: number
}