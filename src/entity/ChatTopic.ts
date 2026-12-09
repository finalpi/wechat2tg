import {Column, Entity, Index, PrimaryColumn} from 'typeorm'
import {safeInteger} from './SafeInteger'
import type {ForumCategory} from './ChatForum'

export type ChatTopicStatus = 'creating' | 'ready'
export type TopicMigrationStatus = 'none' | 'in_progress' | 'done' | 'partial'

@Entity('chat_topic')
@Index('IDX_chat_topic_destination', ['chatId', 'threadId'], {unique: true})
@Index('IDX_chat_topic_chat_id', ['chatId'])
export class ChatTopic {
    @PrimaryColumn({type: 'text'})
    wxId: string

    @Column({type: 'text', default: 'unified'})
    category: ForumCategory = 'unified'

    @Column({type: 'bigint', transformer: safeInteger})
    chatId: number

    @Column({type: 'integer', nullable: true})
    threadId: number | null = null

    /** 0 = contact / official account, 1 = WeChat group (@chatroom) */
    @Column({type: 'integer', default: 0})
    type = 0

    @Column({type: 'text'})
    name: string

    @Column({type: 'text', nullable: true})
    alias: string | null = null

    @Column({type: 'text', nullable: true})
    avatarLink: string | null = null

    @Column({type: 'text', default: 'creating'})
    status: ChatTopicStatus = 'creating'

    @Column({type: 'text'})
    randomId: string

    @Column({type: 'boolean', default: true})
    isReceive: boolean = true

    @Column({type: 'boolean', default: false})
    isForwardOthers: boolean = false

    @Column({type: 'bigint', nullable: true, transformer: safeInteger})
    migratedFromChatId: number | null = null

    @Column({type: 'integer', default: 0})
    migratedLastMsgId = 0

    @Column({type: 'integer', default: 0})
    topicLastSyncedMsgId = 0

    @Column({type: 'integer', nullable: true})
    legacyAnchorMsgId: number | null = null

    @Column({type: 'text', default: 'none'})
    migrationStatus: TopicMigrationStatus = 'none'
}
