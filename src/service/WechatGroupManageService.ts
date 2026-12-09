import {groupApi} from 'wx2tg-puppet/dist/api/GroupApi'
import {configService as wxConfigService} from 'wx2tg-puppet/dist/services/config.service'

const MAX_ROOM_REMARK_LENGTH = 100
const MAX_ROOM_NAME_LENGTH = 64
const MAX_ROOM_NICKNAME_LENGTH = 64

export class GroupManageError extends Error {
    constructor(
        public readonly code: string,
        message: string,
    ) {
        super(message)
        this.name = 'GroupManageError'
    }
}

export interface GroupManageDeps {
    getWxid?: () => Promise<string>
    setChatRoomRemarks?: (body: {Wxid: string; QID: string; Content: string}) => Promise<{data: any}>
    setChatRoomName?: (body: {Wxid: string; QID: string; Content: string}) => Promise<{data: any}>
    setNickname?: (body: {Wxid: string; QID: string; Content: string}) => Promise<{data: any}>
}

async function resolveDefaultWxid(): Promise<string> {
    const cfg = await wxConfigService.get()
    const wxid = String(cfg?.wxid || '').trim()
    if (!wxid) {
        throw new GroupManageError('wechatOffline', '微信尚未登录，请先登录微信')
    }
    return wxid
}

export function isEditableRoomWxId(wxId: string): boolean {
    const trimmed = String(wxId || '').trim()
    if (!trimmed || trimmed.length > 128) return false
    if (!trimmed.endsWith('@chatroom')) return false
    if (/[\s<>:"'\\/]/.test(trimmed)) return false
    return true
}

function assertGroupApiSuccess(payload: any, fallbackMessage: string, errorCode: string): void {
    const oplogRets = payload?.Data?.OplogRet?.Ret ?? payload?.Data?.Ret
    const firstRet = Array.isArray(oplogRets) ? Number(oplogRets[0]) : undefined
    const baseRet = payload?.Data?.BaseResponse?.ret !== undefined ? Number(payload.Data.BaseResponse.ret) : undefined
    const failedOplog = firstRet !== undefined && Number.isFinite(firstRet) && firstRet !== 0
    const failedBase = baseRet !== undefined && Number.isFinite(baseRet) && baseRet !== 0
    if (!payload?.Success || Number(payload?.Code) !== 0 || failedOplog || failedBase) {
        const msg = String(payload?.Message || fallbackMessage)
        throw new GroupManageError(errorCode, msg)
    }
}

export function normalizeGroupClearableInput(raw: string, maxLength: number, fieldLabel: string): string {
    const trimmed = String(raw ?? '').trim()
    if (trimmed === '-' || trimmed.toLowerCase() === 'clear') return ''
    if (trimmed.length > maxLength) {
        throw new GroupManageError('tooLong', `${fieldLabel}长度不能超过 ${maxLength} 个字符`)
    }
    return trimmed
}

export function normalizeGroupNameInput(raw: string): string {
    const trimmed = String(raw ?? '').trim()
    if (!trimmed) {
        throw new GroupManageError('emptyName', '群实际名称不能为空')
    }
    if (trimmed.length > MAX_ROOM_NAME_LENGTH) {
        throw new GroupManageError('tooLong', `群名称长度不能超过 ${MAX_ROOM_NAME_LENGTH} 个字符`)
    }
    return trimmed
}

async function invokeGroupApi(
    call: (body: {Wxid: string; QID: string; Content: string}) => Promise<{data: any}>,
    body: {Wxid: string; QID: string; Content: string},
    endpointPath: string,
): Promise<{data: any}> {
    try {
        return await call(body)
    } catch (err: any) {
        const msg = String(err?.message || '')
        const status = Number(err?.response?.status || 0)
        if (status === 404 || (err instanceof SyntaxError && /Unexpected token ['"]?</i.test(msg))) {
            const upgradeHint = endpointPath === '/Group/SetNickname'
                ? '（请升级 wx2tg-server 镜像至 v6.0.42+）'
                : '（请升级 wx2tg-server 或在微信客户端修改）'
            throw new GroupManageError(
                'endpointUnsupported',
                `当前 wx2tg-server 服务端未提供 ${endpointPath} 接口（404）${upgradeHint}`,
            )
        }
        throw err
    }
}

/** Set or clear group remark (visible only to self). Pass `-` or `clear` to clear. */
export async function setWechatGroupRemark(
    roomWxId: string,
    rawRemark: string,
    deps: GroupManageDeps = {},
): Promise<{roomWxId: string; remark: string}> {
    const qid = String(roomWxId || '').trim()
    if (!isEditableRoomWxId(qid)) {
        throw new GroupManageError('invalidRoom', '仅支持修改微信群聊的备注')
    }
    const remark = normalizeGroupClearableInput(rawRemark, MAX_ROOM_REMARK_LENGTH, '群备注')
    const wxid = await (deps.getWxid ?? resolveDefaultWxid)()
    const call = deps.setChatRoomRemarks ?? (body => groupApi.SetChatRoomRemarks(body as any))
    const res = await invokeGroupApi(call, {Wxid: wxid, QID: qid, Content: remark}, '/Group/SetChatRoomRemarks')
    assertGroupApiSuccess(res?.data, '修改群备注失败', 'setRemarkFailed')
    return {roomWxId: qid, remark}
}

/** Set the actual group chat name (visible to all group members). */
export async function setWechatGroupName(
    roomWxId: string,
    rawName: string,
    deps: GroupManageDeps = {},
): Promise<{roomWxId: string; name: string}> {
    const qid = String(roomWxId || '').trim()
    if (!isEditableRoomWxId(qid)) {
        throw new GroupManageError('invalidRoom', '仅支持修改微信群聊的名称')
    }
    const name = normalizeGroupNameInput(rawName)
    const wxid = await (deps.getWxid ?? resolveDefaultWxid)()
    const call = deps.setChatRoomName ?? (body => groupApi.SetChatRoomName(body as any))
    const res = await invokeGroupApi(call, {Wxid: wxid, QID: qid, Content: name}, '/Group/SetChatRoomName')
    assertGroupApiSuccess(res?.data, '修改群实际名称失败', 'setNameFailed')
    return {roomWxId: qid, name}
}

/** Set or clear own display nickname inside a WeChat group. Pass `-` or `clear` to clear. */
export async function setWechatGroupSelfNickname(
    roomWxId: string,
    rawNickname: string,
    deps: GroupManageDeps = {},
): Promise<{roomWxId: string; nickname: string}> {
    const qid = String(roomWxId || '').trim()
    if (!isEditableRoomWxId(qid)) {
        throw new GroupManageError('invalidRoom', '仅支持修改微信群聊中的我的昵称')
    }
    const nickname = normalizeGroupClearableInput(rawNickname, MAX_ROOM_NICKNAME_LENGTH, '群昵称')
    const wxid = await (deps.getWxid ?? resolveDefaultWxid)()
    const call = deps.setNickname ?? (body => groupApi.SetNickname(body as any))
    const res = await invokeGroupApi(call, {Wxid: wxid, QID: qid, Content: nickname}, '/Group/SetNickname')
    assertGroupApiSuccess(res?.data, '修改我在本群的昵称失败', 'setNicknameFailed')
    return {roomWxId: qid, nickname}
}
