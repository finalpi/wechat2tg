import {AppDataSource} from '../data-sourse'
import {Repository} from 'typeorm/repository/Repository'
import {BindGroup} from '../entity/BindGroup'
import {Like} from 'typeorm'

export class BindGroupRepository {
    private bindGroupRepository: Repository<BindGroup>
    private static instance
    static getInstance(): BindGroupRepository {
        if (!BindGroupRepository.instance) {
            BindGroupRepository.instance = new BindGroupRepository()
        }
        return BindGroupRepository.instance
    }
    constructor() {
        this.bindGroupRepository = AppDataSource.getRepository(BindGroup)
    }

    async fixGroup() {
        await this.bindGroupRepository.createQueryBuilder()
            .update(BindGroup)
            .set({type: 1})
            .where('wxId LIKE :suffix AND type = :type', {suffix: '%@chatroom', type: 0})
            .execute()
    }

    async removeByChatIdOrWxId(chatId: number,wxId: string) {
        // 构建查询条件
        const queryBuilder = this.bindGroupRepository.createQueryBuilder().delete()
        queryBuilder.where('chatId = :chatId OR wxId = :wxId', { chatId, wxId })
        return await queryBuilder.execute()
    }

    async createOrUpdate(bindGroup: BindGroup) {
        return await this.bindGroupRepository.save(bindGroup)
    }

    async getByWxId(wxId: string) {
        return await this.bindGroupRepository.findOneBy({
            wxId: wxId
        })
    }

    async getAll() {
        return await this.bindGroupRepository.find()
    }

    async getByChatId(chatId: number) {
        return await this.bindGroupRepository.findOneBy({
            chatId: chatId
        })
    }
}