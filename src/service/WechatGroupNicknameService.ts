import {groupApi} from 'wx2tg-puppet/dist/api/GroupApi'
import {configService as wxConfigService} from 'wx2tg-puppet/dist/services/config.service'

const MAX_GROUP_NICKNAME_LENGTH = 64

export class GroupNicknameError extends Error {
    constructor(
        public readonly code: string,
        message: string,
    ) {
        super(message)
        this.name = 'GroupNicknameError'
    }
}

export interface GroupNicknameDeps {
    getWxid?: () => Promise<string>
    setNickname?: (body: {Wxid: string; QID: string; Content: string}) => Promise<{data: any}>
}

async function resolveDefaultWxid(): Promise<string> {
    const cfg = await wxConfigService.get()
    const wxid = String(cfg?.wxid || '').trim()
    if (!wxid) {
        throw new GroupNicknameError('wechatOffline', '微信尚未登录，请先登录微信')
    }
    return wxid
}

export function isEditableGroupChatId(chatId: string): boolean {
    const trimmed = String(chatId || '').trim()
    if (!trimmed || trimmed.length > 128) return false
    if (!trimmed.endsWith('@chatroom')) return false
    if (/[\s<>:"'\\/]/.test(trimmed)) return false
    return trimmed.length > '@chatroom'.length
}

export function normalizeGroupNicknameInput(raw: string): string {
    const trimmed = String(raw ?? '').trim()
    if (trimmed === '-' || trimmed.toLowerCase() === 'clear') return ''
    if (/[\r\n]/.test(trimmed)) {
        throw new GroupNicknameError('invalidNickname', '群内昵称不支持换行')
    }
    if (trimmed.length > MAX_GROUP_NICKNAME_LENGTH) {
        throw new GroupNicknameError('nicknameTooLong', `群内昵称长度不能超过 ${MAX_GROUP_NICKNAME_LENGTH} 个字符`)
    }
    return trimmed
}

export async function setWechatGroupNickname(
    chatRoomId: string,
    rawNickname: string,
    deps: GroupNicknameDeps = {},
): Promise<{chatRoomId: string; nickname: string}> {
    const target = String(chatRoomId || '').trim()
    if (!isEditableGroupChatId(target)) {
        throw new GroupNicknameError('invalidGroup', '仅支持在微信群聊中修改自己在群内的昵称')
    }
    const nickname = normalizeGroupNicknameInput(rawNickname)
    const wxid = await (deps.getWxid ?? resolveDefaultWxid)()
    const callSetNickname = deps.setNickname ?? (body => groupApi.SetNickname(body as any))
    let res: {data: any}
    try {
        res = await callSetNickname({
            Wxid: wxid,
            QID: target,
            Content: nickname,
        })
    } catch (err: any) {
        const msg = String(err?.message || '')
        const status = Number(err?.response?.status || 0)
        if (status === 404 || (err instanceof SyntaxError && /Unexpected token ['"]?</i.test(msg))) {
            throw new GroupNicknameError(
                'endpointUnsupported',
                '当前 wx2tg-server 服务端未提供 /Group/SetNickname 接口（404），请升级 wx2tg-server 镜像至 v6.0.42+',
            )
        }
        throw err
    }
    const payload = res?.data
    const oplogRets = payload?.Data?.OplogRet?.Ret
    const firstOplogRet = Array.isArray(oplogRets) ? Number(oplogRets[0]) : undefined
    if (
        !payload?.Success
        || Number(payload?.Code) !== 0
        || (firstOplogRet !== undefined && Number.isFinite(firstOplogRet) && firstOplogRet !== 0)
    ) {
        const msg = String(payload?.Message || '修改群内昵称失败')
        throw new GroupNicknameError('setNicknameFailed', msg)
    }
    return {chatRoomId: target, nickname}
}
