import {Entity, Column, PrimaryGeneratedColumn, Index} from 'typeorm'
import {safeInteger} from './SafeInteger'

@Entity()
@Index('idx_message_chat_history',['chatId','id'])
@Index('idx_message_topic_history',['chatId','threadId','id'])
@Index('idx_message_wechat_receipt',['wxMsgId','tgBotMsgId'])
@Index('idx_message_bot_lookup',['chatId','tgBotMsgId'])
@Index('idx_message_create_time',['createTime'])
export class Message {
    @PrimaryGeneratedColumn()
    id: number

    @Column({type:'bigint',default:0,transformer:safeInteger})
    chatId: number

    @Column({nullable: true})
    threadId?: number

    @Column({nullable: true})
    conversationWxId?: string

    @Column({
        default: 0
    })
    wxMsgId: string

    // 回复消息需要用到发送者 Id
    @Column({
        default: '',
        nullable: true
    })
    wxSenderId: string

    // 回复消息需要用到发送者 Id
    @Column({
        default: '',
        nullable: true
    })
    content: string

    @Column({
        default: 0,
        nullable: true
    })
    tgBotMsgId: number

    // Basic groups use different message IDs for Bot API and user MTProto sessions.
    @Column({
        default: 0,
        nullable: true
    })
    tgUserMsgId: number

    // 消息类型 0:文本消息，1:文件消息
    @Column({
        default: 0,
        nullable: true
    })
    type: number

    // 文件传输助手的msgId
    @Column({
        default: '',
        nullable: true
    })
    fhMsgId: string

    // 原始的 text
    @Column({
        default: '',
        nullable: true
    })
    source_text: string

    // 原始的消息类型
    @Column({
        nullable: true
    })
    source_type: string

    // 发送者
    @Column({
        default: '',
        nullable: true
    })
    sender: string

    // toWxid
    @Column({
        nullable: true
    })
    toWxid: string

    // msgId
    @Column({
        nullable: true
    })
    msgId: string

    // createTime
    @Column({type:'bigint',nullable:true,transformer:safeInteger})
    createTime: number
}