import {groupApi} from 'wx2tg-puppet/dist/api/GroupApi'
import {configService as wxConfigService} from 'wx2tg-puppet/dist/services/config.service'

const MAX_ROOM_REMARK_LENGTH = 100
const MAX_ROOM_NAME_LENGTH = 64
const MAX_ROOM_NICKNAME_LENGTH = 64
const MAX_ROOM_ANNOUNCEMENT_LENGTH = 2000
const MAX_BATCH_MEMBERS = 40
const DIRECT_ADD_MEMBER_THRESHOLD = 40
/** WeChat MMProto ChatRoomMemberInfo.ChatroomMemberFlag bit for chatroom admin (0x800). */
export const CHATROOM_ADMIN_FLAG = 2048

export class GroupManageError extends Error {
    constructor(
        public readonly code: string,
        message: string,
    ) {
        super(message)
        this.name = 'GroupManageError'
    }
}

export interface RoomManagementInfo {
    roomWxId: string
    selfWxId: string
    name: string
    ownerWxId: string
    isOwner: boolean
    isAdmin: boolean
    memberCount: number
    announcement: string
    announcementEditor: string
    announcementPublishTime: number
}

export interface GroupManageDeps {
    getWxid?: () => Promise<string>
    setChatRoomRemarks?: (body: {Wxid: string; QID: string; Content: string}) => Promise<{data: any}>
    setChatRoomName?: (body: {Wxid: string; QID: string; Content: string}) => Promise<{data: any}>
    setChatRoomAnnouncement?: (body: {Wxid: string; QID: string; Content: string}) => Promise<{data: any}>
    setNickname?: (body: {Wxid: string; QID: string; Content: string}) => Promise<{data: any}>
    getChatRoomInfo?: (body: {Wxid: string; QID: string}) => Promise<{data: any}>
    getChatRoomInfoDetail?: (body: {Wxid: string; QID: string}) => Promise<{data: any}>
    getChatRoomMemberDetail?: (body: {Wxid: string; QID: string}) => Promise<{data: any}>
    createChatRoom?: (body: {Wxid: string; ToWxids: string}) => Promise<{data: any}>
    addChatRoomMember?: (body: {Wxid: string; ChatRoomName: string; ToWxids: string}) => Promise<{data: any}>
    inviteChatRoomMember?: (body: {Wxid: string; ChatRoomName: string; ToWxids: string}) => Promise<{data: any}>
    quitChatRoom?: (body: {Wxid: string; QID: string}) => Promise<{data: any}>
    /** Optional fallback owner lookup when live GetChatRoomInfo is unavailable. */
    getCachedOwner?: (roomWxId: string) => Promise<string>
}

async function resolveDefaultWxid(): Promise<string> {
    const cfg = await wxConfigService.get()
    const wxid = String(cfg?.wxid || '').trim()
    if (!wxid) {
        throw new GroupManageError('wechatOffline', '微信尚未登录，请先登录微信')
    }
    return wxid
}

function readWxString(value: any): string {
    if (typeof value === 'string') return value.trim()
    if (value && typeof value === 'object') {
        if (typeof value.string === 'string') return value.string.trim()
        if (typeof value.String_ === 'string') return value.String_.trim()
        if (typeof value.buffer === 'string') return value.buffer.trim()
    }
    return ''
}

export function isEditableRoomWxId(wxId: string): boolean {
    const trimmed = String(wxId || '').trim()
    if (!trimmed || trimmed.length > 128) return false
    if (!trimmed.endsWith('@chatroom')) return false
    if (/[\s<>:"'\\/]/.test(trimmed)) return false
    return trimmed.length > '@chatroom'.length
}

export function isInvitableMemberWxId(wxId: string): boolean {
    const trimmed = String(wxId || '').trim()
    if (!trimmed || trimmed.length > 128) return false
    if (trimmed.endsWith('@chatroom') || trimmed.endsWith('@im.chatroom')) return false
    if (trimmed.startsWith('gh_')) return false
    if (['filehelper', 'weixin', 'fmessage', 'medianote', 'floatbottle', 'qmessage', 'qqmail'].includes(trimmed)) return false
    if (/[\s,<>:"'\\/]/.test(trimmed)) return false
    return true
}

function normalizeMemberWxIds(rawIds: string[], selfWxId: string, minCount: number, actionLabel: string): string[] {
    const unique: string[] = []
    const seen = new Set<string>()
    for (const raw of rawIds || []) {
        const id = String(raw || '').trim()
        if (!id || id === selfWxId || seen.has(id)) continue
        if (!isInvitableMemberWxId(id)) {
            throw new GroupManageError('invalidMember', `包含不支持的联系人 ID：${id}`)
        }
        seen.add(id)
        unique.push(id)
    }
    if (unique.length < minCount) {
        throw new GroupManageError(
            'tooFewMembers',
            minCount >= 2 ? `${actionLabel}至少需要选择 ${minCount} 位好友` : `请至少选择 1 位好友进行${actionLabel}`,
        )
    }
    if (unique.length > MAX_BATCH_MEMBERS) {
        throw new GroupManageError('tooManyMembers', `单次最多选择 ${MAX_BATCH_MEMBERS} 位好友`)
    }
    return unique
}

function extractBaseRet(payload: any): number | undefined {
    const raw = payload?.Data?.BaseResponse?.ret ?? payload?.Data?.baseResponse?.ret
    if (raw === undefined || raw === null) return undefined
    const num = Number(raw)
    return Number.isFinite(num) ? num : undefined
}

function assertGroupApiSuccess(payload: any, fallbackMessage: string, errorCode: string): void {
    const oplogRets = payload?.Data?.OplogRet?.Ret ?? payload?.Data?.Ret
    const firstRet = Array.isArray(oplogRets) ? Number(oplogRets[0]) : undefined
    const baseRet = extractBaseRet(payload)
    const failedOplog = firstRet !== undefined && Number.isFinite(firstRet) && firstRet !== 0
    const failedBase = baseRet !== undefined && baseRet !== 0
    if (!payload?.Success || Number(payload?.Code) !== 0 || failedOplog || failedBase) {
        const errMsg = readWxString(payload?.Data?.BaseResponse?.errMsg ?? payload?.Data?.baseResponse?.errMsg)
        const msg = errMsg || String(payload?.Message || fallbackMessage)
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

export function normalizeGroupAnnouncementInput(raw: string): string {
    const trimmed = String(raw ?? '').trim()
    if (trimmed === '-' || trimmed.toLowerCase() === 'clear') return ''
    if (trimmed.length > MAX_ROOM_ANNOUNCEMENT_LENGTH) {
        throw new GroupManageError('tooLong', `群公告长度不能超过 ${MAX_ROOM_ANNOUNCEMENT_LENGTH} 个字符`)
    }
    return trimmed
}

async function invokeGroupApi<T>(
    call: (body: T) => Promise<{data: any}>,
    body: T,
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
                : '（请升级 wx2tg-server 或在微信客户端操作）'
            throw new GroupManageError(
                'endpointUnsupported',
                `当前 wx2tg-server 服务端未提供 ${endpointPath} 接口（404）${upgradeHint}`,
            )
        }
        throw err
    }
}

function extractMemberFlag(members: any[], selfWxId: string): number | undefined {
    if (!Array.isArray(members)) return undefined
    for (const m of members) {
        const uname = readWxString(m?.UserName ?? m?.userName)
        if (uname && uname === selfWxId) {
            const flag = Number(m?.ChatroomMemberFlag ?? m?.chatroomMemberFlag ?? 0)
            if (Number.isFinite(flag)) return flag
        }
    }
    return undefined
}

/** Query live room owner, admin permission, member count, and announcement from WeChat. */
export async function getWechatRoomManagementInfo(
    roomWxId: string,
    deps: GroupManageDeps = {},
): Promise<RoomManagementInfo> {
    const qid = String(roomWxId || '').trim()
    if (!isEditableRoomWxId(qid)) {
        throw new GroupManageError('invalidRoom', '仅支持查询微信群聊信息')
    }
    const selfWxId = await (deps.getWxid ?? resolveDefaultWxid)()
    const callInfo = deps.getChatRoomInfo ?? (body => groupApi.GetChatRoomInfo(body as any))
    const callDetail = deps.getChatRoomInfoDetail ?? (body => groupApi.GetChatRoomInfoDetail(body as any))
    const callMembers = deps.getChatRoomMemberDetail ?? (body => groupApi.GetChatRoomMemberDetail(body as any))

    const [infoRes, detailRes, memberRes] = await Promise.all([
        callInfo({Wxid: selfWxId, QID: qid}).catch(() => null),
        callDetail({Wxid: selfWxId, QID: qid}).catch(() => null),
        callMembers({Wxid: selfWxId, QID: qid}).catch(() => null),
    ])

    const infoPayload = infoRes?.data?.Data
    const infoContact = Array.isArray(infoPayload?.ContactList) ? infoPayload.ContactList[0] : infoPayload
    const name = readWxString(infoContact?.NickName)
    let ownerWxId = readWxString(infoContact?.ChatRoomOwner)
    if (!ownerWxId && deps.getCachedOwner) {
        ownerWxId = String(await deps.getCachedOwner(qid).catch(() => '') || '').trim()
    }

    const infoMembers = Array.isArray(infoContact?.NewChatroomData?.ChatRoomMember)
        ? infoContact.NewChatroomData.ChatRoomMember
        : []
    const detailMembers = Array.isArray(memberRes?.data?.Data?.NewChatroomData?.ChatRoomMember)
        ? memberRes.data.Data.NewChatroomData.ChatRoomMember
        : []
    const memberCount = Number(
        memberRes?.data?.Data?.NewChatroomData?.MemberCount
        ?? detailMembers.length
        ?? infoContact?.NewChatroomData?.MemberCount
        ?? infoMembers.length
        ?? 0,
    ) || Math.max(detailMembers.length, infoMembers.length)

    const memberFlag = extractMemberFlag(detailMembers, selfWxId) ?? extractMemberFlag(infoMembers, selfWxId) ?? 0
    const isOwner = Boolean(ownerWxId && ownerWxId === selfWxId)
    const isAdmin = isOwner || ((memberFlag & CHATROOM_ADMIN_FLAG) !== 0)

    const detailData = detailRes?.data?.Data
    const announcement = String(detailData?.Announcement || '').trim()
    const announcementEditor = String(detailData?.AnnouncementEditor || '').trim()
    const announcementPublishTime = Number(detailData?.AnnouncementPublishTime || 0) || 0

    return {
        roomWxId: qid,
        selfWxId,
        name,
        ownerWxId,
        isOwner,
        isAdmin,
        memberCount,
        announcement,
        announcementEditor,
        announcementPublishTime,
    }
}

/** Enforce chatroom owner/admin permission before mutating protected room settings. */
export async function assertWechatRoomAdmin(
    roomWxId: string,
    actionLabel: string,
    deps: GroupManageDeps = {},
): Promise<RoomManagementInfo> {
    const info = await getWechatRoomManagementInfo(roomWxId, deps)
    if (!info.isAdmin) {
        throw new GroupManageError(
            'notRoomAdmin',
            `权限不足：仅群主或群管理员可以${actionLabel}`,
        )
    }
    return info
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

/** Set the actual group chat name (visible to all group members). Requires room owner/admin permission. */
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
    const info = await assertWechatRoomAdmin(qid, '修改群名称', deps)
    const call = deps.setChatRoomName ?? (body => groupApi.SetChatRoomName(body as any))
    const res = await invokeGroupApi(call, {Wxid: info.selfWxId, QID: qid, Content: name}, '/Group/SetChatRoomName')
    assertGroupApiSuccess(res?.data, '修改群实际名称失败', 'setNameFailed')
    return {roomWxId: qid, name}
}

/** Set or clear the group announcement. Requires room owner/admin permission. Pass `-` or `clear` to clear. */
export async function setWechatGroupAnnouncement(
    roomWxId: string,
    rawAnnouncement: string,
    deps: GroupManageDeps = {},
): Promise<{roomWxId: string; announcement: string}> {
    const qid = String(roomWxId || '').trim()
    if (!isEditableRoomWxId(qid)) {
        throw new GroupManageError('invalidRoom', '仅支持修改微信群聊的群公告')
    }
    const announcement = normalizeGroupAnnouncementInput(rawAnnouncement)
    const info = await assertWechatRoomAdmin(qid, '修改群公告', deps)
    const call = deps.setChatRoomAnnouncement ?? (body => groupApi.SetChatRoomAnnouncement(body as any))
    const res = await invokeGroupApi(
        call,
        {Wxid: info.selfWxId, QID: qid, Content: announcement},
        '/Group/SetChatRoomAnnouncement',
    )
    assertGroupApiSuccess(res?.data, '修改群公告失败', 'setAnnouncementFailed')
    return {roomWxId: qid, announcement}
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

/** Create a new WeChat group chat with at least 2 friends (+ self). Optionally sets initial name. */
export async function createWechatGroup(
    memberWxIds: string[],
    rawOptionalName = '',
    deps: GroupManageDeps = {},
): Promise<{roomWxId: string; name: string; memberWxIds: string[]}> {
    const wxid = await (deps.getWxid ?? resolveDefaultWxid)()
    const normalizedMembers = normalizeMemberWxIds(memberWxIds, wxid, 2, '创建群聊')
    const optionalName = String(rawOptionalName || '').trim()
    if (optionalName && optionalName.length > MAX_ROOM_NAME_LENGTH) {
        throw new GroupManageError('tooLong', `群名称长度不能超过 ${MAX_ROOM_NAME_LENGTH} 个字符`)
    }
    const callCreate = deps.createChatRoom ?? (body => groupApi.CreateChatRoom(body as any))
    const res = await invokeGroupApi(
        callCreate,
        {Wxid: wxid, ToWxids: normalizedMembers.join(',')},
        '/Group/CreateChatRoom',
    )
    assertGroupApiSuccess(res?.data, '创建微信群聊失败', 'createGroupFailed')
    const data = res?.data?.Data
    const roomWxId = readWxString(data?.ChatRoomName ?? data?.chatRoomName)
    if (!isEditableRoomWxId(roomWxId)) {
        throw new GroupManageError('createGroupFailed', '微信未返回有效的群聊 ID')
    }
    let finalName = readWxString(data?.Topic)
    if (optionalName) {
        const callSetName = deps.setChatRoomName ?? (body => groupApi.SetChatRoomName(body as any))
        const renameRes = await invokeGroupApi(
            callSetName,
            {Wxid: wxid, QID: roomWxId, Content: optionalName},
            '/Group/SetChatRoomName',
        ).catch(() => null)
        if (renameRes?.data?.Success && Number(renameRes?.data?.Code) === 0) {
            finalName = optionalName
        }
    }
    return {roomWxId, name: finalName, memberWxIds: normalizedMembers}
}

/** Invite friends into an existing WeChat group. Automatically switches to InviteChatRoomMember when needed (>40 or approval required). */
export async function inviteWechatGroupMembers(
    roomWxId: string,
    memberWxIds: string[],
    deps: GroupManageDeps = {},
): Promise<{roomWxId: string; memberWxIds: string[]; mode: 'added' | 'invited'}> {
    const qid = String(roomWxId || '').trim()
    if (!isEditableRoomWxId(qid)) {
        throw new GroupManageError('invalidRoom', '仅支持向微信群聊邀请成员')
    }
    const wxid = await (deps.getWxid ?? resolveDefaultWxid)()
    const normalizedMembers = normalizeMemberWxIds(memberWxIds, wxid, 1, '邀请入群')

    let memberCount = 0
    try {
        const info = await getWechatRoomManagementInfo(qid, {...deps, getWxid: async () => wxid})
        memberCount = info.memberCount
    } catch {
        // Proceed with AddChatRoomMember and fall back to InviteChatRoomMember if required.
    }

    const callAdd = deps.addChatRoomMember ?? (body => groupApi.AddChatRoomMember(body as any))
    const callInvite = deps.inviteChatRoomMember ?? (body => groupApi.InviteChatRoomMember(body as any))
    const reqBody = {Wxid: wxid, ChatRoomName: qid, ToWxids: normalizedMembers.join(',')}

    if (memberCount >= DIRECT_ADD_MEMBER_THRESHOLD) {
        const inviteRes = await invokeGroupApi(callInvite, reqBody, '/Group/InviteChatRoomMember')
        assertGroupApiSuccess(inviteRes?.data, '发送入群邀请失败', 'inviteMembersFailed')
        return {roomWxId: qid, memberWxIds: normalizedMembers, mode: 'invited'}
    }

    try {
        const addRes = await invokeGroupApi(callAdd, reqBody, '/Group/AddChatRoomMember')
        assertGroupApiSuccess(addRes?.data, '拉取好友进群失败', 'addMembersFailed')
        return {roomWxId: qid, memberWxIds: normalizedMembers, mode: 'added'}
    } catch (err: any) {
        // If direct add fails (e.g. >40 members or owner approval enabled), fall back to InviteChatRoomMember.
        if (err instanceof GroupManageError && err.code === 'endpointUnsupported') throw err
        const inviteRes = await invokeGroupApi(callInvite, reqBody, '/Group/InviteChatRoomMember')
        assertGroupApiSuccess(inviteRes?.data, '邀请好友进群失败', 'inviteMembersFailed')
        return {roomWxId: qid, memberWxIds: normalizedMembers, mode: 'invited'}
    }
}

/** Quit a WeChat group chat (irreversible on WeChat). */
export async function quitWechatGroup(
    roomWxId: string,
    deps: GroupManageDeps = {},
): Promise<{roomWxId: string}> {
    const qid = String(roomWxId || '').trim()
    if (!isEditableRoomWxId(qid)) {
        throw new GroupManageError('invalidRoom', '仅支持退出微信群聊')
    }
    const wxid = await (deps.getWxid ?? resolveDefaultWxid)()
    const callQuit = deps.quitChatRoom ?? (body => groupApi.Quit(body as any))
    const res = await invokeGroupApi(callQuit, {Wxid: wxid, QID: qid}, '/Group/Quit')
    assertGroupApiSuccess(res?.data, '退出微信群聊失败', 'quitGroupFailed')
    return {roomWxId: qid}
}
