import {Entity, Column, PrimaryGeneratedColumn} from 'typeorm'
import {safeInteger} from './SafeInteger'

@Entity('blacklist')
export class Blacklist {
    @PrimaryGeneratedColumn()
    id: number

    @Column({unique: true})
    wxId: string

    @Column({default: ''})
    name: string

    /** 0 = contact/personal, 1 = group chat (@chatroom), 2 = official account */
    @Column({default: 0})
    type: number

    @Column({default: ''})
    note: string

    /** 'manual' = added via /blacklist, 'group' = synced from /message mute */
    @Column({default: 'manual'})
    source: string

    @Column({type: 'bigint', default: 0, transformer: safeInteger})
    createdAt: number

    @Column({type: 'bigint', default: 0, transformer: safeInteger})
    updatedAt: number
}
