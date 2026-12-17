// eslint-disable-next-line @typescript-eslint/ban-ts-comment
// @ts-ignore
import dotenv from 'dotenv'
import {resolveMessageTemplates} from './util/MessageTemplates'
import type {WechatEmojiFallbackMode} from './util/WechatCustomEmoji'

dotenv.config()

function parseWechatEmojiFallback(value: string | undefined): WechatEmojiFallbackMode {
    const mode = value?.trim().toLowerCase()
    return mode === 'text' || mode === 'emoji' ? mode : 'links'
}

export const config = {
    WEBUI_MINI_APP_URL: process.env.WEBUI_MINI_APP_URL?.trim() || '',
    BOT_TOKEN: process.env.BOT_TOKEN?.toString() || '', // tg bot father 申请的 bot token
    PROTOCOL: process.env.PROXY_PROTOCOL?.toString() || '', // 协议:socks5/http/https
    HOST: process.env.PROXY_HOST?.toString() || '', // 代理服务器地址
    PORT: process.env.PROXY_PORT?.toString() || '', // 代理服务器端口
    USERNAME: process.env.PROXY_USERNAME?.toString() || '', // 代理服务器用户名
    PASSWORD: process.env.PROXY_PASSWORD?.toString() || '', // 代理服务器密码
    API_ID: process.env.API_ID?.toString() || '',
    API_HASH: process.env.API_HASH?.toString() || '',
    VOICE_TRANSCRIPT_PROVIDER: process.env.VOICE_TRANSCRIPT_PROVIDER?.trim().toLowerCase() || 'auto',
    TENCENT_SECRET_ID: process.env.TENCENT_SECRET_ID?.toString() || '',
    TENCENT_SECRET_KEY: process.env.TENCENT_SECRET_KEY?.toString() || '',
    ...resolveMessageTemplates(process.env),
    CREATE_ROOM_NAME: process.env.CREATE_ROOM_NAME?.toString() || '#[alias_first]',
    CREATE_CONTACT_NAME: process.env.CREATE_CONTACT_NAME?.toString() || '#[alias]#[[name]]',
    BASE_API: process.env.BASE_API?.toString(),
    FILE_API: process.env.FILE_API?.toString(),
    CALLBACK_API: process.env.CALLBACK_API?.toString(),
    DEBUG_MODE: process.env.DEBUG_MODE === 'true' ? true : false,
    DEVICE_TYPE: process.env.DEVICE_TYPE?.toString() || 'ipad',
    MODE: process.env.MODE?.toString() || 'polling',
    CALLBACK_PORT: process.env.CALLBACK_PORT?.toString() || '8056',
    // During migration, keep receiving in bound chats without creating duplicate Telegram groups.
    AUTO_CREATE_GROUPS: process.env.AUTO_CREATE_GROUPS !== 'false',
    OFFICIAL_ACCOUNT_TOPICS_ENABLED: process.env.OFFICIAL_ACCOUNT_TOPICS_ENABLED?.trim().toLowerCase() === 'true',
    OFFICIAL_ACCOUNT_FORUM_CHAT_ID: process.env.OFFICIAL_ACCOUNT_FORUM_CHAT_ID || '',
    FORUM_TOPICS_MODE: (['off', 'official_only', 'categorized', 'unified'].includes((process.env.FORUM_TOPICS_MODE || '').trim().toLowerCase())
        ? (process.env.FORUM_TOPICS_MODE || '').trim().toLowerCase()
        : '') as '' | 'off' | 'official_only' | 'categorized' | 'unified',
    WECHAT_CUSTOM_EMOJI_ENABLED: (process.env.WECHAT_CUSTOM_EMOJI_ENABLED?.trim().toLowerCase() || 'true') === 'true',
    TELEGRAM_DISPLAY_MODE: process.env.TELEGRAM_DISPLAY_MODE?.trim().toLowerCase() || 'auto',
    TELEGRAM_RECALL_ACTION: (process.env.TELEGRAM_RECALL_ACTION?.trim().toLowerCase() === 'delete' ? 'delete' : 'notice') as 'notice' | 'delete',
    TELEGRAM_SENDER_NAME_PREFIX: process.env.TELEGRAM_SENDER_NAME_PREFIX?.trim().toLowerCase() === 'true',
    TELEGRAM_EMOJI_FALLBACK: parseWechatEmojiFallback(process.env.TELEGRAM_EMOJI_FALLBACK),
    WX_PROXY_HOST: process.env.WX_PROXY_HOST?.toString() || '',
    WX_PROXY_USERNAME: process.env.WX_PROXY_USERNAME?.toString() || '',
    WX_PROXY_PASSWORD: process.env.WX_PROXY_PASSWORD?.toString() || '',

    // 消息发送重试配置
    // 发送到微信的消息重试次数，0 表示无限重试
    SEND_TO_WX_MAX_RETRIES: parseInt(process.env.SEND_TO_WX_MAX_RETRIES || '3'),
    // 发送到微信的消息超时时间（毫秒）
    SEND_TO_WX_TIMEOUT: parseInt(process.env.SEND_TO_WX_TIMEOUT || '30000'),

    // 发送到 Telegram 的消息重试次数，0 表示无限重试
    SEND_TO_TG_MAX_RETRIES: parseInt(process.env.SEND_TO_TG_MAX_RETRIES || '3'),
    // 发送到 Telegram 的消息重试延迟基数（毫秒），实际延迟 = 基数 * 2^(重试次数-1)
    SEND_TO_TG_RETRY_DELAY: parseInt(process.env.SEND_TO_TG_RETRY_DELAY || '5000'),
    // 消息缓冲区过期时间（毫秒），超过此时间的消息将被清理
    MESSAGE_BUFFER_EXPIRE_TIME: parseInt(process.env.MESSAGE_BUFFER_EXPIRE_TIME || '300000'),

    // 自动归档超过指定天数无新消息的微信绑定群（需在 /settings 或 WebUI 开启自动归档开关）
    AUTO_ARCHIVE_DAYS: Math.max(1, parseInt(process.env.AUTO_ARCHIVE_DAYS || '7', 10) || 7),
    // 自动删除旧消息配置
    // 是否启用自动删除数据库中的旧消息
    AUTO_DELETE_OLD_MESSAGES: process.env.AUTO_DELETE_OLD_MESSAGES === 'true' ? true : false,
    // 消息保留天数，超过此天数的消息将被自动删除
    MESSAGE_RETENTION_DAYS: parseInt(process.env.MESSAGE_RETENTION_DAYS || '7'),

    // 日志级别配置：trace, debug, info, warn, error, fatal
    LOG_LEVEL: process.env.LOG_LEVEL?.toLowerCase() || 'info',

    // MQTT 通知配置
    // 是否启用 MQTT 通知
    MQTT_ENABLED: process.env.MQTT_ENABLED === 'true',
    // MQTT Broker 地址，例如 mqtt://192.168.1.100:1883
    MQTT_BROKER_URL: process.env.MQTT_BROKER_URL?.toString() || '',
    // MQTT 用户名（可选）
    MQTT_USERNAME: process.env.MQTT_USERNAME?.toString() || '',
    // MQTT 密码（可选）
    MQTT_PASSWORD: process.env.MQTT_PASSWORD?.toString() || '',
    // MQTT 通知主题
    MQTT_TOPIC: process.env.MQTT_TOPIC?.toString() || 'wechat2tg/notify',
    // MQTT Client ID
    MQTT_CLIENT_ID: process.env.MQTT_CLIENT_ID?.toString() || 'wechat2tg',
    // 消息发送失败多少次后触发 MQTT 通知
    MQTT_NOTIFY_FAIL_COUNT: parseInt(process.env.MQTT_NOTIFY_FAIL_COUNT || '3'),

    // OpenAI-compatible AI 回复建议配置
    AI_API_KEY: process.env.AI_API_KEY?.toString() || '',
    OPEN_API_KEY: process.env.OPEN_API_KEY?.trim() || '',
    AI_API_URL: process.env.AI_API_URL?.toString() || '',
    AI_MODEL: process.env.AI_MODEL?.toString() || 'gpt-4o-mini',
    AI_CONTEXT_LIMIT: parseInt(process.env.AI_CONTEXT_LIMIT || '20'),
}

export const useProxy = config.PROTOCOL !== '' && config.HOST !== '' && config.PORT !== ''