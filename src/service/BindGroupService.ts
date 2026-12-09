import {BindGroupRepository} from '../repository/BindGroupRepository'
import {BindGroup} from '../entity/BindGroup'
import {config} from '../config'
import {OfficialAccountForumService} from './OfficialAccountForumService'
import {ChatForumService, type ChatForumDestination} from './ChatForumService'

export interface ResolveWechatOptions {
    type?: number
    official?: boolean
    alias?: string
    avatarLink?: string
    autoCreate?: boolean
}

function toBindGroup(dest: ChatForumDestination): BindGroup {
    return Object.assign(new BindGroup(), {
        wxId: dest.wxId,
        chatId: dest.chatId,
        threadId: dest.threadId,
        forumCategory: dest.forumCategory,
        name: dest.name,
        alias: dest.alias,
        avatarLink: dest.avatarLink,
        type: dest.type,
        isReceive: dest.isReceive,
        isForwardOthers: dest.isForwardOthers,
    })
}

export class BindGroupService {
    private bindGroupRepository = BindGroupRepository.getInstance()
    private static instance

    static getInstance(): BindGroupService {
        if (!BindGroupService.instance) {
            BindGroupService.instance = new BindGroupService()
        }
        return BindGroupService.instance
    }

    constructor() {
        //
    }

    async removeByChatIdOrWxId(chatId: number, wxId: string) {
        if (chatId && await this.isManagedForum(chatId)) {
            throw new Error('The managed forum cannot be rebound or unbound as a single chat')
        }
        return await this.bindGroupRepository.removeByChatIdOrWxId(chatId, wxId)
    }

    async unbindTopic(chatId: number, threadId: number): Promise<boolean> {
        if (!Number.isSafeInteger(threadId) || threadId <= 1) return false
        return ChatForumService.getInstance().unbindTopic(chatId, threadId)
    }

    async deleteAndUnbindTopic(chatId: number, threadId: number): Promise<boolean> {
        if (!Number.isSafeInteger(threadId) || threadId <= 1) return false
        return ChatForumService.getInstance().deleteAndUnbindTopic(chatId, threadId)
    }

    async rebindTopic(
        chatId: number,
        threadId: number,
        target: {wxId: string; name: string; alias?: string; avatarLink?: string; type: number},
    ): Promise<BindGroup | undefined> {
        const dest = await ChatForumService.getInstance().rebindTopic(chatId, threadId, target)
        return dest ? toBindGroup(dest) : undefined
    }

    async fixGroup() {
        return await this.bindGroupRepository.fixGroup()
    }

    async createOrUpdate(bindGroup: BindGroup) {
        if (bindGroup.threadId) {
            const updatedChatTopic = await ChatForumService.getInstance().updateTopicMetadata(
                bindGroup.chatId,
                bindGroup.threadId,
                {
                    name: bindGroup.name,
                    alias: bindGroup.alias ?? undefined,
                    avatarLink: bindGroup.avatarLink ?? undefined,
                    type: bindGroup.type,
                    isReceive: bindGroup.isReceive,
                    isForwardOthers: bindGroup.isForwardOthers,
                },
            )
            if (updatedChatTopic) return bindGroup
            await OfficialAccountForumService.getInstance().setTopicOptions(bindGroup.chatId, bindGroup.threadId, {
                isReceive: bindGroup.isReceive, isForwardOthers: bindGroup.isForwardOthers
            })
            return bindGroup
        }
        if (await this.isManagedForum(bindGroup.chatId)) {
            throw new Error('Official-account topics must not replace legacy chat bindings')
        }
        return await this.bindGroupRepository.createOrUpdate(bindGroup)
    }

    async getByWxId(wxId: string) {
        return await this.bindGroupRepository.getByWxId(wxId)
    }

    /** Unified lookup across ChatTopic (full Forum Topics) and legacy BindGroup, honoring coexistence preferStandalone. */
    async getBindingByWxId(wxId: string): Promise<BindGroup | undefined> {
        if (!wxId) return undefined
        const legacy = await this.bindGroupRepository.getByWxId(wxId) ?? undefined
        if (legacy?.preferStandalone) return legacy
        const fullForumMode = await ChatForumService.getInstance().getMode().catch(() => 'off' as const)
        if (fullForumMode === 'off' && legacy) return legacy
        const chatTopic = await ChatForumService.getInstance().getBindingByWxId(wxId).catch(() => undefined)
        if (chatTopic) return toBindGroup(chatTopic)
        return legacy
    }

    async setPreferStandalone(wxId: string, preferStandalone: boolean): Promise<BindGroup | undefined> {
        const legacy = await this.bindGroupRepository.getByWxId(wxId)
        if (!legacy) return undefined
        legacy.preferStandalone = preferStandalone
        return await this.bindGroupRepository.createOrUpdate(legacy)
    }

    async getAll() {
        return await this.bindGroupRepository.getAll()
    }

    /** Unified list of all active bindings (forum topics + legacy standalone groups, deduplicated by wxId). */
    async getAllBindings(): Promise<BindGroup[]> {
        const fullForumMode = await ChatForumService.getInstance().getMode().catch(() => 'off' as const)
        const [topics, legacy] = await Promise.all([
            ChatForumService.getInstance().getAllBindings().catch(() => [] as ChatForumDestination[]),
            this.bindGroupRepository.getAll(),
        ])
        const byWxId = new Map<string, BindGroup>()
        for (const item of legacy || []) {
            if (item?.wxId) byWxId.set(item.wxId, item)
        }
        for (const topic of topics) {
            if (!topic?.wxId) continue
            const existingLegacy = byWxId.get(topic.wxId)
            if (existingLegacy?.preferStandalone) continue
            if (fullForumMode === 'off' && existingLegacy) continue
            byWxId.set(topic.wxId, toBindGroup(topic))
        }
        return [...byWxId.values()]
    }

    async getByChatId(chatId: number) {
        return await this.bindGroupRepository.getByChatId(chatId)
    }

    async resolveWechat(wxId: string, name: string, options: ResolveWechatOptions = {}): Promise<BindGroup | undefined> {
        const legacy = await this.getByWxId(wxId)
        const chatForum = ChatForumService.getInstance()
        const fullForumMode = await chatForum.getMode().catch(() => 'off' as const)
        if (fullForumMode !== 'off') {
            // Coexistence: chats explicitly popped out to standalone mode stay in their standalone group.
            if (legacy?.preferStandalone) return legacy
            const isRoom = options.type === 1 || wxId.endsWith('@chatroom')
            const autoCreate = options.autoCreate ?? config.AUTO_CREATE_GROUPS
            if (!isRoom && wxId !== 'app') {
                const existingOfficial = await OfficialAccountForumService.getInstance()
                    .forWechat(wxId, name, legacy ? {isReceive: legacy.isReceive, isForwardOthers: legacy.isForwardOthers} : undefined)
                    .catch(() => undefined)
                if (existingOfficial) {
                    return Object.assign(new BindGroup(), existingOfficial, {forumCategory: 'official' as const})
                }
            }
            const topic = await chatForum.forWechat(wxId, name, {
                type: isRoom ? 1 : 0,
                official: options.official,
                alias: options.alias ?? legacy?.alias,
                avatarLink: options.avatarLink ?? legacy?.avatarLink,
                isReceive: legacy?.isReceive,
                isForwardOthers: legacy?.isForwardOthers,
                autoCreate,
            })
            if (topic) return toBindGroup(topic)
            return legacy
        }

        // Legacy standalone mode (with optional Official Account Topics).
        // These are group/synthetic destinations, not contacts requiring VerifyFlag.
        if (wxId.endsWith('@chatroom') || wxId === 'app') return legacy
        try {
            const topic = await OfficialAccountForumService.getInstance().forWechat(wxId, name, legacy ? {
                isReceive: legacy.isReceive, isForwardOthers: legacy.isForwardOthers
            } : undefined)
            return topic ? Object.assign(new BindGroup(), topic, {forumCategory: 'official' as const}) : legacy
        } catch (error: any) {
            // Unknown is not personal. Preserve an explicitly existing destination while
            // metadata is unavailable, but never create a new group or guess a topic.
            if (error?.code === 'contactClassificationUnavailable' && legacy) return legacy
            throw error
        }
    }

    async resolveTelegram(chatId: number, threadId?: number): Promise<BindGroup | undefined> {
        const chatRoute = await ChatForumService.getInstance().forTelegram(chatId, threadId).catch(() => ({kind: 'legacy' as const}))
        if (chatRoute.kind === 'topic') return toBindGroup(chatRoute.binding)
        const officialRoute = await OfficialAccountForumService.getInstance().forTelegram(chatId, threadId)
        if (officialRoute.kind === 'topic') {
            return Object.assign(new BindGroup(), officialRoute.binding, {forumCategory: 'official' as const})
        }
        if (chatRoute.kind === 'blocked' || officialRoute.kind === 'blocked') return undefined
        return await this.getByChatId(chatId)
    }

    async getManagedForumChatIds(): Promise<Set<number>> {
        const ids = new Set<number>()
        const [chatIds, officialId] = await Promise.all([
            ChatForumService.getInstance().getManagedForumChatIds().catch(() => [] as number[]),
            OfficialAccountForumService.getInstance().getForumChatId().catch(() => undefined),
        ])
        for (const id of chatIds) ids.add(id)
        if (typeof officialId === 'number' && Number.isSafeInteger(officialId) && officialId < 0) {
            ids.add(officialId)
        }
        return ids
    }

    async isManagedForum(chatId: number): Promise<boolean> {
        if (!Number.isSafeInteger(chatId) || chatId >= 0) return false
        if (await ChatForumService.getInstance().isManagedForum(chatId).catch(() => false)) return true
        const route = await OfficialAccountForumService.getInstance().forTelegram(chatId)
        return route.kind !== 'legacy'
    }
}
