import 'reflect-metadata'
import sharp from 'sharp'
import {AppDataSource} from './data-sourse'
import {ClientFactory} from './client/factory/ClientFactory'
import {ConfigurationService} from './service/ConfigurationService'
import {LogUtils} from './util/LogUtil'
import {config} from './config'
import {MessageService} from './service/MessageService'
import {startWebUI} from './webui/server'
import I18n from './i18n'
import {createMessageCenter} from './webui/messages'
import {createLiveAutomation} from './automation/live'
import {settingsDatabase} from './webui/settings-db'
import {telegramDisplay} from './util/TelegramPresentation'
import {botPostgresDsn} from './DatabaseOptions'
import {safeErrorDetails} from './util/SafeError'
import {MessageBufferService} from './util/MessageBufferService'
import {WebMessageStore} from './webui/message-store'

// Disable libvips operation cache and cap concurrency to prevent C++ heap RSS creep.
sharp.cache(false)
sharp.concurrency(2)

// 校验配置是否配置了必填项
const missingCredentials = ['API_HASH', 'API_ID', 'BOT_TOKEN'].filter(key => !config[key])
let webUIStarted = false
let webUIServer: import('node:http').Server | undefined
let cleanupTimer: NodeJS.Timeout | undefined
let shuttingDown = false

// 定时清理旧消息的任务
function scheduleOldMessageCleanup() {
    if (!config.AUTO_DELETE_OLD_MESSAGES) {
        LogUtils.config().getLogger('app').info('自动删除旧消息功能未启用')
        return
    }

    LogUtils.config().getLogger('app').info(`自动删除旧消息功能已启用，保留天数: ${config.MESSAGE_RETENTION_DAYS} 天`)

    // 立即执行一次清理
    cleanupOldMessages()

    // 每天凌晨 3 点执行清理任务
    const scheduleCleanup = () => {
        const now = new Date()
        const targetTime = new Date()
        targetTime.setHours(3, 0, 0, 0)

        // 如果今天的 3 点已经过了，则设置为明天 3 点
        if (now > targetTime) {
            targetTime.setDate(targetTime.getDate() + 1)
        }

        const timeUntilCleanup = targetTime.getTime() - now.getTime()

        cleanupTimer = setTimeout(() => {
            cleanupOldMessages()
            // 执行完后，重新安排下一次清理
            scheduleCleanup()
        }, timeUntilCleanup)
        cleanupTimer.unref?.()

        LogUtils.config().getLogger('app').info(`下次消息清理时间: ${targetTime.toLocaleString('zh-CN')}`)
    }

    scheduleCleanup()
}

// 执行清理旧消息
async function cleanupOldMessages() {
    try {
        const messageService = MessageService.getInstance()
        const deletedCount = await messageService.deleteOldMessages(config.MESSAGE_RETENTION_DAYS)
        LogUtils.config().getLogger('app').info(`成功清理 ${deletedCount} 条旧消息（超过 ${config.MESSAGE_RETENTION_DAYS} 天）`)
    } catch (error) {
        LogUtils.config().getLogger('error').error('清理旧消息失败:', error)
    }
}

AppDataSource.initialize()
    .then(async () => {
        return ConfigurationService.getInstance().getConfig().then(()=>{
            const messages = createMessageCenter(undefined, undefined, {retryWorker: true})
            let automation
            try {automation = createLiveAutomation(messages,settingsDatabase.document('automations'))} catch {console.error('[Automation] Storage unavailable; automation disabled, ordinary forwarding remains enabled')}
            webUIServer = startWebUI(config, {
                // SAFETY: Configuration is an object snapshot; this existing adapter
                // exposes its own enumerable fields without changing the runtime value.
                read: () => ConfigurationService.getInstance().getConfig() as unknown as Promise<Record<string, unknown>>,
                save: async patch => {
                    const current = await ConfigurationService.getInstance().getConfig()
                    await ConfigurationService.getInstance().saveConfig(Object.assign(current, patch))
                    if (patch.language) I18n.getInstance().setLanguage(patch.language as 'zh-CN' | 'en-US')
                },
            }, messages, automation,telegramDisplay)
            webUIStarted = true
            if (missingCredentials.length) {
                console.error(`请在 WebUI 配置 ${missingCredentials.join(', ')}，保存后重启应用。`)
                return
            }
            new ClientFactory().create('botClient').login()
            // 启动定时清理任务
            scheduleOldMessageCleanup()
        })
    })
    .catch((error) => {
        console.error('Bot 数据库初始化失败',safeErrorDetails(error))
        if(botPostgresDsn()){
            process.exitCode = 1
            void settingsDatabase.close().catch(()=>undefined)
            return
        }
        // Connection setup remains available when the SQLite database cannot be opened.
        if (!webUIStarted) webUIServer = startWebUI(config)
    })

async function shutdown(signal: string) {
    if (shuttingDown) return
    shuttingDown = true
    LogUtils.config().getLogger('app').info(`收到 ${signal}，开始优雅关闭服务...`)
    if (cleanupTimer) clearTimeout(cleanupTimer)
    const closeHttp = webUIServer
        ? new Promise<void>(resolve => {
            webUIServer.closeAllConnections?.()
            webUIServer.close(() => resolve())
        })
        : Promise.resolve()
    await Promise.race([
        Promise.allSettled([
            closeHttp,
            MessageBufferService.getInstance().destroy(),
            process.env.WEBUI_ENABLED !== 'false' ? WebMessageStore.getInstance().close() : Promise.resolve(),
            settingsDatabase?.close?.() ?? Promise.resolve(),
            AppDataSource.isInitialized ? AppDataSource.destroy() : Promise.resolve(),
        ]),
        new Promise<void>(resolve => setTimeout(resolve, 10000).unref?.()),
    ])
    process.exit(0)
}

process.once('SIGTERM', () => { void shutdown('SIGTERM') })
process.once('SIGINT', () => { void shutdown('SIGINT') })

process.on('uncaughtException', (err) => {
    LogUtils.config().getLogger('error').error('wechat2Tg uncaughtException', err)
})
process.on('unhandledRejection', (reason) => {
    LogUtils.config().getLogger('error').error('wechat2Tg unhandledRejection', safeErrorDetails(reason))
})