import {Entity, Column, PrimaryGeneratedColumn, Index} from 'typeorm'
import {safeInteger} from './SafeInteger'

@Entity()
@Index('idx_bind_group_chat_id', ['chatId'])
@Index('idx_bind_group_wx_id', ['wxId'])
export class BindGroup {
    // Runtime-only destination context; forum mappings live in their own table.
    threadId?: number
    forumCategory?: 'contact' | 'room' | 'official' | 'unified'

    @PrimaryGeneratedColumn()
    id: number

    // bot 协议的 chatId，MTProto 协议需要取相反数
    @Column({type:'bigint',transformer:safeInteger})
    chatId: number

    @Column()
    name: string

    @Column({nullable: true})
    alias: string

    @Column()
    wxId: string

    @Column({nullable: true})
    avatarLink: string

    @Column({nullable: true})
    avatarHash: string

    // Confirmed large-source 64-bit dHash; kept separate from the legacy SHA-256.
    @Column({nullable: true})
    avatarDHash: string

    @Column({nullable: true})
    avatarNoticeIds: string

    @Column({nullable: true})
    titleNoticeIds: string

    // 类型：0-contact，1-room
    @Column()
    type: number

    // 是否接收消息
    @Column({
        default: true
    })
    isReceive: boolean

    // 是否转发群组内其他人的消息
    @Column({
        default: false
    })
    isForwardOthers: boolean

    // 在全局开启全量话题模式时，是否显式保持为独立私人群组（共存模式）
    @Column({
        type: 'boolean',
        default: false
    })
    preferStandalone: boolean = false
}