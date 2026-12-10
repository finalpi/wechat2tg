import {getGeWeChatDataSource} from '../data-sourse'
import {Repository} from 'typeorm'
import {directoryContains} from './DirectorySearch'
import { WxContact } from '../entity/WxContact'
import {Page} from '../entity/Page'

export class WxContactRepository {
    private WxContactRepository: Repository<WxContact>
    private static instance: WxContactRepository

    private constructor() {
        // GeWeChatDataSource.initialize().then(() => {
            this.WxContactRepository = getGeWeChatDataSource().getRepository(WxContact)
        // })
    }

    static getInstance(): WxContactRepository {
        if (!WxContactRepository.instance) {
            WxContactRepository.instance = new WxContactRepository()
        }
        return WxContactRepository.instance
    }

    async createOrUpdate(WxContact: WxContact): Promise<WxContact> {
        return this.WxContactRepository.save(WxContact)
    }

    async getByUserName(userName: string): Promise<WxContact | null> {
        return this.WxContactRepository.findOneBy({ userName })
    }

    async getByNickNameOrRemark(query: string) {
        return this.WxContactRepository.find({
            where: [
                { nickName: directoryContains(query) },
                { remark: directoryContains(query) },
                { alias: directoryContains(query) },
                { userName: directoryContains(query) }
            ]
        })
    }

    async getAll(): Promise<WxContact[]> {
        return this.WxContactRepository.find()
    }

    async deleteByUserName(userName: string): Promise<void> {
        await this.WxContactRepository.delete({ userName })
    }

    /**
     * 分页查询
     * @param name 昵称或备注名
     * @param page 分页信息
     */
    async pageByName(name: string, page: Page<WxContact>): Promise<Page<WxContact>> {
        const pattern = directoryContains(name)
        const [data, count] = await this.WxContactRepository.findAndCount({
            where: [
                { alias: pattern },
                { nickName: pattern },
            ],
            order: { userName: 'ASC' },
            skip: page.pageSize * (page.pageNo - 1),
            take: page.pageSize,
        })
        if (count > 0) {
            return {pageSize: page.pageSize, pageNo: page.pageNo, total: count, data}
        }
        return {pageSize: 0, pageNo: 0, total: 0, data: []}
    }


}