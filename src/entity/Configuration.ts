import {Entity, Column, PrimaryColumn} from 'typeorm'
import { Language } from '../i18n'
import {safeInteger} from './SafeInteger'

@Entity()
export class Configuration {
    @PrimaryColumn()
    id: number

    @Column({type:'bigint',default:0,transformer:safeInteger})
    chatId: number

    @Column({type:'bigint',default:0,transformer:safeInteger})
    botId: number

    // 媒体是否压缩
    @Column({
        default: true
    })
    compression: boolean

    // 是否使用文件传输助手接收文件
    @Column({
        default: true
    })
    useFileHelper: boolean

    // 是否接收公众号消息
    @Column({
        default: true
    })
    receivePublicAccount: boolean

    // 原始 emoji 是否以图片链接方式显示
    @Column({
        default: false
    })
    emojiPicture: boolean

    // 转发自己发送的消息
    @Column({
        default: true
    })
    selfMessage: boolean

    // 启动时同步群组信息
    @Column({
        default: true
    })
    syncWechat: boolean

    @Column({default: false})
    deleteAvatarNotices: boolean

    @Column({default: false})
    deleteTitleNotices: boolean

    // 语音转文字
    @Column({
        default: true
    })
    autoTranscript: boolean

    // Bot 界面与按钮是否展示 Emoji（运行时动态生效）
    @Column({
        default: true
    })
    botUiEmoji: boolean

    // 连续同一发言人消息隐藏重复名称（仅首条展示，换人或隔段再显示；运行时动态生效）
    @Column({
        default: true
    })
    collapseConsecutiveSender: boolean

    // 超过 7 天无新消息自动归档微信绑定群（默认关闭，运行时生效）
    @Column({
        default: false
    })
    autoArchive: boolean

    // 话题聚合模式：off（独立群）| official_only（仅公众号/服务号话题）| categorized（好友/群聊/公众号 3 群）| unified（单一总群）
    @Column({
        type: 'text',
        default: 'off'
    })
    forumTopicsMode: 'off' | 'official_only' | 'categorized' | 'unified'

    // 是否已完成首次初始化向导（新用户引导，老用户无感跳过）
    @Column({
        default: false
    })
    onboardingCompleted: boolean

    // 公众号消息仅接收通知消息
    @Column({
        default: false
    })
    onlyReceiveOfficialNotify: boolean

    // 界面语言设置
    @Column({
        default: 'zh-CN'
    })
    language: Language

    // AI 默认上下文消息条数
    @Column({
        default: 20
    })
    aiContextLimit: number
}