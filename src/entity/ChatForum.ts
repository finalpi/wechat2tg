import {Column, Entity, PrimaryColumn} from 'typeorm'
import {safeInteger} from './SafeInteger'

export type ForumCategory = 'contact' | 'room' | 'official' | 'unified'
export type ForumCreationStatus = 'creating' | 'provisioning' | 'ready'

@Entity('chat_forum')
export class ChatForum {
    @PrimaryColumn({type: 'text'})
    category: ForumCategory

    @Column({type: 'bigint', nullable: true, transformer: safeInteger})
    chatId: number | null = null

    @Column({type: 'text', default: ''})
    title = ''

    @Column({type: 'text', default: 'creating'})
    creationStatus: ForumCreationStatus = 'creating'
}
