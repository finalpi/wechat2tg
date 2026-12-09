import {friendApi} from 'wx2tg-puppet/dist/api/FriendApi'
import {groupApi} from 'wx2tg-puppet/dist/api/GroupApi'
import {configService as wxConfigService} from 'wx2tg-puppet/dist/services/config.service'
import {contactService as wxContactService} from 'wx2tg-puppet/dist/services/contact.service'
import {roomService as wxRoomService} from 'wx2tg-puppet/dist/services/room.service'
import {normalizeContactVerifyFlag} from 'wx2tg-puppet/dist/utils/ContactClassification'
import {decodeOfficialAccountMetadata} from 'wx2tg-puppet/dist/utils/OfficialAccountMetadata'
import {parseGroupMembers, type GroupMember} from '../webui/mentions'

const CONTACT_BATCH_SIZE = 20
const DEFAULT_CONCURRENCY = 4
const MAX_CONTACT_LIST_PAGES = 100

export class WechatSyncError extends Error {
    constructor(
        public readonly code: string,
        message: string,
    ) {
        super(message)
        this.name = 'WechatSyncError'
    }
}

export interface SyncedContactRecord {
    userName: string
    nickName: string
    remark: string
    alias: string
    smallHeadImgUrl: string
    bigHeadImgUrl: string
    verifyFlag?: number
}

export interface SyncedRoomRecord {
    chatroomId: string
    nickName: string
    remark: string
    chatRoomOwner: string
    smallHeadImgUrl: string
    memberWxIds: string[]
}

export interface RoomMembersSyncResult {
    roomWxId: string
    memberCount: number
    contactsSynced: number
    contactsFailed: number
    members: GroupMember[]
}

export interface SingleRoomSyncResult {
    room: SyncedRoomRecord | null
    members: RoomMembersSyncResult
}

export interface FullDirectorySyncResult {
    contactsTotal: number
    contactsSynced: number
    contactsFailed: number
    roomsTotal: number
    roomsSynced: number
    roomsFailed: number
    roomMembersTotal: number
    roomMembersSynced: number
    roomMembersFailed: number
    durationMs: number
}

export interface WechatSyncDeps {
    getWxid?: () => Promise<string>
    getContractList?: (body: {Wxid: string; CurrentWxcontactSeq: number; CurrentChatRoomContactSeq: number}) => Promise<{data: any}>
    getContractDetail?: (body: {Wxid: string; Towxids: string; ChatRoom: string}) => Promise<{data: any}>
    getChatRoomInfo?: (body: {Wxid: string; QID: string}) => Promise<{data: any}>
    getChatRoomMemberDetail?: (body: {Wxid: string; QID: string}) => Promise<{data: any}>
    upsertContact?: (userName: string, data: Record<string, any>) => Promise<any>
    getStoredContact?: (userName: string) => Promise<any>
    upsertRoom?: (chatroomId: string, data: Record<string, any>) => Promise<any>
}

function readWxString(value: any): string {
    if (typeof value === 'string') return value
    if (value && typeof value === 'object' && typeof value.string === 'string') return value.string
    return ''
}

function isUsableContactName(name: unknown, userName: string): boolean {
    const trimmed = String(name ?? '').trim()
    return Boolean(trimmed && trimmed !== 'no name' && trimmed !== userName)
}

function buildOpenImDetailMap(payload: any): Map<string, any> {
    const map = new Map<string, any>()
    const openImList = Array.isArray(payload?.Data?.OpenIMContactList) ? payload.Data.OpenIMContactList : []
    for (const item of openImList) {
        const id = String(item?.tpUserName || readWxString(item?.UserName) || '').trim()
        if (id) map.set(id, item)
    }
    return map
}

async function resolveDefaultWxid(): Promise<string> {
    const cfg = await wxConfigService.get()
    const wxid = String(cfg?.wxid || '').trim()
    if (!wxid) {
        throw new WechatSyncError('wechatOffline', '微信尚未登录，请先登录微信')
    }
    return wxid
}

function chunkArray<T>(items: T[], size: number): T[][] {
    const out: T[][] = []
    for (let i = 0; i < items.length; i += size) {
        out.push(items.slice(i, i + size))
    }
    return out
}

async function runWithConcurrency<T>(items: T[], concurrency: number, worker: (item: T) => Promise<void>): Promise<void> {
    if (!items.length) return
    let idx = 0
    const count = Math.max(1, Math.min(concurrency, items.length))
    await Promise.all(Array.from({length: count}, async () => {
        while (idx < items.length) {
            const current = items[idx++]
            await worker(current)
        }
    }))
}

function buildContactEntityFromDetail(
    raw: any,
    openImRaw?: any,
    existing?: any,
): {userName: string; entity: Record<string, any>; summary: SyncedContactRecord} | null {
    const userName = (readWxString(raw?.UserName) || String(openImRaw?.tpUserName || '')).trim()
    if (!userName || userName.endsWith('@chatroom')) return null
    const verifyFlag = normalizeContactVerifyFlag(raw?.VerifyFlag)
    const metadata = decodeOfficialAccountMetadata(raw?.CustomizedInfo?.ExternalInfo, verifyFlag)
    const rawNickName = (readWxString(raw?.NickName) || readWxString(openImRaw?.nickname)).trim()
    const existingNick = String(existing?.nickName || '').trim()
    const nickName = isUsableContactName(rawNickName, userName)
        ? rawNickName
        : isUsableContactName(existingNick, userName)
            ? existingNick
            : (rawNickName || existingNick || 'no name')
    const rawRemark = readWxString(raw?.Remark) || readWxString(openImRaw?.remark)
    const degradedOpenIm = userName.endsWith('@openim') && !isUsableContactName(rawNickName, userName)
    const remark = rawRemark || (degradedOpenIm && typeof existing?.remark === 'string' ? existing.remark : '')
    const alias = String(raw?.Alias ?? '') || (degradedOpenIm ? String(existing?.alias ?? '') : '')
    const smallHeadImgUrl = String(raw?.SmallHeadImgUrl || openImRaw?.smallHeadimg || existing?.smallHeadImgUrl || '')
    const bigHeadImgUrl = String(raw?.BigHeadImgUrl || openImRaw?.bigHeadimg || existing?.bigHeadImgUrl || '')
    const pyInitial = readWxString(raw?.Pyinitial) || readWxString(openImRaw?.nicknamePyinit) || String(existing?.pyInitial ?? '')
    const quanPin = readWxString(raw?.QuanPin) || readWxString(openImRaw?.nicknameQuanpin) || String(existing?.quanPin ?? '')
    const remarkPyInitial = readWxString(raw?.RemarkPyinitial) || readWxString(openImRaw?.remarkPyinit) || (degradedOpenIm ? String(existing?.remarkPyInitial ?? '') : '')
    const remarkQuanPin = readWxString(raw?.RemarkQuanPin) || readWxString(openImRaw?.remarkQuanpin) || (degradedOpenIm ? String(existing?.remarkQuanPin ?? '') : '')

    const entity: Record<string, any> = {
        userName,
        ...(verifyFlag === null ? {} : {verifyFlag}),
        ...(metadata.serviceType === undefined ? {} : {serviceType: metadata.serviceType}),
        ...(metadata.officialMenu === undefined ? {} : {officialMenu: JSON.stringify(metadata.officialMenu)}),
        nickName,
        pyInitial,
        quanPin,
        sex: raw?.Sex ?? openImRaw?.sex ?? existing?.sex ?? null,
        remark,
        remarkPyInitial,
        remarkQuanPin,
        signature: String(raw?.Signature ?? (degradedOpenIm ? existing?.signature ?? '' : '')),
        alias,
        snsBgImg: String(raw?.SnsUserInfo?.SnsBgimgId ?? (degradedOpenIm ? existing?.snsBgImg ?? '' : '')),
        country: String(raw?.Country ?? (degradedOpenIm ? existing?.country ?? '' : '')),
        bigHeadImgUrl,
        smallHeadImgUrl,
        province: String(raw?.Province ?? (degradedOpenIm ? existing?.province ?? '' : '')),
        city: String(raw?.City ?? (degradedOpenIm ? existing?.city ?? '' : '')),
    }
    return {
        userName,
        entity,
        summary: {
            userName,
            nickName,
            remark,
            alias,
            smallHeadImgUrl,
            bigHeadImgUrl,
            ...(verifyFlag === null ? {} : {verifyFlag}),
        },
    }
}

/** Sync one or more personal contacts directly from WeChat GetContractDetail API into wx_contact. */
export async function syncWechatContacts(
    targetWxIds: string[],
    options: {chatRoomId?: string; concurrency?: number} = {},
    deps: WechatSyncDeps = {},
): Promise<{synced: SyncedContactRecord[]; failedWxIds: string[]}> {
    const uniqueIds = [...new Set(targetWxIds.map(id => String(id || '').trim()).filter(id => id && !id.endsWith('@chatroom')))]
    if (!uniqueIds.length) return {synced: [], failedWxIds: []}

    const wxid = await (deps.getWxid ?? resolveDefaultWxid)()
    const callDetail = deps.getContractDetail ?? (body => friendApi.GetContractDetail(body as any))
    const upsertContact = deps.upsertContact ?? ((u, d) => wxContactService.upsertByUsername(u, d))
    const getStoredContact = deps.getStoredContact ?? (u => wxContactService.getByUserName(u))
    const chatRoom = String(options.chatRoomId || '').trim()

    const syncedMap = new Map<string, SyncedContactRecord>()
    const failedSet = new Set<string>()
    const batches = chunkArray(uniqueIds, CONTACT_BATCH_SIZE)

    await runWithConcurrency(batches, options.concurrency ?? DEFAULT_CONCURRENCY, async batch => {
        try {
            const res = await callDetail({
                Wxid: wxid,
                Towxids: batch.join(','),
                ChatRoom: chatRoom,
            })
            const payload = res?.data
            if (payload?.Success === false || (payload?.Code !== undefined && Number(payload.Code) !== 0)) {
                for (const id of batch) failedSet.add(id)
                return
            }
            const list = Array.isArray(payload?.Data?.ContactList) ? payload.Data.ContactList : []
            const openImMap = buildOpenImDetailMap(payload)
            const returnedIds = new Set<string>()
            const processEntry = async (raw: any, openImRaw?: any) => {
                const candidateId = (readWxString(raw?.UserName) || String(openImRaw?.tpUserName || '')).trim()
                if (!candidateId || candidateId.endsWith('@chatroom')) return
                const rawNick = (readWxString(raw?.NickName) || readWxString(openImRaw?.nickname)).trim()
                const rawHead = String(raw?.SmallHeadImgUrl || openImRaw?.smallHeadimg || '')
                const needExisting = candidateId.endsWith('@openim') || !isUsableContactName(rawNick, candidateId) || !rawHead
                const existing = needExisting ? await getStoredContact(candidateId).catch(() => null) : null
                const parsed = buildContactEntityFromDetail(raw, openImRaw, existing)
                if (!parsed) return
                // If an API entry returned completely empty/unusable name and we have no existing good record,
                // let room-member fallback handle it rather than storing "no name".
                if (!isUsableContactName(parsed.summary.nickName, parsed.userName)) {
                    failedSet.add(parsed.userName)
                    return
                }
                try {
                    await upsertContact(parsed.userName, parsed.entity)
                    syncedMap.set(parsed.userName, parsed.summary)
                    returnedIds.add(parsed.userName)
                } catch {
                    failedSet.add(parsed.userName)
                }
            }
            for (const raw of list) {
                const uid = readWxString(raw?.UserName).trim()
                const openImRaw = uid ? openImMap.get(uid) : undefined
                if (uid) openImMap.delete(uid)
                await processEntry(raw, openImRaw)
            }
            // Also process any OpenIMContactList items omitted from ContactList.
            for (const [, openImRaw] of openImMap) {
                await processEntry(null, openImRaw)
            }
            for (const id of batch) {
                if (!returnedIds.has(id)) failedSet.add(id)
            }
        } catch {
            for (const id of batch) failedSet.add(id)
        }
    })

    for (const id of syncedMap.keys()) failedSet.delete(id)
    return {
        synced: [...syncedMap.values()],
        failedWxIds: [...failedSet],
    }
}

/** Sync a single WeChat room's metadata directly from GetChatRoomInfo API into wx_room. */
export async function syncWechatRoomDetail(
    roomWxId: string,
    deps: WechatSyncDeps = {},
): Promise<SyncedRoomRecord | null> {
    const qid = String(roomWxId || '').trim()
    if (!qid.endsWith('@chatroom')) {
        throw new WechatSyncError('invalidRoom', '无效的微信群 ID')
    }
    const wxid = await (deps.getWxid ?? resolveDefaultWxid)()
    const callRoomInfo = deps.getChatRoomInfo ?? (body => groupApi.GetChatRoomInfo(body as any))
    const upsertRoom = deps.upsertRoom ?? ((id, d) => wxRoomService.upsertByChatroomId(id, d))

    const res = await callRoomInfo({Wxid: wxid, QID: qid})
    const payload = res?.data
    if (payload?.Success === false || (payload?.Code !== undefined && Number(payload.Code) !== 0)) {
        throw new WechatSyncError('roomSyncFailed', String(payload?.Message || '获取微信群信息失败'))
    }
    const respData = payload?.Data?.ContactList?.[0]
    if (!respData) return null

    const chatroomId = readWxString(respData.UserName) || qid
    const nickName = readWxString(respData.NickName) || '未命名群聊'
    const remark = readWxString(respData.Remark)
    const chatRoomOwner = String(respData.ChatRoomOwner || '')
    const smallHeadImgUrl = String(respData.SmallHeadImgUrl || '')
    const rawMembers = Array.isArray(respData?.NewChatroomData?.ChatRoomMember)
        ? respData.NewChatroomData.ChatRoomMember
        : []
    const memberWxIds = rawMembers
        .map((item: any) => readWxString(item?.UserName).trim())
        .filter(Boolean)

    const roomEntity = {
        chatroomId,
        nickName,
        pyInitial: readWxString(respData.Pyinitial),
        quanPin: readWxString(respData.QuanPin),
        sex: respData.Sex ?? 0,
        remark,
        remarkPyInitial: readWxString(respData.RemarkPyinitial),
        remarkQuanPin: readWxString(respData.RemarkQuanPin),
        chatRoomNotify: respData.ChatRoomNotify ?? 0,
        chatRoomOwner,
        smallHeadImgUrl,
        memberList: JSON.stringify(memberWxIds),
    }
    await upsertRoom(chatroomId, roomEntity)

    return {
        chatroomId,
        nickName,
        remark,
        chatRoomOwner,
        smallHeadImgUrl,
        memberWxIds,
    }
}

/**
 * Sync all members of a WeChat group directly from GetChatRoomMemberDetail + GetContractDetail APIs.
 * Members not returned by GetContractDetail (e.g. WeCom @openim or non-friends) are still upserted
 * with their NickName/DisplayName/Avatar from GetChatRoomMemberDetail.
 */
export async function syncWechatRoomMembers(
    roomWxId: string,
    options: {skipContactDetailWxIds?: Set<string>; concurrency?: number} = {},
    deps: WechatSyncDeps = {},
): Promise<RoomMembersSyncResult> {
    const qid = String(roomWxId || '').trim()
    if (!qid.endsWith('@chatroom')) {
        throw new WechatSyncError('invalidRoom', '无效的微信群 ID')
    }
    const wxid = await (deps.getWxid ?? resolveDefaultWxid)()
    const callMemberDetail = deps.getChatRoomMemberDetail ?? (body => groupApi.GetChatRoomMemberDetail(body as any))
    const upsertContact = deps.upsertContact ?? ((u, d) => wxContactService.upsertByUsername(u, d))
    const getStoredContact = deps.getStoredContact ?? (u => wxContactService.getByUserName(u))

    const res = await callMemberDetail({Wxid: wxid, QID: qid})
    const payload = res?.data
    if (payload?.Success === false || (payload?.Code !== undefined && Number(payload.Code) !== 0)) {
        throw new WechatSyncError('roomMembersFailed', String(payload?.Message || '获取群成员列表失败'))
    }
    let members: GroupMember[] = []
    try {
        members = parseGroupMembers(payload?.Data)
    } catch {
        members = []
    }
    if (!members.length) {
        return {roomWxId: qid, memberCount: 0, contactsSynced: 0, contactsFailed: 0, members: []}
    }

    const skipSet = options.skipContactDetailWxIds
    const toFetchDetail = members
        .map(m => m.wxId)
        .filter(id => !skipSet?.has(id))

    const detailResult = await syncWechatContacts(
        toFetchDetail,
        {chatRoomId: qid, concurrency: options.concurrency ?? DEFAULT_CONCURRENCY},
        deps,
    )
    const syncedById = new Map(detailResult.synced.map(c => [c.userName, c]))
    const syncedSet = new Set(syncedById.keys())
    for (const id of syncedSet) skipSet?.add(id)

    let fallbackSynced = 0
    let fallbackFailed = 0
    const memberById = new Map(members.map(m => [m.wxId, m]))
    for (const failedId of detailResult.failedWxIds) {
        const m = memberById.get(failedId)
        if (!m) {
            fallbackFailed++
            continue
        }
        try {
            const existing = await getStoredContact(failedId).catch(() => null)
            const candidateFromMember = [m.nickname, m.displayName, m.name !== failedId ? m.name : '']
                .find(v => isUsableContactName(v, failedId)) || ''
            const existingNick = isUsableContactName(existing?.nickName, failedId) ? String(existing.nickName).trim() : ''
            const nickName = candidateFromMember || existingNick || failedId
            // Never overwrite an existing valid contact record with a raw wxid/openim ID.
            if (!isUsableContactName(nickName, failedId) && existing) {
                fallbackSynced++
                skipSet?.add(failedId)
                continue
            }
            const avatar = m.avatarUrl || existing?.smallHeadImgUrl || existing?.bigHeadImgUrl || ''
            const fallbackEntity: Record<string, any> = {
                userName: failedId,
                nickName,
                ...(existing?.remark !== undefined ? {remark: existing.remark} : {}),
                ...(avatar ? {smallHeadImgUrl: avatar, bigHeadImgUrl: m.avatarUrl || existing?.bigHeadImgUrl || avatar} : {}),
            }
            await upsertContact(failedId, fallbackEntity)
            if (isUsableContactName(nickName, failedId) && !isUsableContactName(m.name, failedId)) {
                m.nickname = m.nickname || nickName
                m.name = m.displayName || m.nickname
            }
            fallbackSynced++
            skipSet?.add(failedId)
        } catch {
            fallbackFailed++
        }
    }

    // Enrich returned members array with freshly synced contact nicknames when GetChatRoomMemberDetail omitted them
    for (const m of members) {
        if (isUsableContactName(m.name, m.wxId)) continue
        const detail = syncedById.get(m.wxId)
        if (detail && isUsableContactName(detail.nickName, m.wxId)) {
            m.nickname = detail.nickName
            m.name = m.displayName || detail.nickName
            if (!m.avatarUrl && (detail.smallHeadImgUrl || detail.bigHeadImgUrl)) {
                m.avatarUrl = detail.smallHeadImgUrl || detail.bigHeadImgUrl
                m.hasAvatar = true
            }
        }
    }

    const alreadySyncedCount = members.length - toFetchDetail.length
    return {
        roomWxId: qid,
        memberCount: members.length,
        contactsSynced: alreadySyncedCount + syncedSet.size + fallbackSynced,
        contactsFailed: fallbackFailed,
        members,
    }
}

/** Sync both a WeChat room's own metadata and all of its members' profiles. */
export async function syncSingleWechatRoom(
    roomWxId: string,
    deps: WechatSyncDeps = {},
): Promise<SingleRoomSyncResult> {
    const room = await syncWechatRoomDetail(roomWxId, deps)
    const members = await syncWechatRoomMembers(roomWxId, {}, deps)
    return {room, members}
}

/**
 * Full WeChat directory sync from WeChat APIs:
 * 1. Paginates GetContractList for all contacts & rooms (+ any extra bound wxIds).
 * 2. Refreshes all personal contacts via GetContractDetail.
 * 3. Refreshes all rooms via GetChatRoomInfo + all room members via GetChatRoomMemberDetail & GetContractDetail.
 */
export async function syncAllWechatDirectory(
    options: {
        extraContactWxIds?: string[]
        extraRoomWxIds?: string[]
        concurrency?: number
    } = {},
    deps: WechatSyncDeps = {},
): Promise<FullDirectorySyncResult> {
    const startedAt = Date.now()
    const wxid = await (deps.getWxid ?? resolveDefaultWxid)()
    const callList = deps.getContractList ?? (body => friendApi.GetContractList(body as any))
    const concurrency = options.concurrency ?? DEFAULT_CONCURRENCY

    const contactIds = new Set<string>(
        (options.extraContactWxIds || []).map(s => String(s || '').trim()).filter(s => s && !s.endsWith('@chatroom')),
    )
    const roomIds = new Set<string>(
        (options.extraRoomWxIds || []).map(s => String(s || '').trim()).filter(s => s && s.endsWith('@chatroom')),
    )

    let currentWxSeq = 0
    let currentChatRoomSeq = 0
    for (let page = 0; page < MAX_CONTACT_LIST_PAGES; page++) {
        const res = await callList({
            Wxid: wxid,
            CurrentWxcontactSeq: currentWxSeq,
            CurrentChatRoomContactSeq: currentChatRoomSeq,
        })
        const payload = res?.data
        if (!payload?.Success) {
            throw new WechatSyncError('contactListFailed', String(payload?.Message || '获取微信通讯录列表失败'))
        }
        const usernames: unknown[] = Array.isArray(payload?.Data?.ContactUsernameList)
            ? payload.Data.ContactUsernameList
            : []
        for (const raw of usernames) {
            const id = String(raw || '').trim()
            if (!id) continue
            if (id.endsWith('@chatroom')) roomIds.add(id)
            else contactIds.add(id)
        }
        const nextWxSeq = Number(payload?.Data?.CurrentWxcontactSeq || 0)
        const nextRoomSeq = Number(payload?.Data?.CurrentChatRoomContactSeq || 0)
        const hasMore = Number(payload?.Data?.CountinueFlag) === 1
            && (nextWxSeq !== currentWxSeq || nextRoomSeq !== currentChatRoomSeq)
        if (!hasMore) break
        currentWxSeq = nextWxSeq
        currentChatRoomSeq = nextRoomSeq
    }

    // Step 1: Sync all personal contacts & official accounts
    const contactList = [...contactIds]
    const contactResult = await syncWechatContacts(contactList, {concurrency}, deps)
    const syncedMemberCache = new Set<string>(contactResult.synced.map(c => c.userName))

    // Step 2: Sync all rooms + every room's full member details
    const roomList = [...roomIds]
    let roomsSynced = 0
    let roomsFailed = 0
    let roomMembersTotal = 0
    let roomMembersSynced = 0
    let roomMembersFailed = 0

    await runWithConcurrency(roomList, concurrency, async roomWxId => {
        try {
            const room = await syncWechatRoomDetail(roomWxId, deps)
            if (room) roomsSynced++
            else roomsFailed++
        } catch {
            roomsFailed++
        }
        try {
            const mRes = await syncWechatRoomMembers(
                roomWxId,
                {skipContactDetailWxIds: syncedMemberCache, concurrency: 2},
                deps,
            )
            roomMembersTotal += mRes.memberCount
            roomMembersSynced += mRes.contactsSynced
            roomMembersFailed += mRes.contactsFailed
        } catch {
            // Keep syncing remaining rooms even if one room member query fails.
        }
    })

    return {
        contactsTotal: contactList.length,
        contactsSynced: contactResult.synced.length,
        contactsFailed: contactResult.failedWxIds.length,
        roomsTotal: roomList.length,
        roomsSynced,
        roomsFailed,
        roomMembersTotal,
        roomMembersSynced,
        roomMembersFailed,
        durationMs: Date.now() - startedAt,
    }
}
